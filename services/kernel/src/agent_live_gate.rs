//! S1.1M: opt-in, real Kernel-owned Cloud identity proof on private Agent IPC.
//! This is NOT a Task authorization endpoint: no create/read/run APIs are exposed.
//! A Cloud JWT is never accepted from ordinary IPC, stdin, Task JSON or UI claims.
#![forbid(unsafe_code)]

use std::{
    collections::HashMap,
    io::Read,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use crate::agent_task_lease::{KernelAgentTaskLeaseRegistry, VerifiedTaskLease};
#[cfg(feature = "agent-task-preview")]
use crate::agent_task_preview::{PreviewIdentity, PreviewTaskExecutor};
use ocp_ipc::{
    agent_async::{AsyncAgentListener, TrustedRuntimeProcess},
    host_bootstrap::{HostBootstrapPayload, TrustedBootstrapProcess},
};
use serde::Deserialize;
use uuid::Uuid;
use zeroize::Zeroizing;

const ME_URL: &str = "https://cpetxqbqyrtpppbicdbw.supabase.co/functions/v1/cloud-api/v1/me";
const MAX_RESPONSE: u64 = 4096;
const MAX_BEARER: usize = 16_384;
#[cfg(feature = "agent-scheduler-experimental")]
const CLOUD_HTTP_BOUND: Duration = Duration::from_secs(8);
#[cfg(not(feature = "agent-scheduler-experimental"))]
const CLOUD_HTTP_BOUND: Duration = Duration::from_secs(3);
#[cfg(not(feature = "agent-task-preview"))]
const SESSION_TTL: Duration = Duration::from_secs(5);
// Explicit opt-in Task Preview only: local model work needs a bounded window.
// The 5s Cloud proof remains unchanged. Lease still revokes before ACK.
#[cfg(feature = "agent-task-preview")]
const PREVIEW_TASK_TTL: Duration = Duration::from_secs(38);

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CloudMeResponse {
    user_id: String,
    display_name: Option<String>,
    created_at: String,
}

fn parse_cloud_me(status: u16, content_type: &str, bytes: &[u8]) -> Option<String> {
    if status != 200
        || bytes.len() > MAX_RESPONSE as usize
        || !content_type
            .split(';')
            .next()?
            .trim()
            .eq_ignore_ascii_case("application/json")
    {
        return None;
    }
    let payload: CloudMeResponse = serde_json::from_slice(bytes).ok()?;
    let id = Uuid::parse_str(&payload.user_id).ok()?;
    // Cloud deliberately allows profiles without a display name. This is
    // non-authoritative metadata: only canonical userId is the identity.
    // Do not deny a valid verified Cloud account for empty/null displayName.
    if id.to_string() != payload.user_id
        || payload
            .display_name
            .as_deref()
            .is_some_and(|name| name.len() > 200)
        || payload.created_at.trim().is_empty()
        || payload.created_at.len() > 80
    {
        return None;
    }
    Some(id.to_string())
}

/// Test-only entrypoint to the exact Kernel HTTPS verifier. Never accepts
/// account claims; production calls the same pinned implementation directly.
#[cfg(test)]
pub(crate) fn verify_disposable_cloud_for_private_pipe(secret: &[u8]) -> Option<String> {
    PinnedCloudVerifier::new().verify(secret)
}

struct PinnedCloudVerifier {
    http: ureq::Agent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloudVerificationStage {
    Started,
    RequestStarted,
    ResponseHeaders,
    BodyRead,
    TransportFailed,
    BodyFailed,
    Verified,
    Rejected,
}

// No request/account-derived fields. In baseline builds this is zero-sized.
struct CloudVerificationTrace {
    #[cfg(feature = "agent-scheduler-experimental")]
    attempt: Uuid,
    #[cfg(feature = "agent-scheduler-experimental")]
    started: Instant,
    #[cfg(all(test, feature = "agent-scheduler-experimental"))]
    observed: std::cell::RefCell<Vec<CloudVerificationStage>>,
}

impl CloudVerificationTrace {
    fn new() -> Self {
        Self {
            #[cfg(feature = "agent-scheduler-experimental")]
            attempt: Uuid::new_v4(),
            #[cfg(feature = "agent-scheduler-experimental")]
            started: Instant::now(),
            #[cfg(all(test, feature = "agent-scheduler-experimental"))]
            observed: Default::default(),
        }
    }

    #[cfg(feature = "agent-scheduler-experimental")]
    fn line(&self, stage: CloudVerificationStage, status: Option<u16>) -> String {
        let utc_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        format!(
            "[SchedulerQA] cloud_attempt={} stage={stage:?} utc_ms={utc_ms} elapsed_ms={} http={}",
            self.attempt,
            self.started.elapsed().as_millis(),
            status.unwrap_or(0),
        )
    }

    fn emit(&self, _stage: CloudVerificationStage, _status: Option<u16>) {
        #[cfg(feature = "agent-scheduler-experimental")]
        eprintln!("{}", self.line(_stage, _status));
        #[cfg(all(test, feature = "agent-scheduler-experimental"))]
        self.observed.borrow_mut().push(_stage);
    }
}

/// Experimental diagnostics only: never render a transport error or its source.
#[cfg(feature = "agent-scheduler-experimental")]
fn cloud_transport_category(error: &ureq::Error) -> &'static str {
    use std::io::ErrorKind;
    match error {
        ureq::Error::Timeout(timeout) => match timeout {
            ureq::Timeout::Global => "TIMEOUT_GLOBAL",
            ureq::Timeout::Resolve => "TIMEOUT_RESOLVE",
            ureq::Timeout::Connect => "TIMEOUT_CONNECT",
            ureq::Timeout::SendRequest => "TIMEOUT_SEND",
            ureq::Timeout::RecvResponse => "TIMEOUT_RESPONSE",
            ureq::Timeout::RecvBody => "TIMEOUT_BODY",
            _ => "TIMEOUT_OTHER",
        },
        ureq::Error::HostNotFound => "DNS_FAILED",
        ureq::Error::ConnectionFailed => "CONNECT_FAILED",
        ureq::Error::Io(error) => match error.kind() {
            ErrorKind::TimedOut => "IO_TIMEOUT",
            ErrorKind::ConnectionReset => "IO_RESET",
            ErrorKind::ConnectionRefused => "IO_REFUSED",
            ErrorKind::ConnectionAborted => "IO_ABORTED",
            ErrorKind::UnexpectedEof => "IO_EOF",
            _ => "IO_OTHER",
        },
        ureq::Error::Tls(_) | ureq::Error::NativeTls(_) | ureq::Error::TlsRequired => "TLS_FAILED",
        ureq::Error::InvalidProxyUrl | ureq::Error::ConnectProxyFailed(_) => "PROXY_FAILED",
        ureq::Error::RedirectFailed | ureq::Error::TooManyRedirects => "REDIRECT_DENIED",
        _ => "OTHER",
    }
}

impl PinnedCloudVerifier {
    fn new() -> Self {
        // Fixed HTTPS endpoint, OS certificate verifier, no HTTP downgrade
        // or redirects. Fail closed if the corporate proxy / TLS is unavailable.
        let http = ureq::Agent::config_builder()
            .timeout_global(Some(CLOUD_HTTP_BOUND))
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .proxy(ureq::Proxy::try_from_env())
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .provider(ureq::tls::TlsProvider::NativeTls)
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            );
        #[cfg(feature = "agent-scheduler-experimental")]
        let http = {
            // Proof requests are sparse and may be separated by logout/session
            // expiry. Never reuse an idle socket from a previous proof: a silent
            // intermediary can keep it apparently open but discard the request.
            // ureq 3.3.0 also computes pool age as now - now. Disable pooling
            // rather than retrying credentials or relying on idle-age eviction.
            http.max_idle_connections(0)
                .max_idle_connections_per_host(0)
        };
        let http = http.build().new_agent();
        Self { http }
    }

    fn verify(&self, secret: &[u8]) -> Option<String> {
        self.verify_checked(secret).ok()
    }

    /// Safe stage codes only; neither URL response, bearer nor Cloud account
    /// is ever included in error strings or logged in Production.
    fn verify_checked(&self, secret: &[u8]) -> Result<String, &'static str> {
        let trace = CloudVerificationTrace::new();
        trace.emit(CloudVerificationStage::Started, None);
        let result = self.verify_stages(secret, &trace);
        // All errors are internal fixed codes, never a formatted source error.
        #[cfg(feature = "agent-scheduler-experimental")]
        if let Err(stage) = &result {
            eprintln!(
                "[SchedulerQA] cloud_failure={stage} cloud_attempt={}",
                trace.attempt
            );
        }
        trace.emit(
            if result.is_ok() {
                CloudVerificationStage::Verified
            } else {
                CloudVerificationStage::Rejected
            },
            None,
        );
        result
    }

    fn verify_stages(
        &self,
        secret: &[u8],
        trace: &CloudVerificationTrace,
    ) -> Result<String, &'static str> {
        if !(16..=MAX_BEARER).contains(&secret.len())
            || !secret
                .iter()
                .all(|ch| ch.is_ascii_alphanumeric() || b"._~-".contains(ch))
        {
            return Err("INVALID_BEARER_SHAPE");
        }
        let bearer = std::str::from_utf8(secret).map_err(|_| "INVALID_BEARER_ENCODING")?;
        let authorization = Zeroizing::new(format!("Bearer {bearer}"));
        trace.emit(CloudVerificationStage::RequestStarted, None);
        let response = self
            .http
            .get(ME_URL)
            .header("Authorization", authorization.as_str())
            .header("Accept", "application/json")
            .call();
        Self::verify_response(response, trace)
    }

    fn verify_response(
        response: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
        trace: &CloudVerificationTrace,
    ) -> Result<String, &'static str> {
        let mut response = response.map_err(|_error| {
            trace.emit(CloudVerificationStage::TransportFailed, None);
            #[cfg(feature = "agent-scheduler-experimental")]
            eprintln!(
                "[SchedulerQA] cloud_transport={} elapsed_ms={} cloud_attempt={}",
                cloud_transport_category(&_error),
                trace.started.elapsed().as_millis(),
                trace.attempt
            );
            "HTTP_TRANSPORT_FAILED"
        })?;
        let status = response.status().as_u16();
        trace.emit(CloudVerificationStage::ResponseHeaders, Some(status));
        if status != 200 {
            #[cfg(feature = "agent-scheduler-experimental")]
            eprintln!(
                "[SchedulerQA] cloud_http_status={status} cloud_attempt={}",
                trace.attempt
            );
            return Err("CLOUD_HTTP_NOT_200");
        }
        let content_type = response
            .headers()
            .get("Content-Type")
            .ok_or("MISSING_CONTENT_TYPE")?
            .to_str()
            .map_err(|_| "BAD_CONTENT_TYPE")?
            .to_owned();
        let mut bytes = Zeroizing::new(Vec::new());
        response
            .body_mut()
            .as_reader()
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| {
                trace.emit(CloudVerificationStage::BodyFailed, Some(status));
                "CLOUD_RESPONSE_READ_FAILED"
            })?;
        trace.emit(CloudVerificationStage::BodyRead, Some(status));
        parse_cloud_me(status, &content_type, &bytes).ok_or("CLOUD_RESPONSE_CONTRACT_FAILED")
    }
}

/// Scoped, verified-but-NOT-Task-authorized Kernel Agent connection.
/// The registry must be empty before the transport acknowledges a revoke.
#[derive(Default)]
struct AgentGateRegistry {
    active: HashMap<Uuid, (String, String, Instant, Uuid)>,
    task_leases: KernelAgentTaskLeaseRegistry,
    #[cfg(feature = "agent-scheduler-experimental")]
    scheduler_selected: std::collections::HashSet<Uuid>,
}
impl AgentGateRegistry {
    /// Only the first validated Scheduler Enable may select this budget, before
    /// an executor exists. Never renew it on reads or repeated Enable requests.
    #[cfg(feature = "agent-scheduler-experimental")]
    fn select_scheduler_window(&mut self, id: Uuid) -> std::io::Result<()> {
        let deny = || {
            std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Agent session unavailable",
            )
        };
        let (owner, sid, old_end, old_ticket) = self.active.get(&id).cloned().ok_or_else(deny)?;
        if Instant::now() >= old_end || self.scheduler_selected.contains(&id) {
            return Err(deny());
        }
        let end =
            old_end + (ocp_ipc::agent_scheduler_wire::SCHEDULER_VERIFIED_BOUND - PREVIEW_TASK_TTL);
        self.scheduler_selected.insert(id);
        self.task_leases
            .revoke_and_drain(old_ticket, Duration::from_secs(4))?;
        let remaining = end.saturating_duration_since(Instant::now());
        let lease =
            VerifiedTaskLease::after_cloud_verification(&owner, &sid, Uuid::new_v4(), remaining)?;
        let ticket = self.task_leases.bind_verified(lease);
        self.active.insert(id, (owner, sid, end, ticket));
        Ok(())
    }
    fn grant(&mut self, owner: String, sid: String) -> std::io::Result<Uuid> {
        // This is Cloud-proof-only today; no Task dispatch is registered.
        // Its future Task operation permit is bound to a Kernel-created epoch
        // and is not derived from Electron/Godot/Task JSON.
        let lease = VerifiedTaskLease::after_cloud_verification(&owner, &sid, Uuid::new_v4(), {
            #[cfg(feature = "agent-task-preview")]
            {
                PREVIEW_TASK_TTL
            }
            #[cfg(not(feature = "agent-task-preview"))]
            {
                SESSION_TTL
            }
        })?;
        let task_ticket = self.task_leases.bind_verified(lease);
        let key = Uuid::new_v4();
        self.active.insert(
            key,
            (
                owner,
                sid,
                Instant::now() + {
                    #[cfg(feature = "agent-task-preview")]
                    {
                        PREVIEW_TASK_TTL
                    }
                    #[cfg(not(feature = "agent-task-preview"))]
                    {
                        SESSION_TTL
                    }
                },
                task_ticket,
            ),
        );
        Ok(key)
    }
    #[cfg(feature = "agent-task-preview")]
    fn task_preview_identity(&self, id: Uuid) -> std::io::Result<PreviewIdentity> {
        let (owner, sid, expires, ticket) = self.active.get(&id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Agent session expired",
            )
        })?;
        if std::time::Instant::now() >= *expires {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Agent session expired",
            ));
        }
        let lease = self.task_leases.get(*ticket).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Agent Task lease unavailable",
            )
        })?;
        Ok(PreviewIdentity {
            epoch: lease.kernel_epoch(),
            owner: owner.clone(),
            sid: sid.clone(),
            lease,
        })
    }

    fn revoke(&mut self, id: Uuid) -> bool {
        #[cfg(feature = "agent-scheduler-experimental")]
        self.scheduler_selected.remove(&id);
        if let Some((_, _, _, task_ticket)) = self.active.remove(&id) {
            // EOF, account switch, cloud failure and Drop immediately deny all
            // future Task operations, even when clean drain is not possible.
            self.task_leases.revoke_now(task_ticket);
            true
        } else {
            false
        }
    }
    fn revoke_before_ack(&mut self, id: Uuid) -> std::io::Result<()> {
        let task_ticket = self
            .active
            .get(&id)
            .map(|(_, _, _, task_ticket)| *task_ticket)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "Agent session not active",
                )
            })?;
        // Quiescence must be demonstrable before an Agent revoke ACK.
        // Timeout removes the old Task entry and denies ACK; Drop revokes
        // the remaining Cloud proof entry immediately after an error.
        self.task_leases
            .revoke_and_drain(task_ticket, Duration::from_secs(4))?;
        self.active.remove(&id);
        #[cfg(feature = "agent-scheduler-experimental")]
        self.scheduler_selected.remove(&id);
        Ok(())
    }
    #[cfg(test)]
    fn active(&self, id: Uuid) -> bool {
        self.active
            .get(&id)
            .is_some_and(|(_, _, exp, _)| Instant::now() < *exp)
    }
}

struct RevokeOnDrop {
    session: Uuid,
    registry: Arc<Mutex<AgentGateRegistry>>,
}
impl RevokeOnDrop {
    fn revoke(&mut self) {
        // Even a poisoned lock must not retain an authorized entry.
        let mut state = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        state.revoke(self.session);
    }
    fn revoke_before_ack(&mut self) -> std::io::Result<()> {
        // Never acknowledge a revocation unless the actual live entry has
        // been removed. A missing entry or lock error is an error, not success.
        let mut state = self.registry.lock().map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::PermissionDenied, "Agent revoke refused")
        })?;
        state.revoke_before_ack(self.session)
    }
}
impl Drop for RevokeOnDrop {
    fn drop(&mut self) {
        self.revoke(); // EOF, timeout, Cloud failure, panic unwind.
    }
}

/// Only called when BOTH authenticated Host bootstraps succeeded. The Kernel
/// OS thread owns the listener and never routes a Task command through it.
pub fn start(boot: &HostBootstrapPayload, runtime: &TrustedBootstrapProcess) -> Result<(), String> {
    let expected = TrustedRuntimeProcess::from_host_launch(
        runtime.process_id(),
        runtime.process_start_time(),
        runtime.owner_sid(),
    )
    .map_err(|_| "invalid trusted Runtime process")?;
    let pipe = boot.agent_pipe().to_owned();
    let key = Zeroizing::new(boot.sec040().to_owned());
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
    thread::Builder::new()
        .name("ocp-agent-cloud-gate".into())
        .spawn(move || {
            let executor = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(_) => {
                    let _ = ready_tx.send(Err("Agent reactor unavailable".into()));
                    return;
                }
            };
            let listener = {
                let _entered = executor.enter();
                match AsyncAgentListener::bind(&pipe, Duration::from_secs(5)) {
                    Ok(pipe) => pipe,
                    Err(_) => {
                        let _ = ready_tx.send(Err("Agent listener bind rejected".into()));
                        return; // strict isolation: never fall back to legacy IPC
                    }
                }
            };
            if ready_tx.send(Ok(())).is_err() {
                return;
            }
            let cloud = PinnedCloudVerifier::new();
            let registry = Arc::new(Mutex::new(AgentGateRegistry::default()));
            loop {
                let accepted = match executor
                    .block_on(listener.accept_credential_for_runtime(&key, &expected))
                {
                    Ok(accepted) => accepted,
                    Err(_) => continue, // Timeout / unauthorized peers: no Agent grant
                };
                let Some(owner) = cloud.verify(accepted.credential_bytes()) else {
                    continue; // Credential dropped and zeroized; no authorization
                };
                let sid = accepted.peer().os_user_sid().to_owned();
                let session = match registry.lock() {
                    Ok(mut state) => match state.grant(owner, sid) {
                        Ok(id) => id,
                        Err(_) => continue,
                    },
                    Err(_) => return,
                };
                let mut revoker = RevokeOnDrop {
                    session,
                    registry: Arc::clone(&registry),
                };
                let confirmed = match executor.block_on(accepted.confirm_verified()) {
                    Ok(confirmed) => confirmed,
                    Err(_) => continue, // Drop revoker first, fail closed
                };
                // The Kernel revokes before ACK. Preview is an EXPLICITLY
                // COMPILED capability, never default/installed local65.
                #[cfg(feature = "agent-task-preview")]
                {
                    let mut tasks = None;
                    let mut first_request = true;
                    #[cfg(feature = "agent-scheduler-experimental")]
                    let transport_bound = ocp_ipc::agent_scheduler_wire::SCHEDULER_VERIFIED_BOUND;
                    #[cfg(not(feature = "agent-scheduler-experimental"))]
                    let transport_bound = PREVIEW_TASK_TTL;
                    let _ = executor.block_on(confirmed.serve_task_preview(
                        transport_bound,
                        |request| {
                            if first_request {
                                first_request = false;
                                let identity = (|| {
                                    #[allow(unused_mut)]
                                    let mut state = registry.lock().ok()?;
                                    #[cfg(feature = "agent-scheduler-experimental")]
                                    if matches!(&request, ocp_ipc::agent_task_wire::AgentTaskRequest::Scheduler(
                                        ocp_ipc::agent_scheduler_wire::SchedulerRequest::Enable { .. }
                                    )) {
                                        state.select_scheduler_window(session).ok()?;
                                    }
                                    state.task_preview_identity(session).ok()
                                })();
                                tasks = identity.and_then(|identity| PreviewTaskExecutor::from_verified(identity).ok());
                            }
                            tasks.as_mut().map_or_else(ocp_ipc::agent_task_wire::AgentTaskReply::denied, |tasks| tasks.process(request))
                        },
                        || revoker.revoke_before_ack(),
                    ));
                }
                #[cfg(not(feature = "agent-task-preview"))]
                {
                    // Proof-only path stays identical and never runs Task.
                    let _ = executor.block_on(
                        confirmed.revoke_before_ack(SESSION_TTL, || revoker.revoke_before_ack()),
                    );
                }
            }
        })
        .map_err(|_| "Kernel Agent Cloud gate thread unavailable".to_owned())?;
    ready_rx
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| "Kernel Agent listener startup timed out".to_owned())?
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "agent-scheduler-experimental")]
    #[test]
    fn scheduler_window_is_selected_once_from_original_grant_not_renewed() {
        let mut registry = AgentGateRegistry::default();
        let id = registry.grant(ID.into(), "S-1-5-21-20".into()).unwrap();
        let old = registry.task_preview_identity(id).unwrap();
        let original_end = registry.active[&id].2;
        registry.select_scheduler_window(id).unwrap();
        assert_eq!(
            registry.active[&id].2,
            original_end + Duration::from_secs(146)
        );
        assert!(old.verify().is_err());
        assert!(registry.task_preview_identity(id).unwrap().verify().is_ok());
        let selected_end = registry.active[&id].2;
        assert!(registry.select_scheduler_window(id).is_err());
        assert_eq!(registry.active[&id].2, selected_end);
        registry.revoke_before_ack(id).unwrap();
        assert!(registry.select_scheduler_window(id).is_err());
    }

    #[cfg(feature = "agent-scheduler-experimental")]
    #[test]
    fn scheduler_cannot_extend_an_expired_preview_grant() {
        let mut registry = AgentGateRegistry::default();
        let id = registry.grant(ID.into(), "S-1-5-21-20".into()).unwrap();
        registry.active.get_mut(&id).unwrap().2 = Instant::now() - Duration::from_millis(1);
        assert!(registry.select_scheduler_window(id).is_err());
        assert_eq!(PREVIEW_TASK_TTL, Duration::from_secs(38));
    }
    #[cfg(not(feature = "agent-scheduler-experimental"))]
    #[test]
    fn baseline_cloud_timeline_has_no_diagnostic_state() {
        assert_eq!(std::mem::size_of::<CloudVerificationTrace>(), 0);
        assert_eq!(CLOUD_HTTP_BOUND, Duration::from_secs(3));
        let verifier = PinnedCloudVerifier::new();
        assert_eq!(verifier.http.config().max_idle_connections(), 10);
        assert_eq!(verifier.http.config().max_idle_connections_per_host(), 3);
    }

    #[cfg(feature = "agent-scheduler-experimental")]
    #[test]
    fn fresh_proof_policy_preserves_security_and_deadlines() {
        let verifier = PinnedCloudVerifier::new();
        let config = verifier.http.config();
        assert_eq!(config.max_idle_connections(), 0);
        assert_eq!(config.max_idle_connections_per_host(), 0);
        assert!(config.https_only());
        assert_eq!(config.max_redirects(), 0);
        assert_eq!(config.timeouts().global, Some(Duration::from_secs(8)));
    }

    #[cfg(feature = "agent-scheduler-experimental")]
    #[test]
    fn fresh_proof_timeout_does_not_retry_the_request() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let mut held = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline && stop_rx.try_recv().is_err() {
                match listener.accept() {
                    Ok((socket, _)) => held.push(socket),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2))
                    }
                    Err(error) => panic!("fixture accept failed: {:?}", error.kind()),
                }
            }
            held.len()
        });
        let verifier = PinnedCloudVerifier::new();
        let trace = CloudVerificationTrace::new();
        let response = verifier
            .http
            .get(format!("http://{address}/fixture"))
            .config()
            .https_only(false)
            .proxy(None)
            .timeout_global(Some(Duration::from_millis(300)))
            .build()
            .call();
        let result = PinnedCloudVerifier::verify_response(response, &trace);
        stop_tx.send(()).unwrap();
        assert_eq!(server.join().unwrap(), 1);
        assert_eq!(result, Err("HTTP_TRANSPORT_FAILED"));
        assert_eq!(
            *trace.observed.borrow(),
            vec![CloudVerificationStage::TransportFailed]
        );
    }

    #[cfg(feature = "agent-scheduler-experimental")]
    #[test]
    fn new_proof_does_not_reuse_a_silent_previous_connection() {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            // Keep each answered socket alive but never answer a second request
            // on it, modelling an idle connection silently lost by an intermediary.
            let mut held = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline && stop_rx.try_recv().is_err() {
                match listener.accept() {
                    Ok((mut socket, _)) => {
                        socket.set_nonblocking(false).unwrap();
                        socket
                            .set_read_timeout(Some(Duration::from_secs(1)))
                            .unwrap();
                        let mut request = Vec::new();
                        let mut byte = [0_u8; 1];
                        while !request.ends_with(b"\r\n\r\n") {
                            socket.read_exact(&mut byte).unwrap();
                            request.push(byte[0]);
                            assert!(request.len() < 4096);
                        }
                        assert!(!String::from_utf8_lossy(&request)
                            .to_ascii_lowercase()
                            .contains("authorization:"));
                        let body = format!(
                            r#"{{"userId":"{ID}","displayName":null,"createdAt":"2026-10-19"}}"#
                        );
                        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{}", body.len(), body).unwrap();
                        held.push(socket);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2))
                    }
                    Err(error) => panic!("fixture accept failed: {:?}", error.kind()),
                }
            }
            held.len()
        });
        let verifier = PinnedCloudVerifier::new();
        let mut results = Vec::new();
        for _ in 0..2 {
            let trace = CloudVerificationTrace::new();
            // Loopback-only override; never sends a bearer or changes production HTTPS.
            let response = verifier
                .http
                .get(format!("http://{address}/fixture"))
                .config()
                .https_only(false)
                .proxy(None)
                .timeout_global(Some(Duration::from_millis(500)))
                .build()
                .call();
            results.push(PinnedCloudVerifier::verify_response(response, &trace));
        }
        stop_tx.send(()).unwrap();
        let connections = server.join().unwrap();
        assert_eq!(results, vec![Ok(ID.into()), Ok(ID.into())]);
        assert_eq!(
            connections, 2,
            "each explicit proof needs its own connection, not a retry"
        );
    }

    #[cfg(feature = "agent-scheduler-experimental")]
    #[test]
    fn cloud_timeline_separates_headers_body_and_contract_failures() {
        use std::io::Write;
        use CloudVerificationStage::*;
        let verifier = PinnedCloudVerifier::new();
        for (delay_headers, delay_body, status, body, expected, stages) in [
            (
                true,
                false,
                200,
                "{}",
                "HTTP_TRANSPORT_FAILED",
                vec![TransportFailed],
            ),
            (
                false,
                true,
                200,
                "{}",
                "CLOUD_RESPONSE_READ_FAILED",
                vec![ResponseHeaders, BodyFailed],
            ),
            (
                false,
                false,
                200,
                "{}",
                "CLOUD_RESPONSE_CONTRACT_FAILED",
                vec![ResponseHeaders, BodyRead],
            ),
            (
                false,
                false,
                401,
                "secret-body",
                "CLOUD_HTTP_NOT_200",
                vec![ResponseHeaders],
            ),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let server = thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = Vec::new();
                let mut byte = [0_u8; 1];
                while !request.ends_with(b"\r\n\r\n") {
                    socket.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                    assert!(request.len() < 4096);
                }
                assert!(!String::from_utf8_lossy(&request)
                    .to_ascii_lowercase()
                    .contains("authorization:"));
                if delay_headers {
                    thread::sleep(Duration::from_millis(600));
                }
                let headers = format!("HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = socket.write_all(headers.as_bytes());
                if delay_body {
                    thread::sleep(Duration::from_millis(600));
                }
                let _ = socket.write_all(body.as_bytes());
            });
            let trace = CloudVerificationTrace::new();
            // Short bound ONLY on the local fixture request, never real HTTPS.
            let response = verifier
                .http
                .get(format!("http://{address}/fixture"))
                .config()
                .https_only(false)
                .proxy(None)
                .timeout_global(Some(Duration::from_millis(300)))
                .build()
                .call();
            let result = PinnedCloudVerifier::verify_response(response, &trace);
            server.join().unwrap();
            assert_eq!(result, Err(expected));
            assert_eq!(*trace.observed.borrow(), stages);
            for stage in stages {
                assert!(!trace.line(stage, Some(status)).contains("secret"));
            }
        }
        let trace = CloudVerificationTrace::new();
        assert_eq!(
            verifier.verify_stages(b"secret\ninvalid", &trace),
            Err("INVALID_BEARER_SHAPE")
        );
        assert!(
            trace.observed.borrow().is_empty(),
            "invalid credential must never reach HTTP"
        );
        assert_eq!(
            verifier.http.config().timeouts().global,
            Some(Duration::from_secs(8))
        );
    }

    #[cfg(feature = "agent-scheduler-experimental")]
    #[test]
    fn cloud_timeline_is_local_correlated_numeric_and_stage_only() {
        let trace = CloudVerificationTrace::new();
        let other = CloudVerificationTrace::new();
        assert_ne!(trace.attempt, other.attempt);
        for stage in [
            CloudVerificationStage::Started,
            CloudVerificationStage::RequestStarted,
            CloudVerificationStage::ResponseHeaders,
            CloudVerificationStage::BodyRead,
            CloudVerificationStage::Verified,
            CloudVerificationStage::Rejected,
        ] {
            let line = trace.line(stage, Some(200));
            assert!(line.contains(&format!("attempt={}", trace.attempt)));
            assert!(line.contains(&format!("stage={stage:?}")));
            assert!(line.contains("http=200"));
            for field in ["utc_ms=", "elapsed_ms="] {
                let value = line
                    .split(field)
                    .nth(1)
                    .unwrap()
                    .split_whitespace()
                    .next()
                    .unwrap();
                assert!(value.parse::<u128>().is_ok());
            }
            assert!(!line.contains(ME_URL));
            assert!(!line.contains("Authorization"));
        }
        assert!(trace
            .line(CloudVerificationStage::Rejected, None)
            .contains("http=0"));
    }

    #[cfg(feature = "agent-scheduler-experimental")]
    #[test]
    fn scheduler_cloud_http_wait_accepts_delayed_reply_and_remains_bounded() {
        use std::io::Write;
        // Loopback only, fake response, no bearer. Production TLS/endpoint are
        // not modified; only this test request permits HTTP and bypasses proxy.
        let verifier = PinnedCloudVerifier::new();
        assert!(verifier.http.config().https_only());
        assert_eq!(verifier.http.config().max_redirects(), 0);
        for (delay, should_succeed) in [(4, true), (9, false)] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let server = thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = Vec::new();
                let mut byte = [0_u8; 1];
                while !request.ends_with(b"\r\n\r\n") {
                    socket.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                    assert!(request.len() < 4096);
                }
                assert!(!String::from_utf8_lossy(&request)
                    .to_ascii_lowercase()
                    .contains("authorization:"));
                thread::sleep(Duration::from_secs(delay));
                let _ = socket.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                );
            });
            let started = Instant::now();
            let result = verifier
                .http
                .get(format!("http://{address}/fixture"))
                .config()
                .https_only(false)
                .proxy(None)
                .build()
                .call();
            let elapsed = started.elapsed();
            server.join().unwrap();
            assert_eq!(result.is_ok(), should_succeed);
            if !should_succeed {
                assert!(matches!(
                    result,
                    Err(ureq::Error::Timeout(ureq::Timeout::Global))
                ));
                assert!(elapsed >= Duration::from_secs(7) && elapsed < Duration::from_secs(9));
            }
        }
    }

    #[cfg(feature = "agent-scheduler-experimental")]
    #[test]
    #[ignore = "explicit unauthenticated live-network transport diagnosis only"]
    fn cloud_unauthenticated_kernel_client_transport_probe() {
        assert_eq!(
            std::env::var("OCP_S4_UNAUTH_TRANSPORT_PROBE")
                .ok()
                .as_deref(),
            Some("1"),
            "explicit diagnostic opt-in required"
        );
        let verifier = PinnedCloudVerifier::new();
        let mut failures = 0;
        for sample in 1..=2 {
            let started = Instant::now();
            // No bearer, account identifier or response-body output. Same
            // fixed client/TLS/proxy/global bound as real Kernel verification.
            match verifier
                .http
                .get(ME_URL)
                .header("Accept", "application/json")
                .call()
            {
                Ok(response) => {
                    let status = response.status().as_u16();
                    eprintln!(
                        "[SchedulerTransportProbe] sample={sample} http={status} elapsed_ms={}",
                        started.elapsed().as_millis()
                    );
                    if status != 401 {
                        failures += 1;
                    }
                }
                Err(error) => {
                    eprintln!(
                        "[SchedulerTransportProbe] sample={sample} category={} elapsed_ms={}",
                        cloud_transport_category(&error),
                        started.elapsed().as_millis()
                    );
                    failures += 1;
                }
            }
        }
        assert_eq!(
            failures, 0,
            "unauthenticated transport probe failed; no identity/session was tested"
        );
    }
    #[cfg(feature = "agent-scheduler-experimental")]
    #[test]
    fn cloud_transport_categories_never_format_untrusted_error_payloads() {
        let cases = [
            (
                ureq::Error::Timeout(ureq::Timeout::Global),
                "TIMEOUT_GLOBAL",
            ),
            (
                ureq::Error::Timeout(ureq::Timeout::Resolve),
                "TIMEOUT_RESOLVE",
            ),
            (
                ureq::Error::Timeout(ureq::Timeout::Connect),
                "TIMEOUT_CONNECT",
            ),
            (ureq::Error::HostNotFound, "DNS_FAILED"),
            (ureq::Error::ConnectionFailed, "CONNECT_FAILED"),
            (
                ureq::Error::Io(std::io::Error::new(
                    std::io::ErrorKind::ConnectionReset,
                    "secret-owner-token-host",
                )),
                "IO_RESET",
            ),
            (
                ureq::Error::Tls("secret-certificate-token-host"),
                "TLS_FAILED",
            ),
            (
                ureq::Error::ConnectProxyFailed("secret-proxy-password-host".into()),
                "PROXY_FAILED",
            ),
            (
                ureq::Error::BadUri("secret-account-token-url".into()),
                "OTHER",
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(cloud_transport_category(&error), expected);
            assert!(!cloud_transport_category(&error).contains("secret"));
        }
    }
    use super::*;

    const ID: &str = "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10";
    /// Dedicated *ignored* physical acceptance. A Windows QA script sends a
    /// disposable Cloud bearer through the test process's private stdin.
    /// Do not accept bearer via CLI argv/env, and NEVER print bearer/user ID.
    /// This proves Kernel pinned HTTPS /v1/me verification, not Desktop IPC.
    #[test]
    #[ignore = "requires explicit disposable QA Cloud bearer over process stdin"]
    fn kernel_physical_pinned_cloud_me_accepts_real_qa_token() {
        use std::io::Read;
        let mut secret = Zeroizing::new(Vec::<u8>::new());
        std::io::stdin()
            .lock()
            .take(MAX_BEARER as u64 + 2)
            .read_to_end(&mut secret)
            .expect("QA stdin not readable");
        while matches!(secret.last(), Some(b'\r' | b'\n')) {
            secret.pop();
        }
        // Physical QA harness ONLY: Windows PowerShell 5.1 can prepend a
        // UTF-8 BOM to redirected process stdin. Remove that transport marker
        // before testing the real Kernel verifier; production IPC token parsing
        // never accepts or strips a BOM.
        if secret.starts_with(&[0xef, 0xbb, 0xbf]) {
            secret.drain(..3);
            eprintln!("KERNEL_QA_STDIN_BOM_STRIPPED=TRUE");
        }
        // ONLY length + classification for physical QA stdout. Never print
        // any bearer bytes, prefix, account, Cloud response or secret digest.
        let class = if secret.is_empty() {
            "EMPTY"
        } else if secret.starts_with(&[0xef, 0xbb, 0xbf]) {
            "UTF8_BOM"
        } else if !secret
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"._~-".contains(b))
        {
            "NON_TOKEN_BYTES"
        } else {
            "VALID_ASCII"
        };
        eprintln!("KERNEL_QA_STDIN_CLASS={class}");
        eprintln!("KERNEL_QA_STDIN_LENGTH={}", secret.len());
        assert!(
            (16..=MAX_BEARER).contains(&secret.len()),
            "test bearer absent/oversized"
        );
        let accepted = PinnedCloudVerifier::new().verify_checked(&secret);
        if let Err(stage) = accepted {
            eprintln!("KERNEL_PINNED_SAFE_STAGE={stage}");
            panic!("Kernel pinned Cloud /v1/me rejected disposable QA account");
        }
        eprintln!("KERNEL_PINNED_CLOUD_ME=PASS");
    }

    #[test]
    fn cloud_payload_rejects_malformed_content_type_redirect_status_and_identity() {
        let valid = format!(
            r#"{{"userId":"{ID}","displayName":"Example","createdAt":"2026-01-01T00:00:00Z"}}"#
        );
        assert_eq!(
            parse_cloud_me(200, "application/json; charset=utf-8", valid.as_bytes()),
            Some(ID.into())
        );
        for anonymous_name in [serde_json::json!(""), serde_json::Value::Null] {
            let case = serde_json::json!({
                "userId": ID,
                "displayName": anonymous_name,
                "createdAt": "2026-01-01T00:00:00Z"
            });
            let encoded = serde_json::to_vec(&case).unwrap();
            assert_eq!(
                parse_cloud_me(200, "application/json", &encoded),
                Some(ID.into()),
                "Cloud profile name is optional identity metadata"
            );
        }
        let unexpected = valid.replace(
            r#""displayName":"Example""#,
            r#""displayName":"Example","role":"admin""#,
        );
        assert!(
            parse_cloud_me(200, "application/json", unexpected.as_bytes()).is_none(),
            "Cloud response must reject unexpected authorization metadata"
        );
        for status in [201, 302, 401, 403, 500] {
            assert!(parse_cloud_me(status, "application/json", valid.as_bytes()).is_none());
        }
        assert!(parse_cloud_me(200, "text/html", valid.as_bytes()).is_none());
        assert!(parse_cloud_me(200, "application/json", br#"{"userId":"forged"}"#).is_none());
        assert!(parse_cloud_me(200, "application/json", &vec![b'0'; 4097]).is_none());
    }
    #[test]
    fn verified_agent_gate_revocation_is_connection_scoped_and_idempotent() {
        let registry = Arc::new(Mutex::new(AgentGateRegistry::default()));
        let a = registry
            .lock()
            .unwrap()
            .grant(
                "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10".into(),
                "S-1-5-21-1".into(),
            )
            .unwrap();
        let b = registry
            .lock()
            .unwrap()
            .grant(
                "0a229015-6a5d-7f31-8d5f-b3904c3b6b10".into(),
                "S-1-5-21-2".into(),
            )
            .unwrap();
        let mut one = RevokeOnDrop {
            session: a,
            registry: Arc::clone(&registry),
        };
        one.revoke();
        one.revoke();
        assert!(!registry.lock().unwrap().active(a));
        assert!(registry.lock().unwrap().active(b));
        drop(one);
        assert!(registry.lock().unwrap().active(b));
        let two = RevokeOnDrop {
            session: b,
            registry: Arc::clone(&registry),
        };
        drop(two);
        assert!(!registry.lock().unwrap().active(b));
    }
    #[test]
    fn s11m_cloud_gate_waits_for_task_lease_before_revocation_ack() {
        use std::{sync::mpsc, thread};
        let registry = Arc::new(Mutex::new(AgentGateRegistry::default()));
        let session = registry
            .lock()
            .unwrap()
            .grant(ID.into(), "S-1-5-21-20".into())
            .unwrap();
        let task = {
            let state = registry.lock().unwrap();
            let id = state.active.get(&session).unwrap().3;
            state.task_leases.get(id).unwrap()
        };
        let permit = task.fixture_enter().unwrap();
        let (tx, rx) = mpsc::channel();
        let gate = Arc::clone(&registry);
        let worker = thread::spawn(move || {
            let mut revoker = RevokeOnDrop {
                session,
                registry: gate,
            };
            tx.send(()).unwrap();
            revoker.revoke_before_ack()
        });
        rx.recv().unwrap();
        let limit = Instant::now() + Duration::from_secs(1);
        while permit.is_active() && Instant::now() < limit {
            thread::yield_now();
        }
        assert!(
            !permit.is_active(),
            "logout must reject in-flight side effects"
        );
        assert_eq!(
            task.active_count(),
            1,
            "permit remains in-flight before drain"
        );
        drop(permit);
        assert!(
            worker.join().unwrap().is_ok(),
            "ACK only after task quiesces"
        );
        assert!(!registry.lock().unwrap().active(session));
    }

    #[test]
    fn s11m_cloud_gate_no_second_ack_after_revoked_epoch() {
        let registry = Arc::new(Mutex::new(AgentGateRegistry::default()));
        let session = registry
            .lock()
            .unwrap()
            .grant(ID.into(), "S-1-5-21-20".into())
            .unwrap();
        let mut gate = RevokeOnDrop {
            session,
            registry: Arc::clone(&registry),
        };
        assert!(gate.revoke_before_ack().is_ok());
        assert!(gate.revoke_before_ack().is_err());
        assert!(!registry.lock().unwrap().active(session));
    }

    #[test]
    fn cloud_endpoint_is_fixed_https_no_runtime_override() {
        assert_eq!(
            ME_URL,
            "https://cpetxqbqyrtpppbicdbw.supabase.co/functions/v1/cloud-api/v1/me"
        );
        assert!(ME_URL.starts_with("https://"));
    }
}
