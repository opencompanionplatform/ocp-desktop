//! Sprint 1.1L: opt-in, cancellation-safe Windows private Agent handoff.
//!
//! Separate from the legacy synchronous Runtime IPC. The complete acceptance
//! (accept + SEC-040 + OS peer proof + one credential frame) runs inside one
//! Tokio deadline. Expiry drops the asynchronous future AND its pipe handle,
//! so a stalled or truncated read does not leave a waiting worker. Note that
//! the short synchronous OS process-token/PID lookup inside the future is
//! NOT preemptible by Tokio; a production security/latency audit is required.
//! No Agent Task endpoint, Cloud login, startup worker or default Cargo feature.
#![forbid(unsafe_code)]

use std::{io, time::Duration};

use interprocess::{
    local_socket::{
        tokio::{Listener as AsyncListener, Stream},
        traits::tokio::Listener as _,
        ListenerOptions,
    },
    os::windows::local_socket::ListenerOptionsExt,
};
use serde::Serialize;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time,
};
use zeroize::Zeroizing;

use crate::transport::{
    agent_private_pipe_security_descriptor, query_windows_agent_peer, socket_name,
    AgentPeerProcessEvidence,
};
use crate::{Hello, HelloAck, PROTOCOL, PROTOCOL_VERSION};

const MAX_HELLO: usize = 1024;
const MAX_CREDENTIAL: usize = 16_384;
const MIN_CREDENTIAL: usize = 16;
const MAX_DEADLINE: Duration = Duration::from_secs(5);
// Only the already OS-pinned, SEC-040 + Cloud-verified Task session may
// outlive the five-second authentication/control-operation deadline.
// This bound covers Kernel PREVIEW_TASK_TTL (38 seconds) and remains finite.
#[cfg(feature = "agent-task-preview")]
const MAX_VERIFIED_TASK_SESSION: Duration = Duration::from_secs(45);

#[cfg(feature = "agent-task-preview")]
fn validate_verified_task_session_deadline(deadline: Duration) -> io::Result<()> {
    #[cfg(feature = "agent-scheduler-experimental")]
    let maximum = crate::agent_scheduler_wire::SCHEDULER_VERIFIED_BOUND;
    #[cfg(not(feature = "agent-scheduler-experimental"))]
    let maximum = MAX_VERIFIED_TASK_SESSION;
    if deadline.is_zero() || deadline > maximum {
        Err(deny())
    } else {
        Ok(())
    }
}

#[cfg(feature = "agent-task-preview")]
fn first_request_session_end(
    start: std::time::Instant,
    requested: Duration,
    _request: &crate::agent_task_wire::AgentTaskRequest,
) -> std::time::Instant {
    #[cfg(feature = "agent-scheduler-experimental")]
    if matches!(
        _request,
        crate::agent_task_wire::AgentTaskRequest::Scheduler(
            crate::agent_scheduler_wire::SchedulerRequest::Enable { .. }
        )
    ) {
        return start + requested;
    }
    start + requested.min(MAX_VERIFIED_TASK_SESSION)
}

#[cfg(feature = "agent-task-preview")]
fn validate_task_rpc_deadline(deadline: Duration) -> io::Result<()> {
    if deadline.is_zero() || deadline > MAX_VERIFIED_TASK_SESSION {
        Err(deny())
    } else {
        Ok(())
    }
}

fn validate_control_deadline(deadline: Duration) -> io::Result<()> {
    if deadline.is_zero() || deadline > MAX_DEADLINE {
        Err(deny())
    } else {
        Ok(())
    }
}

fn deny() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "agent handoff denied")
}
fn expired() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "agent handoff deadline exceeded")
}
fn same_secret(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
fn same_major(a: &str, b: &str) -> bool {
    a.split('.').next() == b.split('.').next()
}

/// Only a completed, post-handshake OS-bound pipe yields a secret.
/// Debug intentionally has no implementation to prevent token disclosures.
pub struct AcceptedAgentCredential {
    _stream: Stream,
    peer: AgentPeerProcessEvidence,
    credential: Zeroizing<Vec<u8>>,
}
impl AcceptedAgentCredential {
    #[must_use]
    pub fn peer(&self) -> &AgentPeerProcessEvidence {
        &self.peer
    }
    /// Sensitive data; use only with the pinned Cloud verifier and never log.
    #[must_use]
    pub fn credential_bytes(&self) -> &[u8] {
        &self.credential
    }

    /// Sent only after Kernel has independently verified the Cloud token.
    /// Closes the credential's zeroized ownership at transition to a
    /// credential-free transport lease. No Task API becomes available.
    pub async fn confirm_verified(mut self) -> io::Result<ConfirmedAgentConnection> {
        self._stream.write_all(b"V").await.map_err(|_| deny())?;
        self._stream.flush().await.map_err(|_| deny())?;
        Ok(ConfirmedAgentConnection {
            stream: self._stream,
            peer: self.peer,
        })
    }

    /// A *transport-only* revocation receipt. The receiving Kernel must
    /// cancel/quiesce all Task leases BEFORE it calls this method in production.
    /// The receipt proves that the private peer observed the request, NOT that
    /// any Cloud session or Kernel Task registry was actually revoked.
    ///
    /// A disconnected client, unknown control byte or missing ACK fails closed
    /// and drops the sensitive credential with its pipe on return.
    pub async fn acknowledge_transport_revocation(mut self, deadline: Duration) -> io::Result<()> {
        validate_control_deadline(deadline)?;
        match time::timeout(deadline, async {
            let mut signal = [0u8; 1];
            self._stream
                .read_exact(&mut signal)
                .await
                .map_err(|_| deny())?;
            if signal[0] != b'R' {
                return Err(deny());
            }
            self._stream.write_all(b"A").await?;
            self._stream.flush().await?;
            Ok(())
        })
        .await
        {
            Ok(result) => result,
            Err(_) => Err(expired()),
        }
    }
}

/// A Cloud-verified, OS-pinned pipe without credential bytes. A Kernel
/// lease owner must be revoked *before* calling this method's receipt path.
pub struct ConfirmedAgentConnection {
    stream: Stream,
    peer: AgentPeerProcessEvidence,
}
impl ConfirmedAgentConnection {
    #[must_use]
    pub fn peer(&self) -> &AgentPeerProcessEvidence {
        &self.peer
    }
    /// Preview-only typed Task frame path. Only callable AFTER pinned OS peer,
    /// SEC-040 and successful Kernel /v1/me proof. Every request is bounded
    /// and has no identity fields. 'R' first revokes all leases, THEN 'A'.
    #[cfg(feature = "agent-task-preview")]
    pub async fn serve_task_preview(
        mut self,
        deadline: Duration,
        mut on_task: impl FnMut(
            crate::agent_task_wire::AgentTaskRequest,
        ) -> crate::agent_task_wire::AgentTaskReply,
        on_revoke: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        use crate::agent_task_wire::{encode_task_reply, parse_task, TASK_REQUEST_LIMIT};
        // This is the lifetime of an already-verified Task *session*, NOT
        // a handshake, secret exchange or individual control operation.
        validate_verified_task_session_deadline(deadline)?;
        let start = std::time::Instant::now();
        // No longer idle/authentication window before purpose selection.
        let mut end = start + deadline.min(MAX_VERIFIED_TASK_SESSION);
        let mut first_request = true;
        let mut on_revoke = Some(on_revoke);
        loop {
            let remaining = end.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return Err(expired());
            }
            let byte = time::timeout(remaining, async {
                let mut control = [0u8; 1];
                self.stream
                    .read_exact(&mut control)
                    .await
                    .map_err(|_| deny())?;
                Ok::<_, io::Error>(control[0])
            })
            .await
            .map_err(|_| expired())??;
            match byte {
                b'R' => {
                    on_revoke.take().ok_or_else(deny)?()?;
                    self.stream.write_all(b"A").await.map_err(|_| deny())?;
                    self.stream.flush().await.map_err(|_| deny())?;
                    return Ok(());
                }
                b'T' => {
                    let remaining = end.saturating_duration_since(std::time::Instant::now());
                    if remaining.is_zero() {
                        return Err(expired());
                    }
                    let raw = time::timeout(
                        remaining,
                        read_limited(&mut self.stream, TASK_REQUEST_LIMIT),
                    )
                    .await
                    .map_err(|_| expired())??;
                    let request = parse_task(raw.as_slice()).map_err(|_| deny())?;
                    if first_request {
                        first_request = false;
                        end = first_request_session_end(start, deadline, &request);
                    }
                    // An executor MUST retain its revocable permit from its
                    // own admission check through its encrypted DB commit.
                    // No Task executes on malformed wire or absent consent.
                    let reply = on_task(request);
                    if std::time::Instant::now() >= end {
                        return Err(expired());
                    }
                    let encoded = encode_task_reply(&reply).map_err(|_| deny())?;
                    self.stream.write_all(b"S").await.map_err(|_| deny())?;
                    self.stream
                        .write_all(&(encoded.len() as u32).to_be_bytes())
                        .await
                        .map_err(|_| deny())?;
                    self.stream.write_all(&encoded).await.map_err(|_| deny())?;
                    self.stream.flush().await.map_err(|_| deny())?;
                }
                _ => return Err(deny()),
            }
        }
    }

    /// Only an explicit 'R' may trigger a revocation receipt. The callback
    /// removes the live Kernel lease synchronously BEFORE acknowledging.
    /// Unknown command/EOF/timeout drops the connection without granting.
    pub async fn revoke_before_ack(
        mut self,
        deadline: Duration,
        on_revoke: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        validate_control_deadline(deadline)?;
        match time::timeout(deadline, async {
            let mut command = [0u8; 1];
            self.stream
                .read_exact(&mut command)
                .await
                .map_err(|_| deny())?;
            if command[0] != b'R' {
                return Err(deny());
            }
            on_revoke()?;
            self.stream.write_all(b"A").await.map_err(|_| deny())?;
            self.stream.flush().await.map_err(|_| deny())
        })
        .await
        {
            Ok(outcome) => outcome,
            Err(_) => Err(expired()),
        }
    }
}

/// An expected Runtime process captured by the trusted Launcher, never
/// from UI/Cloud/Task JSON. The Kernel must receive this separately through
/// a trusted Host channel before enabling the strict Agent accept path.
pub struct TrustedRuntimeProcess {
    pid: u32,
    start_time: u64,
    owner_sid: String,
}
impl TrustedRuntimeProcess {
    pub fn from_host_launch(pid: u32, start_time: u64, owner_sid: &str) -> io::Result<Self> {
        let trusted = TrustedKernelProcess::from_host_launch(pid, start_time, owner_sid)?;
        Ok(Self {
            pid: trusted.pid,
            start_time: trusted.start_time,
            owner_sid: trusted.owner_sid,
        })
    }
    fn matches(&self, peer: &AgentPeerProcessEvidence) -> bool {
        self.pid == peer.process_id()
            && self.start_time == peer.process_start_time()
            && self.owner_sid == peer.os_user_sid()
    }
}

/// An opt-in private listener. It has NO running task until an explicit
/// accept call, and each call has a hard upper bound of five seconds.
pub struct AsyncAgentListener {
    listener: AsyncListener,
    deadline: Duration,
}
impl AsyncAgentListener {
    pub fn bind(name: &str, deadline: Duration) -> io::Result<Self> {
        if deadline.is_zero() || deadline > MAX_DEADLINE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid Agent deadline",
            ));
        }
        let listener = ListenerOptions::new()
            .name(socket_name(name)?)
            .security_descriptor(agent_private_pipe_security_descriptor()?)
            .create_tokio()?;
        Ok(Self { listener, deadline })
    }

    /// Atomic accept-to-credential deadline, no detached read threads. The
    /// borrowed listener survives a denied client for subsequent requests.
    pub async fn accept_credential(
        &self,
        expected_sec040: &str,
    ) -> io::Result<AcceptedAgentCredential> {
        self.accept_credential_checked(expected_sec040, None).await
    }

    /// Production-oriented strict route. A Host-pinned Runtime PID, process
    /// creation timestamp and Windows SID must ALL match before the Kernel
    /// acknowledges Hello and receives the credential. This is transport
    /// authentication, not Cloud authorization or Task lease issuance.
    pub async fn accept_credential_for_runtime(
        &self,
        expected_sec040: &str,
        expected_runtime: &TrustedRuntimeProcess,
    ) -> io::Result<AcceptedAgentCredential> {
        self.accept_credential_checked(expected_sec040, Some(expected_runtime))
            .await
    }

    async fn accept_credential_checked(
        &self,
        expected_sec040: &str,
        expected_runtime: Option<&TrustedRuntimeProcess>,
    ) -> io::Result<AcceptedAgentCredential> {
        if expected_sec040.len() < 16 || expected_sec040.len() > 512 {
            return Err(deny());
        }
        match time::timeout(self.deadline, async {
            let mut stream = self.listener.accept().await?;
            let hello_data = read_limited(&mut stream, MAX_HELLO).await?;
            let mut hello: Hello = serde_json::from_slice(&hello_data).map_err(|_| deny())?;
            let presented = Zeroizing::new(std::mem::take(&mut hello.token));
            if hello.protocol != PROTOCOL
                || !same_major(&hello.version, PROTOCOL_VERSION)
                || !same_secret(presented.as_bytes(), expected_sec040.as_bytes())
                || hello.intent.is_some()
            {
                return Err(deny());
            }
            // Only a valid SEC-040 client may obtain its OS peer proof.
            let peer = query_windows_agent_peer(&stream).map_err(|_| deny())?;
            if expected_runtime.is_some_and(|expected| !expected.matches(&peer)) {
                return Err(deny());
            }
            let ack = HelloAck {
                ok: true,
                protocol: PROTOCOL.to_owned(),
                version: PROTOCOL_VERSION.to_owned(),
            };
            let ack = serde_json::to_vec(&ack).map_err(|_| deny())?;
            stream.write_all(&(ack.len() as u32).to_be_bytes()).await?;
            stream.write_all(&ack).await?;
            stream.flush().await?;

            // This frame is not JSON and must never carry userId/profileId.
            let credential = read_limited(&mut stream, MAX_CREDENTIAL).await?;
            if credential.len() < MIN_CREDENTIAL
                || !credential
                    .iter()
                    .all(|c| c.is_ascii_alphanumeric() || b"._~-".contains(c))
            {
                return Err(deny());
            }
            Ok(AcceptedAgentCredential {
                _stream: stream,
                peer,
                credential,
            })
        })
        .await
        {
            Ok(value) => value,
            Err(_) => Err(expired()),
        }
    }
}

/// Identity of the *specific* Kernel process the trusted Host launched.
/// A PID alone can be recycled, so require process start time + Windows
/// token owner SID. Never construct this from user UI, Task JSON or IPC.
pub struct TrustedKernelProcess {
    pid: u32,
    start_time: u64,
    owner_sid: String,
}
impl TrustedKernelProcess {
    /// Caller must supply facts captured from a trustworthy Host launch
    /// record (not an untrusted environment override or remote message).
    pub fn from_host_launch(pid: u32, start_time: u64, owner_sid: &str) -> io::Result<Self> {
        if pid == 0
            || start_time == 0
            || owner_sid.len() > 192
            || !owner_sid.starts_with("S-1-")
            || !owner_sid
                .bytes()
                .all(|c| c.is_ascii_digit() || c == b'-' || c == b'S')
        {
            return Err(deny());
        }
        Ok(Self {
            pid,
            start_time,
            owner_sid: owner_sid.to_owned(),
        })
    }
}

#[derive(Serialize)]
struct BorrowedAgentHello<'a> {
    protocol: &'a str,
    version: &'a str,
    token: &'a str,
}

/// Private Runtime-side pipe in the pending state. It proves only SEC-040
/// transport handoff, NOT Cloud identity, owner identity or a Kernel Task
/// lease. Drop closes the pipe; a Kernel must treat EOF as fail-closed.
pub struct PendingAgentSession {
    stream: Stream,
}

impl PendingAgentSession {
    /// Await Kernel's positive Cloud verification signal after the strict
    /// OS + SEC-040 handshake. A sent bearer alone is NEVER authorization.
    pub async fn await_cloud_verified(
        self,
        deadline: Duration,
    ) -> io::Result<VerifiedAgentSession> {
        validate_control_deadline(deadline)?;
        self.receive_cloud_verified(deadline).await
    }

    /// Opt-in Scheduler verification only. The fixed wait covers the Kernel's
    /// eight-second HTTP budget without changing handshake/control deadlines.
    /// This adds no wire field or authority; only a real V reply can verify.
    #[cfg(feature = "agent-scheduler-experimental")]
    pub async fn await_scheduler_cloud_verified(self) -> io::Result<VerifiedAgentSession> {
        self.receive_cloud_verified(Duration::from_secs(10)).await
    }

    async fn receive_cloud_verified(
        mut self,
        deadline: Duration,
    ) -> io::Result<VerifiedAgentSession> {
        match time::timeout(deadline, async {
            let mut status = [0u8; 1];
            self.stream
                .read_exact(&mut status)
                .await
                .map_err(|_| deny())?;
            if status != *b"V" {
                return Err(deny());
            }
            Ok(VerifiedAgentSession {
                stream: self.stream,
            })
        })
        .await
        {
            Ok(outcome) => outcome,
            Err(_) => Err(expired()),
        }
    }

    /// Request transport revocation and wait for the receiver's one-byte
    /// receipt. This is NOT a Kernel lease-revocation ACK. The actual Kernel
    /// must revoke active leases before sending this acknowledgement.
    pub async fn revoke_transport(mut self, deadline: Duration) -> io::Result<()> {
        validate_control_deadline(deadline)?;
        match time::timeout(deadline, async {
            self.stream.write_all(b"R").await.map_err(|_| deny())?;
            self.stream.flush().await.map_err(|_| deny())?;
            let mut ack = [0u8; 1];
            self.stream.read_exact(&mut ack).await.map_err(|_| deny())?;
            if ack[0] != b'A' {
                return Err(deny());
            }
            Ok(())
        })
        .await
        {
            Ok(result) => result,
            Err(_) => Err(expired()),
        }
    }
}

/// Only a positive Cloud confirmation changes Pending to Verified. Still no
/// Task request channel: verified proof does not grant Task execution.
pub struct VerifiedAgentSession {
    stream: Stream,
}
impl VerifiedAgentSession {
    /// Issue one bounded, user-directed Task request over the already
    /// Cloud-verified private channel; it never sends a bearer or user ID.
    #[cfg(feature = "agent-task-preview")]
    pub async fn preview_task(
        &mut self,
        request: &crate::agent_task_wire::AgentTaskRequest,
        deadline: Duration,
    ) -> io::Result<crate::agent_task_wire::AgentTaskReply> {
        use crate::agent_task_wire::{parse_task, TASK_REQUEST_LIMIT, TASK_RESPONSE_LIMIT};
        // An already verified Task RPC is bounded by its 45s session,
        // not the 5s pre-verification handshake/control budget.
        // Individual task calls never extend the absolute session deadline.
        validate_task_rpc_deadline(deadline)?;
        let bytes = serde_json::to_vec(request).map_err(|_| deny())?;
        parse_task(&bytes).map_err(|_| deny())?;
        if bytes.len() > TASK_REQUEST_LIMIT {
            return Err(deny());
        }
        match time::timeout(deadline, async {
            self.stream.write_all(b"T").await.map_err(|_| deny())?;
            self.stream
                .write_all(&(bytes.len() as u32).to_be_bytes())
                .await
                .map_err(|_| deny())?;
            self.stream.write_all(&bytes).await.map_err(|_| deny())?;
            self.stream.flush().await.map_err(|_| deny())?;
            let mut signal = [0u8; 1];
            self.stream
                .read_exact(&mut signal)
                .await
                .map_err(|_| deny())?;
            if signal[0] != b'S' {
                return Err(deny());
            }
            let raw = read_limited(&mut self.stream, TASK_RESPONSE_LIMIT).await?;
            let reply: crate::agent_task_wire::AgentTaskReply =
                serde_json::from_slice(&raw).map_err(|_| deny())?;
            if reply.ok == reply.error_code.is_some() {
                return Err(deny());
            }
            Ok(reply)
        })
        .await
        {
            Ok(result) => result,
            Err(_) => Err(expired()),
        }
    }

    pub async fn revoke_and_wait(mut self, deadline: Duration) -> io::Result<()> {
        validate_control_deadline(deadline)?;
        match time::timeout(deadline, async {
            self.stream.write_all(b"R").await.map_err(|_| deny())?;
            self.stream.flush().await.map_err(|_| deny())?;
            let mut receipt = [0u8; 1];
            self.stream
                .read_exact(&mut receipt)
                .await
                .map_err(|_| deny())?;
            if receipt != *b"A" {
                return Err(deny());
            }
            Ok(())
        })
        .await
        {
            Ok(outcome) => outcome,
            Err(_) => Err(expired()),
        }
    }
}

/// Experimental Runtime-side, *one-shot* private Agent handoff client.
///
/// It sends only the SEC-040 Hello followed by an opaque Cloud access token.
/// No OCP account/profile/SID claims, Task JSON or event bus fields are sent.
/// Success means that the credential frame was delivered to the private
/// listener; it does NOT mean the Cloud accepted it or a Task is authorized.
///
/// The caller (future Runtime GDExtension) must obtain the token directly
/// from the authenticated in-memory CloudSession after explicit activation.
/// Never take a token, pipe name or SEC-040 secret from untrusted Task JSON.
pub async fn send_one_time_credential(
    pipe_name: &str,
    expected_server: &TrustedKernelProcess,
    sec040: &str,
    credential: &[u8],
    deadline: Duration,
) -> io::Result<()> {
    // Legacy one-shot contract: return after delivering a frame, not after
    // Cloud authorization. It closes the pipe immediately and cannot be
    // used to claim a persistent Kernel session.
    drop(
        begin_pending_agent_session(pipe_name, expected_server, sec040, credential, deadline)
            .await?,
    );
    Ok(())
}

/// S1.1M opt-in keepalive for the Agent transport. Authenticated server PID,
/// start time and SID are pinned before any secret is sent. Returns a
/// *pending* connection; the caller MUST NOT interpret this as Cloud login.
pub async fn begin_pending_agent_session(
    pipe_name: &str,
    expected_server: &TrustedKernelProcess,
    sec040: &str,
    credential: &[u8],
    deadline: Duration,
) -> io::Result<PendingAgentSession> {
    use interprocess::local_socket::traits::tokio::Stream as _;
    if deadline.is_zero()
        || deadline > MAX_DEADLINE
        || sec040.len() < 16
        || sec040.len() > 512
        || credential.len() < MIN_CREDENTIAL
        || credential.len() > MAX_CREDENTIAL
        || !credential
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || b"._~-".contains(c))
    {
        return Err(deny());
    }
    let socket = socket_name(pipe_name)?;
    match time::timeout(deadline, async {
        let mut conn = Stream::connect(socket).await?;
        // No credential or SEC-040 token may go to a spoofed listener.
        // The expected server PID must originate from a trusted Host bootstrap.
        let os = query_windows_agent_peer(&conn).map_err(|_| deny())?;
        if os.process_id() != expected_server.pid
            || os.process_start_time() != expected_server.start_time
            || os.os_user_sid() != expected_server.owner_sid
        {
            return Err(deny());
        }
        let mut hello = Zeroizing::new(
            // Serialize a borrowed secret straight into a Zeroizing frame:
            // no temporary owned Hello.token String remains in memory.
            serde_json::to_vec(&BorrowedAgentHello {
                protocol: PROTOCOL,
                version: PROTOCOL_VERSION,
                token: sec040,
            })
            .map_err(|_| deny())?,
        );
        if hello.len() > MAX_HELLO {
            return Err(deny());
        }
        conn.write_all(&(hello.len() as u32).to_be_bytes()).await?;
        conn.write_all(&hello).await?;
        hello.fill(0);
        let ack = read_limited(&mut conn, MAX_HELLO).await?;
        let ack: HelloAck = serde_json::from_slice(&ack).map_err(|_| deny())?;
        if !ack.ok || ack.protocol != PROTOCOL || !same_major(&ack.version, PROTOCOL_VERSION) {
            return Err(deny());
        }
        conn.write_all(&(credential.len() as u32).to_be_bytes())
            .await?;
        conn.write_all(credential).await?;
        conn.flush().await?;
        Ok(PendingAgentSession { stream: conn })
    })
    .await
    {
        Ok(result) => result,
        Err(_) => Err(expired()),
    }
}

async fn read_limited(stream: &mut Stream, cap: usize) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut prefix = [0; 4];
    stream.read_exact(&mut prefix).await.map_err(|_| deny())?;
    let size = u32::from_be_bytes(prefix) as usize;
    if size == 0 || size > cap {
        return Err(deny()); // Before allocation
    }
    let mut content = Zeroizing::new(vec![0u8; size]);
    stream
        .read_exact(&mut content[..])
        .await
        .map_err(|_| deny())?;
    Ok(content)
}

#[cfg(all(test, feature = "agent-task-preview"))]
mod verified_task_session_deadline_tests {
    use super::*;

    #[cfg(feature = "agent-scheduler-experimental")]
    #[test]
    fn longer_budget_requires_first_scheduler_enable_and_never_renews() {
        use crate::agent_scheduler_wire::{
            RequestSchema, SchedulerRequest, SCHEDULER_VERIFIED_BOUND,
        };
        use crate::agent_task_wire::AgentTaskRequest;
        let start = std::time::Instant::now();
        let enable = AgentTaskRequest::Scheduler(SchedulerRequest::Enable {
            schema: RequestSchema::V1,
        });
        let list = AgentTaskRequest::Scheduler(SchedulerRequest::List {
            schema: RequestSchema::V1,
            after_job_id: None,
            limit: 32,
        });
        assert_eq!(
            first_request_session_end(start, SCHEDULER_VERIFIED_BOUND, &enable),
            start + SCHEDULER_VERIFIED_BOUND
        );
        assert_eq!(
            first_request_session_end(start, SCHEDULER_VERIFIED_BOUND, &list),
            start + MAX_VERIFIED_TASK_SESSION
        );
        assert!(validate_verified_task_session_deadline(SCHEDULER_VERIFIED_BOUND).is_ok());
        assert!(validate_verified_task_session_deadline(
            SCHEDULER_VERIFIED_BOUND + Duration::from_secs(1)
        )
        .is_err());
        assert!(validate_control_deadline(SCHEDULER_VERIFIED_BOUND).is_err());
    }

    #[test]
    fn kernel_task_preview_ttl_is_distinct_from_five_second_control_budget() {
        // Regression: QA.15 Cloud verifies, but the live Kernel previously
        // rejected its own 38-second Task session as a >5-second control.
        assert!(validate_control_deadline(Duration::from_secs(38)).is_err());
        assert!(validate_task_rpc_deadline(Duration::from_secs(35)).is_ok());
        assert!(validate_task_rpc_deadline(Duration::from_secs(45)).is_ok());
        assert!(validate_task_rpc_deadline(Duration::from_secs(46)).is_err());
        assert!(validate_task_rpc_deadline(Duration::ZERO).is_err());
        assert!(validate_verified_task_session_deadline(Duration::from_secs(38)).is_ok());
        assert!(validate_control_deadline(Duration::from_secs(5)).is_ok());
        assert!(validate_control_deadline(Duration::from_secs(6)).is_err());
        assert!(validate_verified_task_session_deadline(Duration::ZERO).is_err());
        assert!(validate_verified_task_session_deadline(Duration::from_secs(45)).is_ok());
        #[cfg(not(feature = "agent-scheduler-experimental"))]
        assert!(validate_verified_task_session_deadline(Duration::from_secs(46)).is_err());
    }
}
