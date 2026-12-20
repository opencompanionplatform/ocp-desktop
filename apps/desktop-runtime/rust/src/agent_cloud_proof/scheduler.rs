//! One explicit finite Scheduler session. No timer submits commands or reconnects.
#![forbid(unsafe_code)]

use super::*;
use ocp_ipc::{
    agent_scheduler_wire::{self as wire, RequestSchema, SchedulerReply, SchedulerRequest},
    agent_task_wire::{AgentTaskReply, AgentTaskRequest},
};
use tokio::sync::mpsc;
use uuid::Uuid;

const SESSION_BOUND: Duration = wire::SCHEDULER_NATIVE_BOUND;
const OP_BOUND: Duration = Duration::from_secs(4);

enum FailureStage {
    StartActive,
    StartInput,
    StartMailbox,
    StartPeer,
    StartCleanup,
    StartThread,
    ShutdownAck,
    PeerHandshake,
    CloudVerification,
    KernelReply,
}
impl FailureStage {
    fn label(&self) -> &'static str {
        match self {
            Self::StartActive => "START_ALREADY_ACTIVE",
            Self::StartInput => "START_INPUT_REJECTED",
            Self::StartMailbox => "START_MAILBOX_REJECTED",
            Self::StartPeer => "START_PEER_REJECTED",
            Self::StartCleanup => "START_PREVIOUS_STOP_UNCONFIRMED",
            Self::StartThread => "START_THREAD_FAILED",
            Self::ShutdownAck => "SHUTDOWN_ACK_FAILED",
            Self::PeerHandshake => "PRIVATE_PEER_HANDSHAKE",
            Self::CloudVerification => "CLOUD_VERIFICATION",
            Self::KernelReply => "KERNEL_REQUEST_OR_REPLY",
        }
    }
    fn record(self) {
        // Experimental build only. Never format a transport error or payload.
        eprintln!("[SchedulerQA] failure={}", self.label());
    }
}

struct Mailbox {
    generation: u64,
    pending: Option<Uuid>,
    output: Option<String>,
    pre_authority_failure: bool,
}
impl Mailbox {
    fn new(generation: u64) -> Self {
        Self {
            generation,
            pending: None,
            output: None,
            pre_authority_failure: false,
        }
    }
    fn reserve(&mut self, generation: u64, id: Uuid) -> bool {
        if generation == 0
            || generation != self.generation
            || id.is_nil()
            || id.get_variant() != uuid::Variant::RFC4122
            || !matches!(id.get_version_num(), 4 | 7)
            || self.pending.is_some()
        {
            return false;
        }
        self.pending = Some(id);
        true
    }
    fn publish(&mut self, generation: u64, id: Uuid, reply: Option<SchedulerReply>) -> bool {
        if generation == 0
            || self.generation != generation
            || self.pending != Some(id)
            || self.output.is_some()
        {
            return false;
        }
        self.output = Some(
            serde_json::json!({
                "requestId": id.to_string(), "generation": generation,
                "status": if reply.is_some() { "ok" } else { "unavailable" }, "reply": reply
            })
            .to_string(),
        );
        true
    }
    fn take(&mut self, generation: u64) -> Option<String> {
        if generation == 0 || generation != self.generation {
            return None;
        }
        let output = self.output.take()?;
        self.pending = None;
        Some(output)
    }
    fn publish_denied(&mut self, generation: u64, id: Uuid) {
        if self.publish(generation, id, None) {
            self.output = Some(serde_json::json!({"requestId":id.to_string(),"generation":generation,"status":"denied","reply":null}).to_string());
        }
    }
    fn invalidate(&mut self) {
        self.generation = 0;
        self.pending = None;
        self.output = None;
    }
}

pub(super) struct Session {
    commands: mpsc::Sender<(Uuid, SchedulerRequest)>,
    mailbox: Arc<Mutex<Mailbox>>,
    expires: std::time::Instant,
}
impl Session {
    pub(super) fn failed_before_authority(&self) -> bool {
        self.mailbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pre_authority_failure
    }
    pub(super) fn expired(&self) -> bool {
        std::time::Instant::now() >= self.expires
    }
    pub(super) fn invalidate(self) {
        self.mailbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .invalidate();
    }
}

impl NativeAgentCloudProof {
    /// Called only after separate native Scheduler consent by trusted CloudSession.
    pub fn start_scheduler(
        &mut self,
        boot: &HostBootstrapPayload,
        token: Zeroizing<String>,
        generation: u64,
        id: Uuid,
    ) -> Result<(), &'static str> {
        if self.scheduler.is_some()
            && matches!(self.state(), ProofState::Pending | ProofState::Verified)
        {
            FailureStage::StartActive.record();
            return Err("Scheduler unavailable");
        }
        if generation == 0
            || generation < self.generation
            || !(16..=16_384).contains(&token.len())
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._~-".contains(&b))
        {
            FailureStage::StartInput.record();
            return Err("Scheduler unavailable");
        }
        let mut mailbox = Mailbox::new(generation);
        if !mailbox.reserve(generation, id) {
            FailureStage::StartMailbox.record();
            return Err("Scheduler unavailable");
        }
        let kernel = boot.agent_server().ok_or_else(|| {
            FailureStage::StartPeer.record();
            "Scheduler unavailable"
        })?;
        let expected = TrustedKernelProcess::from_host_launch(
            kernel.process_id(),
            kernel.process_start_time(),
            kernel.owner_sid(),
        )
        .map_err(|_| {
            FailureStage::StartPeer.record();
            "Scheduler unavailable"
        })?;
        let pipe = boot.agent_pipe().to_owned();
        let sec040 = Zeroizing::new(boot.sec040().to_owned());
        if !self.revoke() {
            FailureStage::StartCleanup.record();
            return Err("Scheduler unavailable");
        }
        let (commands, receiver) = mpsc::channel(1);
        let expires = std::time::Instant::now() + SESSION_BOUND;
        let mailbox = Arc::new(Mutex::new(mailbox));
        let output = Arc::clone(&mailbox);
        self.generation = generation;
        self.stop.store(false, Ordering::Release);
        set_state(&self.state, ProofState::Pending);
        let stop = Arc::clone(&self.stop);
        let state = Arc::clone(&self.state);
        let started = thread::Builder::new()
            .name("ocp-scheduler-native".into())
            .spawn(move || {
                run(
                    &pipe, &expected, &sec040, token, generation, id, expires, receiver, &output,
                    &stop, &state,
                );
            });
        match started {
            Ok(worker) => {
                self.worker = Some(worker);
                self.scheduler = Some(Session {
                    commands,
                    mailbox,
                    expires,
                });
                Ok(())
            }
            Err(_) => {
                FailureStage::StartThread.record();
                self.stop.store(true, Ordering::Release);
                set_state(&self.state, ProofState::Failed);
                Err("Scheduler unavailable")
            }
        }
    }

    pub fn scheduler_submit(&mut self, generation: u64, id: Uuid, raw: &str) -> bool {
        if generation != self.generation || self.state() != ProofState::Verified {
            return false;
        }
        let Ok(request) = wire::parse_request(raw.as_bytes()) else {
            return false;
        };
        if matches!(request, SchedulerRequest::Enable { .. }) {
            return false;
        }
        let Some(session) = &self.scheduler else {
            return false;
        };
        if session.expired() {
            return false;
        }
        let mut mailbox = session.mailbox.lock().unwrap_or_else(|e| e.into_inner());
        if !mailbox.reserve(generation, id) {
            return false;
        }
        if session.commands.try_send((id, request)).is_err() {
            mailbox.pending = None;
            return false;
        }
        true
    }

    pub fn take_scheduler_result(&mut self, generation: u64) -> Option<String> {
        if generation != self.generation {
            return None;
        }
        let session = self.scheduler.as_ref()?;
        if session.expired() {
            return None;
        }
        session
            .mailbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take(generation)
    }
}

fn checked_reply(request: &SchedulerRequest, raw: AgentTaskReply) -> Option<SchedulerReply> {
    if !raw.ok || raw.error_code.is_some() {
        return None;
    }
    let bytes = serde_json::to_vec(&raw.payload?).ok()?;
    let reply = wire::parse_reply(&bytes).ok()?;
    wire::validate_reply_for(request, &reply).ok()?;
    Some(reply)
}

#[allow(clippy::too_many_arguments)]
fn run(
    pipe: &str,
    kernel: &TrustedKernelProcess,
    sec040: &str,
    token: Zeroizing<String>,
    generation: u64,
    first_id: Uuid,
    expires: std::time::Instant,
    mut commands: mpsc::Receiver<(Uuid, SchedulerRequest)>,
    mailbox: &Arc<Mutex<Mailbox>>,
    stop: &AtomicBool,
    state: &Arc<Mutex<ProofState>>,
) {
    // Only these local startup paths can prove that NO Scheduler request was
    // submitted. Read this marker only after joining the owned worker.
    let fail_before_authority = || {
        let mut output = mailbox.lock().unwrap_or_else(|e| e.into_inner());
        output.pre_authority_failure = true;
        output.publish(generation, first_id, None);
        set_state(state, ProofState::Failed);
    };
    let publish = |id, reply| {
        mailbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .publish(generation, id, reply);
    };
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        fail_before_authority();
        return;
    };
    rt.block_on(async {
        // Starts before handshake: conservative relative to the Scheduler-only
        // 184s Kernel bound anchored to the original verified Cloud grant.
        let expires = tokio::time::Instant::from_std(expires);
        let pending = tokio::select! {
            value = begin_pending_agent_session(pipe, kernel, sec040, token.as_bytes(), Duration::from_secs(5)) => value,
            () = until_stopped(stop) => { set_state(state, ProofState::Revoked); return; }
            () = tokio::time::sleep_until(expires) => { set_state(state, ProofState::Revoked); return; }
        };
        drop(token);
        let Ok(pending) = pending else { FailureStage::PeerHandshake.record(); fail_before_authority(); return; };
        let verified = tokio::select! {
            value = pending.await_scheduler_cloud_verified() => value,
            () = until_stopped(stop) => { set_state(state, ProofState::Revoked); return; }
            () = tokio::time::sleep_until(expires) => { set_state(state, ProofState::Revoked); return; }
        };
        let Ok(mut verified) = verified else { FailureStage::CloudVerification.record(); fail_before_authority(); return; };
        let mut current = (first_id, SchedulerRequest::Enable { schema: RequestSchema::V1 });
        loop {
            if stop.load(Ordering::Acquire) || tokio::time::Instant::now() >= expires { break; }
            let (id, request) = current;
            let disable = matches!(request, SchedulerRequest::Disable { .. });
            // Do not cancel an in-flight framed request and then send R into its response.
            // It is bounded to 4s; logout joins and discards before returning.
            let response = verified.preview_task(&AgentTaskRequest::Scheduler(request.clone()), OP_BOUND).await;
            let denied = matches!(request, SchedulerRequest::Control { .. } | SchedulerRequest::ReferenceCreate { .. })
                && response.as_ref().is_ok_and(|raw| !raw.ok && raw.payload.is_none() && raw.error_code.as_deref() == Some("agent-task-denied"));
            let reply = response.ok().and_then(|raw| checked_reply(&request, raw));
            if stop.load(Ordering::Acquire) || tokio::time::Instant::now() >= expires { break; }
            if disable {
                let closed = verified.revoke_and_wait(OP_BOUND).await.is_ok();
                if !closed { FailureStage::ShutdownAck.record(); }
                if !stop.load(Ordering::Acquire) { publish(id, if closed { reply } else { None }); }
                set_state(state, if closed { ProofState::Revoked } else { ProofState::Failed });
                return;
            }
            if reply.is_none() && !denied {
                FailureStage::KernelReply.record();
                // Denial/error closes authority. No retry/reconnect and no raw error projection.
                let _ = verified.revoke_and_wait(OP_BOUND).await;
                if !stop.load(Ordering::Acquire) { publish(id, None); }
                set_state(state, ProofState::Failed); return;
            }
            set_state(state, ProofState::Verified);
            if denied {
                // An exact mutation denial (e.g. CAS conflict) is not a grant,
                // health observation or transport failure. Never retry it.
                mailbox.lock().unwrap_or_else(|e| e.into_inner()).publish_denied(generation, id);
            } else {
                publish(id, reply);
            }
            current = tokio::select! {
                command = commands.recv() => match command { Some(command) => command, None => break },
                () = until_stopped(stop) => break,
                () = tokio::time::sleep_until(expires) => break,
            };
        }
        // Any buffered successful observation is no longer live authority.
        mailbox.lock().unwrap_or_else(|e| e.into_inner()).invalidate();
        let closed = verified.revoke_and_wait(OP_BOUND).await.is_ok();
        if !closed { FailureStage::ShutdownAck.record(); }
        set_state(state, if closed { ProofState::Revoked } else { ProofState::Failed });
    });
}

#[cfg(test)]
#[path = "scheduler_tests.rs"]
mod tests;
