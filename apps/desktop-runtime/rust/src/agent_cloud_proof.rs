//! S1.1M opt-in Native Agent Cloud proof sender.
//! Called only by the authenticated Runtime CloudSession after user consent.
//! Never publishes a bearer to the event bus, task envelopes or log output.
//! A short-lived verified proof does NOT authorize Task execution.
#![forbid(unsafe_code)]

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use ocp_ipc::{
    agent_async::{begin_pending_agent_session, TrustedKernelProcess},
    host_bootstrap::HostBootstrapPayload,
};
use zeroize::Zeroizing;

#[cfg(feature = "agent-scheduler-experimental")]
mod scheduler;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ProofState {
    Idle,
    Pending,
    Verified,
    Revoked,
    Failed,
}

pub struct NativeAgentCloudProof {
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<ProofState>>,
    worker: Option<JoinHandle<()>>,
    generation: u64,
    #[cfg(feature = "agent-scheduler-experimental")]
    scheduler: Option<scheduler::Session>,
    #[cfg(feature = "agent-scheduler-experimental")]
    scheduler_shutdown_uncertain: bool,
    #[cfg(feature = "agent-task-preview")]
    preview_result: Arc<Mutex<Option<Zeroizing<String>>>>,
}

impl NativeAgentCloudProof {
    /// No privileges are granted merely by constructing an idle sender.
    pub fn new() -> Self {
        Self {
            stop: Arc::new(AtomicBool::new(true)),
            state: Arc::new(Mutex::new(ProofState::Idle)),
            worker: None,
            generation: 0,
            #[cfg(feature = "agent-scheduler-experimental")]
            scheduler: None,
            #[cfg(feature = "agent-scheduler-experimental")]
            scheduler_shutdown_uncertain: false,
            #[cfg(feature = "agent-task-preview")]
            preview_result: Arc::new(Mutex::new(None)),
        }
    }

    pub fn state(&self) -> ProofState {
        let state = *self.state.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(feature = "agent-scheduler-experimental")]
        if matches!(state, ProofState::Pending | ProofState::Verified)
            && self
                .scheduler
                .as_ref()
                .is_some_and(|session| session.expired())
        {
            return ProofState::Revoked;
        }
        state
    }

    /// The caller must possess the typed bootstrap from the verified Launcher
    /// and must explicitly consent in this in-memory CloudSession generation.
    pub fn activate(
        &mut self,
        boot: &HostBootstrapPayload,
        token: Zeroizing<String>,
        generation: u64,
    ) -> Result<(), &'static str> {
        if self.worker.is_some() || generation == 0 || generation < self.generation {
            return Err("Agent session generation already consumed");
        }
        if !(16..=16_384).contains(&token.len())
            || !token
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._~-".contains(&c))
        {
            return Err("Invalid private credential");
        }
        let kernel = boot
            .agent_server()
            .ok_or("Agent Kernel proof unavailable")?;
        let expected = TrustedKernelProcess::from_host_launch(
            kernel.process_id(),
            kernel.process_start_time(),
            kernel.owner_sid(),
        )
        .map_err(|_| "Agent Kernel OS proof invalid")?;
        let pipe = boot.agent_pipe().to_owned();
        let sec040 = Zeroizing::new(boot.sec040().to_owned());
        self.stop.store(false, Ordering::Release);
        self.generation = generation;
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = ProofState::Pending;
        let stop = Arc::clone(&self.stop);
        let state = Arc::clone(&self.state);
        let started = thread::Builder::new()
            .name("ocp-agent-proof-native".into())
            .spawn(move || {
                run_once(&pipe, &expected, &sec040, &token, &stop, &state);
            });
        match started {
            Ok(worker) => {
                self.worker = Some(worker);
                Ok(())
            }
            Err(_) => {
                // A failed thread spawn must never leave a fake Pending grant
                // or an uncancelled stop flag observable by the Runtime UI.
                self.stop.store(true, Ordering::Release);
                *self.state.lock().unwrap_or_else(|e| e.into_inner()) = ProofState::Failed;
                Err("Could not start private Agent proof worker")
            }
        }
    }

    /// One explicit user-directed preview request on a new, verified private
    /// pipe. Never called on login/restore/refresh. The existing proof-only
    /// worker is revoked first, so the listener never has concurrent sessions.
    #[cfg(feature = "agent-task-preview")]
    pub fn start_preview_meeting_notes(
        &mut self,
        boot: &HostBootstrapPayload,
        token: Zeroizing<String>,
        generation: u64,
        notes: Zeroizing<String>,
        request_key: String,
        use_local_model: bool,
    ) -> Result<(), &'static str> {
        if uuid::Uuid::parse_str(&request_key).is_err()
            || generation == 0
            || generation < self.generation
            || notes.trim().is_empty()
            || notes.len() > 32 * 1024
            || notes.chars().any(|ch| ch == '\0')
            || !(16..=16_384).contains(&token.len())
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._~-".contains(&b))
        {
            return Err("Agent preview rejected");
        }
        let kernel = boot
            .agent_server()
            .ok_or("Kernel Agent preview unavailable")?;
        let expected = TrustedKernelProcess::from_host_launch(
            kernel.process_id(),
            kernel.process_start_time(),
            kernel.owner_sid(),
        )
        .map_err(|_| "Invalid Kernel Agent OS peer")?;
        let pipe = boot.agent_pipe().to_owned();
        let sec040 = Zeroizing::new(boot.sec040().to_owned());
        // No Task request may coexist with the short-lived proof session.
        if !self.revoke() {
            return Err("Could not revoke previous Agent proof");
        }
        self.generation = generation;
        self.stop.store(false, Ordering::Release);
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = ProofState::Pending;
        let stop = Arc::clone(&self.stop);
        let state = Arc::clone(&self.state);
        let result = Arc::clone(&self.preview_result);
        let thread = thread::Builder::new()
            .name("ocp-agent-task-preview".into())
            .spawn(move || {
                use ocp_ipc::agent_task_wire::AgentTaskRequest;
                let request = if use_local_model {
                    AgentTaskRequest::PrepareLocalModelMeetingNotes {
                        notes: notes.to_string(),
                        idempotency_key: format!("model-notes-{request_key}"),
                    }
                } else {
                    AgentTaskRequest::PrepareMeetingNotes {
                        notes: notes.to_string(),
                        idempotency_key: format!("notes-{request_key}"),
                    }
                };
                run_one_preview_task(&pipe, &expected, &sec040, &token, request, &stop, &state, &result)
            });
        match thread {
            Ok(worker) => {
                self.worker = Some(worker);
                Ok(())
            }
            Err(_) => {
                self.stop.store(true, Ordering::Release);
                set_state(&self.state, ProofState::Failed);
                Err("Could not launch Agent Task preview")
            }
        }
    }

    /// S7 opt-in, read-only delegated inspection through the same Cloud-
    /// verified OS-pinned private pipe used by existing preview operations.
    /// No renderer-supplied owner, capabilities or tools enter the request.
    #[cfg(feature = "agent-delegation-experimental")]
    pub fn start_preview_delegation_request(
        &mut self,
        boot: &HostBootstrapPayload,
        token: Zeroizing<String>,
        generation: u64,
        task_id: uuid::Uuid,
        child_id: uuid::Uuid,
        request_key: String,
        operation: &str,
    ) -> Result<(), &'static str> {
        if generation == 0 || generation < self.generation
            || uuid::Uuid::parse_str(&request_key).is_err()
            || !(16..=16_384).contains(&token.len())
            || !token.bytes().all(|b| b.is_ascii_alphanumeric() || b"._~-".contains(&b)) {
            return Err("Delegation preview rejected");
        }
        if !matches!(operation, "create" | "inspect" | "get" | "cancel") {
            return Err("Delegation operation not permitted");
        }
        let kernel = boot.agent_server().ok_or("Kernel delegation preview unavailable")?;
        let expected = TrustedKernelProcess::from_host_launch(
            kernel.process_id(), kernel.process_start_time(), kernel.owner_sid(),
        ).map_err(|_| "Invalid Kernel Agent OS peer")?;
        if !self.revoke() { return Err("Could not revoke previous Agent proof"); }
        self.generation = generation;
        self.stop.store(false, Ordering::Release);
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = ProofState::Pending;
        let pipe = boot.agent_pipe().to_owned();
        let sec040 = Zeroizing::new(boot.sec040().to_owned());
        let stop = Arc::clone(&self.stop);
        let state = Arc::clone(&self.state);
        let result = Arc::clone(&self.preview_result);
        use ocp_ipc::agent_task_wire::AgentTaskRequest;
        let request = match operation {
            "create" => AgentTaskRequest::Create {
                goal: "S7 QA read-only delegated inspection".to_owned(),
                idempotency_key: format!("s7-qa-{request_key}"),
            },
            "inspect" => AgentTaskRequest::DelegateInspect {
                task_id, child_id, idempotency_key: request_key,
            },
            "get" => AgentTaskRequest::GetDelegation { task_id, child_id },
            "cancel" => AgentTaskRequest::CancelDelegation { task_id, child_id },
            _ => return Err("Delegation operation not permitted"),
        };
        match thread::Builder::new().name("ocp-s7-delegation-preview".into()).spawn(move || {
            run_one_preview_task(&pipe, &expected, &sec040, &token, request, &stop, &state, &result)
        }) {
            Ok(worker) => { self.worker = Some(worker); Ok(()) }
            Err(_) => {
                self.stop.store(true, Ordering::Release);
                set_state(&self.state, ProofState::Failed);
                Err("Could not launch delegated inspection")
            }
        }
    }

    /// One *explicit* QA-only mock email action. The recipient, subject,
    /// body, and simulationOnly flag are fixed by trusted Rust. No renderer
    /// input can select a mailbox, tool or capability.
    #[cfg(feature = "agent-task-preview")]
    pub fn start_preview_mock_email(
        &mut self,
        boot: &HostBootstrapPayload,
        token: Zeroizing<String>,
        generation: u64,
        request_key: String,
    ) -> Result<(), &'static str> {
        if uuid::Uuid::parse_str(&request_key).is_err()
            || generation == 0
            || generation < self.generation
            || !(16..=16_384).contains(&token.len())
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._~-".contains(&b))
        {
            return Err("Mock QA request rejected");
        }
        let kernel = boot.agent_server().ok_or("Kernel task unavailable")?;
        let expected = TrustedKernelProcess::from_host_launch(
            kernel.process_id(),
            kernel.process_start_time(),
            kernel.owner_sid(),
        )
        .map_err(|_| "Invalid Kernel peer")?;
        let pipe = boot.agent_pipe().to_owned();
        let sec040 = Zeroizing::new(boot.sec040().to_owned());
        if !self.revoke() {
            return Err("Could not revoke previous Agent session");
        }
        self.generation = generation;
        self.stop.store(false, Ordering::Release);
        set_state(&self.state, ProofState::Pending);
        let stop = Arc::clone(&self.stop);
        let state = Arc::clone(&self.state);
        let result = Arc::clone(&self.preview_result);
        let started = thread::Builder::new()
            .name("ocp-agent-mock-email-qa".into())
            .spawn(move || {
                run_one_mock_email(
                    &pipe,
                    &expected,
                    &sec040,
                    &token,
                    &request_key,
                    &stop,
                    &state,
                    &result,
                );
            });
        match started {
            Ok(worker) => {
                self.worker = Some(worker);
                Ok(())
            }
            Err(_) => {
                self.stop.store(true, Ordering::Release);
                set_state(&self.state, ProofState::Failed);
                Err("Could not start QA mock action")
            }
        }
    }

    /// Returns only the selected Task output; never a bearer/SID/SEC-040 key.
    /// Consumes it once so a later login/account switch cannot replay it.
    #[cfg(feature = "agent-task-preview")]
    pub fn take_preview_result(&mut self) -> Option<String> {
        self.preview_result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .map(|zeroized| zeroized.to_string())
    }

    /// Called synchronously on login switch, token refresh, logout or exit.
    /// Once stop is set there is no path to acquire or use a new Agent proof.
    /// The worker closes its private pipe and requests R/A after verification.
    pub fn revoke(&mut self) -> bool {
        self.stop.store(true, Ordering::Release);
        let completed = if let Some(worker) = self.worker.take() {
            worker.join().is_ok()
        } else {
            true
        };
        #[cfg(feature = "agent-scheduler-experimental")]
        let completed = {
            if self.scheduler.as_ref().is_some_and(|session| {
                !completed
                    || (self.state() == ProofState::Failed && !session.failed_before_authority())
            }) {
                self.scheduler_shutdown_uncertain = true;
            }
            // Cleaning a joined startup rejection is NOT a successful Scheduler
            // shutdown ACK. Once authority might have been requested, retain an
            // uncertain-stop barrier even after the old mailbox is discarded.
            completed && !self.scheduler_shutdown_uncertain
        };
        #[cfg(feature = "agent-scheduler-experimental")]
        if let Some(session) = self.scheduler.take() {
            session.invalidate();
        }
        // Revoke is a synchronous privacy barrier: the worker may race a
        // successful DB reply with stop=true. Discard any late result AFTER
        // joining so logout/account switch cannot expose it to a new session.
        #[cfg(feature = "agent-task-preview")]
        {
            self.preview_result
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *state = if completed {
            ProofState::Revoked
        } else {
            ProofState::Failed
        };
        completed
    }
}

impl Drop for NativeAgentCloudProof {
    fn drop(&mut self) {
        self.revoke();
    }
}

fn set_state(state: &Arc<Mutex<ProofState>>, next: ProofState) {
    *state.lock().unwrap_or_else(|e| e.into_inner()) = next;
}
async fn until_stopped(stop: &AtomicBool) {
    while !stop.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ocp_ipc::host_bootstrap::BootstrapAudience;

    #[cfg(feature = "agent-task-preview")]
    #[test]
    fn qa19_mock_ledger_attestation_is_minimal_and_fail_closed() {
        let task = uuid::Uuid::new_v4();
        let proposal = uuid::Uuid::new_v4();
        let mut status = serde_json::json!({
            "status":"succeeded",
            "externalDelivery":false,
            "simulationOnly":true,
            "canApproveFromAgentPipe":false,
            "canResumeExecutionAfterRestart":false,
            "sqlcipherAuditSequenceVerified":true,
            "sqlcipherAuditEventCount":4,
            "sqlcipherClaimCount":1,
            "sqlcipherEffectCount":1
        });
        let proof = qa_mock_audit_evidence(task, proposal, &status).unwrap();
        assert_eq!(
            proof["schema"],
            "ocp.sprint2.qa19.mock-ledger-attestation/1"
        );
        assert_eq!(proof["proposalId"], proposal.to_string());
        assert_eq!(proof["sqlcipherClaimCount"], 1);
        assert_eq!(proof["sqlcipherEffectCount"], 1);
        assert_eq!(proof["canResumeExecutionAfterRestart"], false);
        assert_eq!(
            proof["bindingSha256"].as_str().unwrap().len(),
            64,
            "immutable non-secret correlation"
        );
        for leaked in [
            "bearer", "receipt", "sid", "taskId", "password", "to", "body", "owner",
        ] {
            assert!(proof.get(leaked).is_none(), "attestation leaked {leaked}");
        }
        for (field, attack) in [
            ("sqlcipherClaimCount", serde_json::json!(2)),
            ("sqlcipherEffectCount", serde_json::json!(2)),
            ("sqlcipherAuditEventCount", serde_json::json!(3)),
            ("canResumeExecutionAfterRestart", serde_json::json!(true)),
            ("externalDelivery", serde_json::json!(true)),
            ("sqlcipherAuditSequenceVerified", serde_json::json!(false)),
            ("status", serde_json::json!("approved")),
        ] {
            let original = status[field].clone();
            status[field] = attack;
            assert!(
                qa_mock_audit_evidence(task, proposal, &status).is_none(),
                "overclaim accepted {field}"
            );
            status[field] = original;
        }
        assert!(qa_mock_audit_evidence(uuid::Uuid::nil(), proposal, &status).is_none());
    }

    #[cfg(feature = "agent-task-preview")]
    #[test]
    fn early_mock_failure_is_redacted_and_published_before_failed_state() {
        let result = Arc::new(Mutex::new(None));
        let state = Arc::new(Mutex::new(ProofState::Pending));
        record_mock_email_failure(&result, &state, "task-create-denied");
        let raw = result.lock().unwrap().as_ref().unwrap().to_string();
        let payload: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(payload["schema"], "ocp.sprint2.native-mock-email-qa/1");
        assert_eq!(payload["status"], "task-create-denied");
        assert_eq!(payload["simulationOnly"], true);
        assert_eq!(payload["externalDelivery"], false);
        assert_eq!(payload["kernelTaskViaSec040"], false);
        assert!(matches!(*state.lock().unwrap(), ProofState::Failed));
        assert!(!raw.contains("bearer"));
        assert!(!raw.contains("password"));
        assert!(!raw.contains("principal"));
    }

    #[cfg(feature = "agent-task-preview")]
    #[test]
    fn logout_revoke_discards_late_mock_reply_after_worker_join() {
        // Simulate a Task finishing at exactly the moment logout revokes its
        // session. Even a locally reported success must not appear under the
        // next Cloud account after the native worker has been joined.
        let mut agent = NativeAgentCloudProof::new();
        let stop = Arc::clone(&agent.stop);
        let result = Arc::clone(&agent.preview_result);
        let worker = std::thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            *result.lock().unwrap() = Some(Zeroizing::new(
                r#"{"status":"succeeded-offline","externalDelivery":false}"#.into(),
            ));
        });
        agent.worker = Some(worker);
        assert!(agent.revoke());
        assert!(agent.take_preview_result().is_none());
        assert_eq!(agent.state() as u8, ProofState::Revoked as u8);
        assert!(agent.revoke());
        assert!(agent.take_preview_result().is_none());
    }

    #[test]
    fn disabled_by_default_and_revoke_idempotent_without_agent_pipe() {
        let mut agent = NativeAgentCloudProof::new();
        assert_eq!(agent.state() as u8, ProofState::Idle as u8);
        assert!(agent.revoke());
        assert!(agent.revoke());
        assert_eq!(agent.state() as u8, ProofState::Revoked as u8);
    }

    #[test]
    fn unsigned_host_bootstrap_cannot_activate_a_cloud_proof() {
        let bootstrap = HostBootstrapPayload::new(
            BootstrapAudience::RuntimeNativeExtension,
            "ocp-agent-test-no-host",
            "fake-test-only-sec040-token-not-real-12345",
        )
        .unwrap();
        let mut agent = NativeAgentCloudProof::new();
        assert!(agent
            .activate(
                &bootstrap,
                Zeroizing::new("fake-bearer-not-real-12345".into()),
                1
            )
            .is_err());
        assert!(agent
            .activate(&bootstrap, Zeroizing::new("too-short".into()), 1)
            .is_err());
        assert!(agent
            .activate(
                &bootstrap,
                Zeroizing::new("token contains spaces not allowed".into()),
                1
            )
            .is_err());
        assert!(agent
            .activate(
                &bootstrap,
                Zeroizing::new("fake-bearer-not-real-12345".into()),
                0
            )
            .is_err());
        assert!(agent.worker.is_none());
    }
}

#[cfg(feature = "agent-task-preview")]
fn record_mock_email_failure(
    result: &Arc<Mutex<Option<Zeroizing<String>>>>,
    state: &Arc<Mutex<ProofState>>,
    status: &'static str,
) {
    // Only fixed, reviewed QA status labels may cross into the UI. Never
    // serialize arbitrary Cloud / IPC errors, user identity or Task payload.
    debug_assert!(matches!(
        status,
        "reactor-unavailable"
            | "private-session-denied"
            | "cloud-verification-denied"
            | "task-create-denied"
            | "native-proposal-denied"
            | "audit-query-denied"
            | "native-approval-timeout"
            | "sqlcipher-sequence-denied"
            | "session-revoke-denied"
    ));
    let redacted = serde_json::json!({
        "schema": "ocp.sprint2.native-mock-email-qa/1",
        "status": status,
        "simulationOnly": true,
        "externalDelivery": false,
        "kernelTaskViaSec040": false,
    })
    .to_string();
    *result.lock().unwrap_or_else(|e| e.into_inner()) = Some(Zeroizing::new(redacted));
    set_state(state, ProofState::Failed);
}

#[cfg(feature = "agent-task-preview")]
fn qa_mock_audit_evidence(
    task_id: uuid::Uuid,
    proposal_id: uuid::Uuid,
    status: &serde_json::Value,
) -> Option<serde_json::Value> {
    use sha2::{Digest, Sha256};
    // A nonce-like proposal UUID is not an authorization receipt. The Kernel
    // separately validates the Cloud principal and active owner-bound Task
    // before serving this result. No bearer, Windows SID or proposal body is
    // projected. Fail closed on any unexpected audit sequence/count.
    if task_id.is_nil()
        || proposal_id.is_nil()
        || status.get("status")?.as_str()? != "succeeded"
        || status.get("externalDelivery")?.as_bool()?
        || !status.get("simulationOnly")?.as_bool()?
        || status.get("canApproveFromAgentPipe")?.as_bool()?
        || status.get("canResumeExecutionAfterRestart")?.as_bool()?
        || !status.get("sqlcipherAuditSequenceVerified")?.as_bool()?
        || status.get("sqlcipherAuditEventCount")?.as_u64()? != 4
        || status.get("sqlcipherClaimCount")?.as_u64()? != 1
        || status.get("sqlcipherEffectCount")?.as_u64()? != 1
    {
        return None;
    }
    let digest = Sha256::digest(format!(
        "ocp.sprint2.qa19.binding/1|{task_id}|{proposal_id}"
    ));
    Some(serde_json::json!({
        "schema": "ocp.sprint2.qa19.mock-ledger-attestation/1",
        "proposalId": proposal_id.to_string(),
        "bindingSha256": format!("{digest:x}"),
        "sqlcipherAuditSequenceVerified": true,
        "sqlcipherAuditEventCount": 4,
        "sqlcipherClaimCount": 1,
        "sqlcipherEffectCount": 1,
        "canResumeExecutionAfterRestart": false,
        "externalDelivery": false
    }))
}

/// QA-only: the native Rust worker emits fixed mock-email Task requests on
/// the real Cloud-verified SEC-040 session, then waits for an independently
/// approved, OS-pinned native review. No SMTP/Graph/Gmail transport is linked.
#[cfg(feature = "agent-task-preview")]
fn run_one_mock_email(
    pipe: &str,
    kernel: &TrustedKernelProcess,
    sec040: &str,
    token: &str,
    request_key: &str,
    stop: &AtomicBool,
    state: &Arc<Mutex<ProofState>>,
    result: &Arc<Mutex<Option<Zeroizing<String>>>>,
) {
    use ocp_ipc::agent_task_wire::AgentTaskRequest;
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        record_mock_email_failure(result, state, "reactor-unavailable");
        return;
    };
    rt.block_on(async {
        if stop.load(Ordering::Acquire) {
            set_state(state, ProofState::Revoked);
            return;
        }
        let pending = tokio::select! {
            response = begin_pending_agent_session(
                pipe, kernel, sec040, token.as_bytes(), Duration::from_secs(5)
            ) => response,
            () = until_stopped(stop) => {
                set_state(state, ProofState::Revoked); return;
            },
        };
        let Ok(pending) = pending else {
            record_mock_email_failure(result, state, "private-session-denied");
            return;
        };
        let verified = tokio::select! {
            response = pending.await_cloud_verified(Duration::from_secs(5)) => response,
            () = until_stopped(stop) => {
                set_state(state, ProofState::Revoked); return;
            },
        };
        let Ok(mut verified) = verified else {
            record_mock_email_failure(result, state, "cloud-verification-denied");
            return;
        };
        set_state(state, ProofState::Verified);
        let create = AgentTaskRequest::Create {
            goal: "QA mock native approval; no external email".into(),
            idempotency_key: format!("native-mock-task-{request_key}"),
        };
        let created = tokio::select! {
            reply = verified.preview_task(&create, Duration::from_secs(4)) => reply,
            () = until_stopped(stop) => {
                let _ = verified.revoke_and_wait(Duration::from_secs(4)).await;
                set_state(state, ProofState::Revoked); return;
            },
        };
        let task_id = match created {
            Ok(reply) if reply.ok => reply
                .payload
                .as_ref()
                .and_then(|p| p.get("taskId"))
                .and_then(serde_json::Value::as_str)
                .and_then(|s| uuid::Uuid::parse_str(s).ok()),
            _ => None,
        };
        let Some(task_id) = task_id else {
            let _ = verified.revoke_and_wait(Duration::from_secs(4)).await;
            record_mock_email_failure(result, state, "task-create-denied");
            return;
        };
        // Fixed in trusted Native code; the UI can NEVER supply a recipient,
        // a real mailbox scope or the effect execution flag.
        let proposal = AgentTaskRequest::ProposeAction {
            task_id,
            capability: "email.send".into(),
            action: "email.send".into(),
            resource: "mailbox:mock-only".into(),
            parameters: serde_json::json!({
                "to": "qa@example.invalid",
                "subject": "OCP Sprint 2 launcher SEC-040 QA",
                "body": "Synthetic, offline-only Action Review. No message sent.",
                "simulationOnly": true,
            }),
            reason: "Explicitly initiated end-to-end native mock QA".into(),
            idempotency_key: format!("native-mock-proposal-{request_key}"),
            expires_at: (chrono::Utc::now() + chrono::Duration::seconds(90)).to_rfc3339(),
        };
        let proposed = tokio::select! {
            reply = verified.preview_task(&proposal, Duration::from_secs(4)) => reply,
            () = until_stopped(stop) => {
                let _ = verified.revoke_and_wait(Duration::from_secs(4)).await;
                set_state(state, ProofState::Revoked); return;
            },
        };
        let proposal_id = match proposed {
            Ok(reply) if reply.ok => reply
                .payload
                .as_ref()
                .and_then(|p| p.get("proposalId"))
                .and_then(serde_json::Value::as_str)
                .and_then(|s| uuid::Uuid::parse_str(s).ok()),
            _ => None,
        };
        let Some(proposal_id) = proposal_id else {
            let _ = verified.revoke_and_wait(Duration::from_secs(4)).await;
            record_mock_email_failure(result, state, "native-proposal-denied");
            return;
        };
        let mut final_status = "timeout";
        let mut qa_audit = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(29);
        while tokio::time::Instant::now() < deadline {
            if stop.load(Ordering::Acquire) {
                let _ = verified.revoke_and_wait(Duration::from_secs(4)).await;
                set_state(state, ProofState::Revoked);
                return;
            }
            let status_request = AgentTaskRequest::GetActionReview { proposal_id };
            let reply = tokio::select! {
                value = verified.preview_task(
                    &status_request,
                    Duration::from_secs(3),
                ) => value,
                () = until_stopped(stop) => {
                    let _ = verified.revoke_and_wait(Duration::from_secs(4)).await;
                    set_state(state, ProofState::Revoked); return;
                },
            };
            match reply {
                Ok(value) if value.ok => {
                    let payload = value.payload.unwrap_or_default();
                    if payload.get("externalDelivery") != Some(&serde_json::json!(false))
                        || payload.get("simulationOnly") != Some(&serde_json::json!(true))
                        || payload.get("canApproveFromAgentPipe") != Some(&serde_json::json!(false))
                        || payload.get("sqlcipherAuditSequenceVerified")
                            != Some(&serde_json::json!(true))
                    {
                        final_status = "security-denied";
                        break;
                    }
                    match payload.get("status").and_then(serde_json::Value::as_str) {
                        Some("succeeded") => {
                            if let Some(proof) =
                                qa_mock_audit_evidence(task_id, proposal_id, &payload)
                            {
                                qa_audit = Some(proof);
                                final_status = "succeeded-offline";
                            } else {
                                final_status = "security-denied";
                            }
                            break;
                        }
                        Some("denied") => {
                            final_status = "denied";
                            break;
                        }
                        _ => {}
                    }
                }
                _ => {
                    final_status = "query-denied";
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        let closed = verified
            .revoke_and_wait(Duration::from_secs(4))
            .await
            .is_ok();
        if stop.load(Ordering::Acquire) {
            set_state(state, ProofState::Revoked);
            return;
        }
        if !closed {
            record_mock_email_failure(result, state, "session-revoke-denied");
            return;
        }
        // Only minimal non-sensitive status may leave the Native process.
        let redacted = serde_json::json!({
            "schema": "ocp.sprint2.native-mock-email-qa/1",
            "status": final_status,
            "simulationOnly": true,
            "externalDelivery": false,
            "kernelTaskViaSec040": true,
            "qaAudit": if final_status == "succeeded-offline" { qa_audit } else { None },
        })
        .to_string();
        *result.lock().unwrap_or_else(|e| e.into_inner()) = Some(Zeroizing::new(redacted));
        set_state(state, ProofState::Revoked);
    });
}

#[cfg(feature = "agent-task-preview")]
fn run_one_preview_task(
    pipe: &str,
    kernel: &TrustedKernelProcess,
    sec040: &str,
    token: &str,
    request: ocp_ipc::agent_task_wire::AgentTaskRequest,
    stop: &AtomicBool,
    state: &Arc<Mutex<ProofState>>,
    result: &Arc<Mutex<Option<Zeroizing<String>>>>,
) {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        set_state(state, ProofState::Failed);
        return;
    };
    rt.block_on(async {
        if stop.load(Ordering::Acquire) {
            set_state(state, ProofState::Revoked);
            return;
        }
        let pending = tokio::select! {
            outcome=begin_pending_agent_session(
                pipe,kernel,sec040,token.as_bytes(),Duration::from_secs(5)
            )=>outcome,
            ()=until_stopped(stop)=>{set_state(state,ProofState::Revoked);return;}
        };
        let Ok(pending) = pending else {
            set_state(state, ProofState::Failed);
            return;
        };
        let verified = tokio::select! {
            outcome=pending.await_cloud_verified(Duration::from_secs(5))=>outcome,
            ()=until_stopped(stop)=>{set_state(state,ProofState::Revoked);return;}
        };
        let Ok(mut verified) = verified else {
            set_state(state, ProofState::Failed);
            return;
        };
        if stop.load(Ordering::Acquire) {
            let _ = verified.revoke_and_wait(Duration::from_secs(4)).await;
            set_state(state, ProofState::Revoked);
            return;
        }
        set_state(state, ProofState::Verified);
        // A trusted Runtime caller constructed the typed request.
        let response = tokio::select! {
            outcome=verified.preview_task(&request,Duration::from_secs(30))=>outcome,
            ()=until_stopped(stop)=>{set_state(state,ProofState::Revoked);return;}
        };
        let closed = verified
            .revoke_and_wait(Duration::from_secs(4))
            .await
            .is_ok();
        if stop.load(Ordering::Acquire) {
            set_state(state, ProofState::Revoked);
            return;
        }
        match response {
            Ok(reply) if closed && reply.ok => {
                if let Ok(json) = serde_json::to_string(&reply) {
                    *result.lock().unwrap_or_else(|e| e.into_inner()) = Some(Zeroizing::new(json));
                    set_state(state, ProofState::Revoked);
                } else {
                    set_state(state, ProofState::Failed);
                }
            }
            _ => set_state(state, ProofState::Failed),
        }
    });
}

fn run_once(
    pipe: &str,
    kernel: &TrustedKernelProcess,
    sec040: &str,
    token: &str,
    stop: &AtomicBool,
    state: &Arc<Mutex<ProofState>>,
) {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        set_state(state, ProofState::Failed);
        return;
    };
    rt.block_on(async {
        if stop.load(Ordering::Acquire) {
            set_state(state, ProofState::Revoked);
            return;
        }
        let pending = tokio::select! {
            result = begin_pending_agent_session(pipe, kernel, sec040, token.as_bytes(), Duration::from_secs(5)) => result,
            () = until_stopped(stop) => { set_state(state, ProofState::Revoked); return; }
        };
        let Ok(pending) = pending else {
            set_state(state, ProofState::Failed);
            return;
        };
        // A disconnected Kernel or rejected Cloud proof never becomes active.
        let verified = tokio::select! {
            result = pending.await_cloud_verified(Duration::from_secs(5)) => result,
            () = until_stopped(stop) => { set_state(state, ProofState::Revoked); return; }
        };
        let Ok(verified) = verified else {
            set_state(state, ProofState::Failed);
            return;
        };
        if stop.load(Ordering::Acquire) {
            let _ = verified.revoke_and_wait(Duration::from_secs(5)).await;
            set_state(state, ProofState::Revoked);
            return;
        }
        set_state(state, ProofState::Verified);
        // The Kernel's Cloud-only proof expires at five seconds; no Task API.
        // We automatically revoke rather than leaving a phantom active UI.
        tokio::select! {
            () = until_stopped(stop) => {},
            () = tokio::time::sleep(Duration::from_secs(4)) => {},
        }
        let closed = verified.revoke_and_wait(Duration::from_secs(5)).await.is_ok();
        set_state(state, if closed { ProofState::Revoked } else { ProofState::Failed });
    });
}
