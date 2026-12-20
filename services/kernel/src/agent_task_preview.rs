//! Opt-in Kernel side of a *preview-only* private Task RPC.
//!
//! Not a production IPC route: default Kernel and installed local.65 do not
//! compile it. The only authority passed in is minted AFTER strict SEC-040,
//! OS PID/SID/start-time check and Kernel HTTPS /v1/me. No Task claims from
//! requests are interpreted as session identity.
#![forbid(unsafe_code)]

#[cfg(feature = "agent-scheduler-experimental")]
#[path = "agent_scheduler_rpc.rs"]
mod scheduler_rpc;
#[cfg(all(test, feature = "agent-scheduler-experimental"))]
#[path = "agent_scheduler_rpc_tests.rs"]
mod scheduler_rpc_tests;

use crate::agent_action_review_bridge::KernelEmailApprovalBridge;
use crate::{agent_task_dispatch::KernelLeasedTaskDispatcher, agent_task_lease::VerifiedTaskLease};
use chrono::{DateTime, Utc};
use ocp_agent_action_review::os_keystore::open_existing_read_only_for_verified_windows_principal;
use ocp_agent_action_review::{
    ActionProposal, ActionReviewEngine, ActionSource, ProposalInput, TrustedActor,
};
use ocp_agent_model_provider::RouterModelProvider;
#[cfg(feature = "agent-delegation-experimental")]
use ocp_agent_model_provider::{AgentModelRequest, ModelCapability, OcpModelProvider};
use ocp_agent_runtime::{AgentCommand, AgentError};
use ocp_event_bus::InProcessBus;
use ocp_llm_router::{
    providers::ollama::OllamaAdapter,
    types::{Capability, CostClass},
    InMemoryConsentStore, InMemoryCredentialStore, Router,
};
#[cfg(feature = "agent-delegation-experimental")]
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::Duration;
#[cfg(all(test, feature = "agent-delegation-experimental"))]
static S7_QA_SUMMARY_STAGE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
#[cfg(all(test, feature = "agent-delegation-experimental"))]
fn s7_qa_stage(value: u8) {
    S7_QA_SUMMARY_STAGE.store(value, std::sync::atomic::Ordering::SeqCst);
}

use ocp_agent_task_store::OsTaskKeyStore;
use ocp_ipc::agent_task_wire::{AgentTaskCommand, AgentTaskReply, AgentTaskRequest};
use ocp_skill_registry::SkillRegistry;
use serde_json::{json, to_value, Value};
use std::{path::PathBuf, sync::Arc};
use uuid::Uuid;

#[derive(Clone)]
pub(crate) struct PreviewIdentity {
    pub(crate) lease: Arc<VerifiedTaskLease>,
    pub(crate) owner: String,
    pub(crate) sid: String,
    pub(crate) epoch: Uuid,
}
impl PreviewIdentity {
    pub(crate) fn verify(&self) -> Result<(), AgentError> {
        let guard = self
            .lease
            .enter(&self.owner, &self.sid, self.epoch)
            .map_err(|_| AgentError::NotFound)?;
        if !guard.is_active() {
            return Err(AgentError::NotFound);
        }
        Ok(())
    }
}

pub(crate) struct PreviewTaskExecutor {
    identity: PreviewIdentity,
    dispatcher: Option<KernelLeasedTaskDispatcher>,
    /// Inert per-verified-session proposals. No approval action is exposed
    /// through Agent IPC; restart drops pending review (fail closed).
    action_reviews: ActionReviewEngine,
    /// Only mock-only Email Assistant proposals can enter OS consent.
    /// A single in-flight proposal per Cloud session prevents dialog floods.
    mock_email_proposals: HashMap<Uuid, ActionProposal>,
    #[cfg(feature = "agent-delegation-experimental")]
    delegations: HashMap<Uuid, ocp_kernel::agent_delegation_host::DelegationHost>,
    #[cfg(feature = "agent-scheduler-experimental")]
    scheduler: Option<crate::agent_task_dispatch::scheduler_host::KernelSchedulerHost>,
    #[cfg(feature = "agent-scheduler-experimental")]
    scheduler_mode: bool,
    #[cfg(feature = "agent-scheduler-experimental")]
    preview_used: bool,
}

impl PreviewTaskExecutor {
    pub(crate) fn from_verified(identity: PreviewIdentity) -> Result<Self, AgentError> {
        identity.verify()?;
        Ok(Self {
            identity,
            dispatcher: None,
            action_reviews: ActionReviewEngine::default(),
            mock_email_proposals: HashMap::new(),
            #[cfg(feature = "agent-delegation-experimental")]
            delegations: HashMap::new(),
            #[cfg(feature = "agent-scheduler-experimental")]
            scheduler: None,
            #[cfg(feature = "agent-scheduler-experimental")]
            scheduler_mode: false,
            #[cfg(feature = "agent-scheduler-experimental")]
            preview_used: false,
        })
    }

    fn storage_root() -> Result<PathBuf, AgentError> {
        // Bound to the actual Kernel Windows account; no caller-supplied
        // path, environment in a Task message, or document path is allowed.
        let base = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(AgentError::NotFound)?);
        if !base.is_absolute() {
            return Err(AgentError::NotFound);
        }
        Ok(base
            .join("Open Companion Platform")
            .join("agent-tasks-preview"))
    }

    #[cfg(feature = "agent-delegation-experimental")]
    fn ensure_delegation(&mut self, parent: Uuid) -> Result<(), AgentError> {
        self.identity.verify()?;
        if !self.delegations.contains_key(&parent) {
            let checkpoint = self.ensure_open()?.load_delegation(parent)?;
            let graph = checkpoint.map_or_else(
                || Ok(ocp_kernel::agent_delegation_host::DelegationHost::new()),
                |bytes| {
                    ocp_kernel::agent_delegation_host::DelegationHost::recover_bytes(&bytes)
                        .map_err(|_| AgentError::CheckpointCorrupt)
                },
            )?;
            self.delegations.insert(parent, graph);
        }
        Ok(())
    }

    #[cfg(feature = "agent-delegation-experimental")]
    fn persist_delegation(&mut self, parent: Uuid) -> Result<(), AgentError> {
        self.identity.verify()?;
        let bytes = self
            .delegations
            .get(&parent)
            .ok_or(AgentError::NotFound)?
            .snapshot_bytes()
            .map_err(|_| AgentError::CheckpointCorrupt)?;
        self.ensure_open()?.save_delegation(parent, &bytes)
    }

    fn ensure_open(&mut self) -> Result<&mut KernelLeasedTaskDispatcher, AgentError> {
        self.identity.verify()?;
        if self.dispatcher.is_none() {
            let dir = Self::storage_root()?;
            std::fs::create_dir_all(&dir)
                .map_err(|_| AgentError::Backend("Agent Task storage unavailable".into()))?;
            // Canonical account UUID from independent Cloud response.
            let id = Uuid::parse_str(&self.identity.owner).map_err(|_| AgentError::NotFound)?;
            let db = dir.join(format!("{id}.db"));
            let mut keyring = OsTaskKeyStore;
            let dispatcher = KernelLeasedTaskDispatcher::open_verified(
                Arc::clone(&self.identity.lease),
                &self.identity.owner,
                &self.identity.sid,
                self.identity.epoch,
                &db,
                &mut keyring,
            )?;
            self.dispatcher = Some(dispatcher);
        }
        self.dispatcher.as_mut().ok_or(AgentError::NotFound)
    }

    /// Local-only model config selected by trusted Kernel launch, NEVER
    /// by Task JSON. No Agent Cloud adapter/tools/MCP execution in Preview.
    fn local_model() -> Result<RouterModelProvider, AgentError> {
        let name = std::env::var("OCP_AGENT_OLLAMA_MODEL").map_err(|_| AgentError::NotFound)?;
        if name.is_empty()
            || name.len() > 80
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
        {
            return Err(AgentError::NotFound);
        }
        let mut router = Router::new(
            InProcessBus::new(),
            Box::new(InMemoryConsentStore::new()),
            Box::new(InMemoryCredentialStore::new()),
        );
        router.register_provider(Box::new(OllamaAdapter::new(
            "ocp-agent-local",
            "http://127.0.0.1:11434",
            name,
            Duration::from_secs(22),
        )));
        router.register_chain(Capability::Chat, CostClass::Metered, &["ocp-agent-local"]);
        Ok(RouterModelProvider::local_only(router))
    }

    fn installed_notes_root() -> Result<PathBuf, AgentError> {
        let base = std::env::var_os("LOCALAPPDATA").ok_or(AgentError::NotFound)?;
        // This preview root is outside the source tree. No automatically
        // enabled demo fixture from the developer's checkout.
        Ok(PathBuf::from(base)
            .join("Open Companion Platform")
            .join("agent-skills-preview")
            .join("meeting-notes"))
    }

    /// The developer-only Meeting Notes reference must match the exact
    /// three reviewed bytes embedded in this opt-in Kernel build. In
    /// particular, a user-writable directory plus `set_enabled(true)`
    /// is NOT sufficient proof of a trusted Store installation.
    fn validate_reference_skill(root: &std::path::Path) -> Result<(), AgentError> {
        const SOURCE: &[(&str, &[u8])] = &[
            (
                "SKILL.md",
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../packages/meeting-notes/assets/meeting-notes/SKILL.md"
                )),
            ),
            (
                "ocp.skill.json",
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../packages/meeting-notes/assets/meeting-notes/ocp.skill.json"
                )),
            ),
            (
                "ocp.discovery.json",
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../packages/meeting-notes/assets/meeting-notes/ocp.discovery.json"
                )),
            ),
        ];
        for &(name, expected) in SOURCE {
            let path = root.join(name);
            // Fail closed: readable files MUST be precisely the reviewed
            // reference version, not just a matching declared Skill ID.
            let bytes = std::fs::read(&path).map_err(|_| AgentError::NotFound)?;
            if bytes.as_slice() != expected {
                return Err(AgentError::NotFound);
            }
        }
        Ok(())
    }

    /// **Opt-in only** from an already Cloud+SID verified Task session. A
    /// harmless, explicit mock proposal is the ONLY action dispatched to
    /// Native Desktop consent; no generic, provider or real send is routed.
    /// A Task wire reply is merely a proposal snapshot, never an approval.
    fn propose_live_mock_email(
        &mut self,
        task_id: Uuid,
        capability: &str,
        resource: &str,
        parameters: &Value,
        idempotency_key: &str,
    ) -> Result<Value, AgentError> {
        if std::env::var("OCP_AGENT_NATIVE_APPROVAL_EXPERIMENTAL")
            .ok()
            .as_deref()
            != Some("1")
            || crate::agent_desktop_pin::trusted_desktop().is_none()
            || capability != "email.send"
            || resource != "mailbox:mock-only"
            || !self.mock_email_proposals.is_empty()
        {
            return Err(AgentError::NotFound);
        }
        let params = parameters.as_object().ok_or(AgentError::NotFound)?;
        if params.len() != 4
            || params.get("simulationOnly") != Some(&json!(true))
            || !params
                .keys()
                .all(|key| matches!(key.as_str(), "to" | "subject" | "body" | "simulationOnly"))
        {
            return Err(AgentError::NotFound);
        }
        let get = |name: &str| -> Result<&str, AgentError> {
            params
                .get(name)
                .and_then(Value::as_str)
                .ok_or(AgentError::NotFound)
        };
        let identity = self.identity.clone();
        // Opening Bridge requires a real Task lookup against the verified
        // Cloud principal's encrypted Task dispatcher, not the request UUID.
        let mut bridge = KernelEmailApprovalBridge::open_after_verified_task(
            identity,
            task_id,
            self.ensure_open()?,
        )?;
        let draft = bridge
            .draft(get("to")?, get("subject")?, get("body")?)
            .map_err(|_| AgentError::NotFound)?;
        let proposal = bridge
            .propose_mock_send(&draft, idempotency_key, Utc::now())
            .map_err(|_| AgentError::NotFound)?;
        let id = proposal.proposal_id;
        // The proposal is committed to SQLCipher BEFORE scheduling the
        // dialog worker. If spawning fails, no receipt/action can be minted.
        std::thread::Builder::new()
            .name("ocp-email-mock-review".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                let reviewed =
                    rt.block_on(bridge.review_via_launcher_pinned_desktop(id, Utc::now()));

                // Only a minted OS-pinned AllowOnce receipt may reach the
                // simulator. Logout/revoke between review and claim denies it.
                if let Ok(Some(receipt)) = reviewed {
                    let _ = bridge.simulate_send(id, &receipt, Utc::now());
                }
                // Failures intentionally leave an inert pending/approved audit
                // record; there is NEVER an automatic resend after restart.
            })
            .map_err(|_| AgentError::NotFound)?;
        self.mock_email_proposals.insert(id, proposal.clone());
        to_value(proposal).map_err(|_| AgentError::NotFound)
    }

    /// Recover *read-only* encrypted mock status after a Kernel/preview
    /// restart. Unknown IDs never create an OS credential or an empty DB.
    /// A recovered receipt is NEVER executable here: one-shot execution
    /// authority was deliberately lost with the previous session.
    fn persisted_mock_status(&mut self, proposal_id: Uuid) -> Result<Option<Value>, AgentError> {
        let owner = Uuid::parse_str(&self.identity.owner).map_err(|_| AgentError::NotFound)?;
        let base = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(AgentError::NotFound)?);
        if !base.is_absolute() {
            return Err(AgentError::NotFound);
        }
        let db = base
            .join("Open Companion Platform")
            .join("action-review-v1")
            .join(format!("{owner}.db"));
        if !db.is_file() {
            return Ok(None);
        }
        let ledger = open_existing_read_only_for_verified_windows_principal(
            &self.identity.owner,
            &self.identity.sid,
        )
        .map_err(|_| AgentError::NotFound)?;
        let proposal = match ledger.owner_scoped_proposal_snapshot(proposal_id) {
            Ok(p) => p,
            Err(ocp_agent_action_review::ReviewError::NotFound) => return Ok(None),
            Err(_) => return Err(AgentError::NotFound),
        };
        if proposal["action"] != "email.send"
            || proposal["capability"] != "email.send"
            || proposal["resource"] != "mailbox:mock-only"
            || proposal["parameters"]["simulationOnly"] != true
        {
            return Err(AgentError::NotFound);
        }
        let task_id = Uuid::parse_str(
            proposal["actor"]["taskId"]
                .as_str()
                .ok_or(AgentError::NotFound)?,
        )
        .map_err(|_| AgentError::NotFound)?;
        self.ensure_open()?.state(task_id)?;
        let status = ledger
            .status(proposal_id)
            .map_err(|_| AgentError::NotFound)?;
        // Security-relevant, owner-scoped SQLCipher audit verification. Never
        // expose raw event data, principal, receipts or sealed payloads on
        // the Agent Task read-only pipe; only this fixed boolean is returned.
        let events = ledger
            .audit(proposal_id)
            .map_err(|_| AgentError::NotFound)?;
        let kinds: Vec<&str> = events.iter().map(|event| event.event.as_str()).collect();
        let audit_sequence_verified = match status {
            ocp_agent_action_review::ReviewStatus::Pending => kinds == ["proposed"],
            ocp_agent_action_review::ReviewStatus::Denied => {
                kinds == ["proposed", "deny"] || kinds == ["proposed", "cancel-task"]
            }
            ocp_agent_action_review::ReviewStatus::Approved => kinds == ["proposed", "approved"],
            ocp_agent_action_review::ReviewStatus::Claimed => {
                kinds == ["proposed", "approved", "claimed"]
            }
            ocp_agent_action_review::ReviewStatus::Succeeded => {
                kinds == ["proposed", "approved", "claimed", "succeeded"]
            }
            ocp_agent_action_review::ReviewStatus::OutcomeUnknown => {
                kinds == ["proposed", "approved", "claimed", "outcome-unknown"]
            }
        };
        let expires = DateTime::parse_from_rfc3339(
            proposal["expiresAt"].as_str().ok_or(AgentError::NotFound)?,
        )
        .map_err(|_| AgentError::NotFound)?
        .with_timezone(&Utc);
        Ok(Some(json!({
            "proposal":proposal,"status":status,
            "expired":Utc::now() >= expires,
            "canApproveFromAgentPipe":false,
            "simulationOnly":true,"externalDelivery":false,
            "sqlcipherAuditSequenceVerified":audit_sequence_verified,
            // Public QA-safe counters, not receipts, keys, event payloads or
            // direct file access. A reviewer may compare these across a
            // separately authenticated same-Task recovery session.
            "sqlcipherClaimCount":events.iter().filter(|e| e.event == "claimed").count(),
            "sqlcipherEffectCount":events.iter().filter(|e| e.event == "succeeded" || e.event == "outcome-unknown").count(),
            "sqlcipherAuditEventCount":events.len(),
            "canResumeExecutionAfterRestart":false,
        })))
    }

    pub(crate) fn process(&mut self, req: AgentTaskRequest) -> AgentTaskReply {
        #[cfg(all(test, feature = "agent-delegation-experimental"))]
        let summary_probe = matches!(&req, AgentTaskRequest::DelegateSummarize { .. });
        #[cfg(all(test, feature = "agent-delegation-experimental"))]
        if summary_probe {
            eprintln!("S7_SUMMARY_SAFE_STAGE=DISPATCH_RECEIVED");
            #[cfg(test)]
            s7_qa_stage(1);
        }
        let result = self.process_checked(req);
        #[cfg(all(test, feature = "agent-delegation-experimental"))]
        if summary_probe && result.is_err() {
            eprintln!("S7_SUMMARY_SAFE_STAGE=HANDLER_DENIED");
        }
        match result {
            Ok(value) => AgentTaskReply::ok(value),
            Err(_) => AgentTaskReply::denied(), // never leak DB paths or Cloud principal
        }
    }

    fn process_checked(&mut self, req: AgentTaskRequest) -> Result<Value, AgentError> {
        self.identity.verify()?;
        #[cfg(feature = "agent-scheduler-experimental")]
        if !matches!(&req, AgentTaskRequest::Scheduler(_)) {
            if self.scheduler_mode {
                return Err(AgentError::InvalidTransition);
            }
            self.preview_used = true;
        }
        match req {
            #[cfg(feature = "agent-delegation-experimental")]
            AgentTaskRequest::DelegateInspect {
                task_id,
                child_id,
                idempotency_key,
            } => {
                let (owned, history_count) = {
                    let op = self.ensure_open()?;
                    (op.state(task_id)?, op.history(task_id)?.len())
                };
                if owned.status.terminal() {
                    return Err(AgentError::InvalidTransition);
                }
                let snapshot = to_value(&owned).map_err(|_| AgentError::NotFound)?;
                self.ensure_delegation(task_id)?;
                let graph = self
                    .delegations
                    .get_mut(&task_id)
                    .ok_or(AgentError::NotFound)?;
                let parent = task_id.to_string();
                let child = child_id.to_string();
                let grants = std::collections::BTreeSet::from([
                    "task.inspect".to_owned(),
                    "model.summarize".to_owned(),
                ]);
                if let Some(root) = graph.graph().task(&parent) {
                    if root.parent_id.is_some()
                        || root.agent_id != "primary"
                        || root.grants != grants
                        || root.state.is_terminal()
                    {
                        return Err(AgentError::NotFound);
                    }
                } else {
                    graph
                        .register_host_authorized_root(
                            &parent,
                            "primary",
                            grants.clone(),
                            &idempotency_key,
                        )
                        .map_err(|_| AgentError::NotFound)?;
                }
                graph
                    .delegate_scoped(
                        &parent,
                        &child,
                        "task-inspector",
                        std::collections::BTreeSet::from(["task.inspect".to_owned()]),
                        &idempotency_key,
                    )
                    .map_err(|_| AgentError::NotFound)?;
                let event = format!("inspect-{child}");
                let result_ref = format!("inspected-{parent}");
                graph
                    .execute_scoped(&child, "task.inspect", &event, &idempotency_key, || {
                        Ok(result_ref.clone())
                    })
                    .map_err(|_| AgentError::NotFound)?;
                self.persist_delegation(task_id)?;
                Ok(json!({
                    "parentTaskId": parent, "childId": child,
                    "specialist": "task-inspector", "capability": "task.inspect",
                    "resultRef": result_ref, "status": "succeeded",
                    "taskSnapshot": snapshot, "historyCount": history_count,
                    "externalEffects": false
                }))
            }
            #[cfg(feature = "agent-delegation-experimental")]
            AgentTaskRequest::DelegateSummarize {
                task_id,
                child_id,
                text,
                idempotency_key,
            } => {
                // Both the Task and the local-only provider are chosen by
                // the verified Kernel session, never by a model or task JSON.
                #[cfg(test)]
                eprintln!("S7_SUMMARY_SAFE_STAGE=ENTER_HANDLER");
                #[cfg(test)]
                s7_qa_stage(2);
                let owned = self.ensure_open()?.state(task_id)?;
                if owned.status.terminal() {
                    return Err(AgentError::InvalidTransition);
                }
                #[cfg(test)]
                eprintln!("S7_SUMMARY_SAFE_STAGE=TASK_OWNER_VERIFIED");
                #[cfg(test)]
                s7_qa_stage(3);
                let mut model = Self::local_model()?;
                #[cfg(test)]
                eprintln!("S7_SUMMARY_SAFE_STAGE=LOCAL_PROVIDER_SELECTED");
                #[cfg(test)]
                s7_qa_stage(4);
                self.ensure_delegation(task_id)?;
                let parent = task_id.to_string();
                let child = child_id.to_string();
                let root_grants = std::collections::BTreeSet::from([
                    "task.inspect".to_owned(),
                    "model.summarize".to_owned(),
                ]);
                {
                    let graph = self
                        .delegations
                        .get_mut(&task_id)
                        .ok_or(AgentError::NotFound)?;
                    if let Some(root) = graph.graph().task(&parent) {
                        if root.parent_id.is_some()
                            || root.agent_id != "primary"
                            || root.grants != root_grants
                            || root.state.is_terminal()
                        {
                            return Err(AgentError::NotFound);
                        }
                    } else {
                        graph
                            .register_host_authorized_root(
                                &parent,
                                "primary",
                                root_grants,
                                &idempotency_key,
                            )
                            .map_err(|_| AgentError::NotFound)?;
                    }
                    graph
                        .delegate_scoped(
                            &parent,
                            &child,
                            "local-summary-agent",
                            std::collections::BTreeSet::from(["model.summarize".to_owned()]),
                            &idempotency_key,
                        )
                        .map_err(|_| AgentError::NotFound)?;
                    graph
                        .trace(
                            &child,
                            &format!("summarize-{child}"),
                            "model.summarize",
                            &idempotency_key,
                        )
                        .map_err(|_| AgentError::NotFound)?;
                    graph
                        .transition(&child, ocp_agent_delegation::TaskState::Running)
                        .map_err(|_| AgentError::NotFound)?;
                }
                #[cfg(test)]
                eprintln!("S7_SUMMARY_SAFE_STAGE=CHILD_READY");
                #[cfg(test)]
                s7_qa_stage(5);
                // Persist RUNNING before model invocation. Crash recovery converts
                // it to FAILED instead of replaying a possibly completed call.
                self.persist_delegation(task_id)?;
                #[cfg(test)]
                eprintln!("S7_SUMMARY_SAFE_STAGE=MODEL_REQUEST_START");
                #[cfg(test)]
                s7_qa_stage(6);
                let response = model.generate(&AgentModelRequest {
                    task_id: child_id,
                    correlation_id: child_id,
                    capability: ModelCapability::Summarize,
                    input: &text,
                    max_output_tokens: 256,
                    request_cloud: false,
                });
                let generated = match response {
                    Ok(result) => result,
                    Err(_) => {
                        #[cfg(test)]
                        eprintln!("S7_SUMMARY_SAFE_STAGE=MODEL_PROVIDER_FAILED");
                        #[cfg(test)]
                        s7_qa_stage(7);
                        let graph = self
                            .delegations
                            .get_mut(&task_id)
                            .ok_or(AgentError::NotFound)?;
                        graph
                            .transition(&child, ocp_agent_delegation::TaskState::Failed)
                            .map_err(|_| AgentError::NotFound)?;
                        self.persist_delegation(task_id)?;
                        return Err(AgentError::NotFound);
                    }
                };
                #[cfg(test)]
                eprintln!("S7_SUMMARY_SAFE_STAGE=MODEL_RESPONSE_RECEIVED");
                #[cfg(test)]
                s7_qa_stage(8);
                let hash = Sha256::digest(generated.text.as_bytes());
                let result_ref = format!("summary-{hash:x}");
                let payload = json!({
                    "schema": "ocp.s7.delegation-result/1",
                    "resultRef": result_ref,
                    "summary": generated.text,
                    "providerId": generated.provider_id,
                    "fallbackDepth": generated.fallback_depth,
                });
                let encoded = serde_json::to_vec(&payload).map_err(|_| AgentError::NotFound)?;
                let completed_checkpoint = {
                    let graph = self
                        .delegations
                        .get_mut(&task_id)
                        .ok_or(AgentError::NotFound)?;
                    graph
                        .transition(&child, ocp_agent_delegation::TaskState::Succeeded)
                        .map_err(|_| AgentError::NotFound)?;
                    graph
                        .handoff(&parent, &child, &result_ref, &idempotency_key)
                        .map_err(|_| AgentError::NotFound)?;
                    graph
                        .snapshot_bytes()
                        .map_err(|_| AgentError::CheckpointCorrupt)?
                };
                if let Err(err) = self.ensure_open()?.commit_delegation_completion(
                    task_id,
                    child_id,
                    &completed_checkpoint,
                    &encoded,
                ) {
                    // Do not expose an in-memory success that SQLCipher did not commit.
                    self.delegations.remove(&task_id);
                    return Err(err);
                }
                Ok(json!({
                    "parentTaskId": task_id, "childId": child_id,
                    "specialist": "local-summary-agent",
                    "capability": "model.summarize",
                    "status": "succeeded", "resultRef": result_ref,
                    "summary": generated.text, "providerId": generated.provider_id,
                    "fallbackDepth": generated.fallback_depth,
                    "cloudRequested": false, "externalActions": false
                }))
            }
            #[cfg(feature = "agent-delegation-experimental")]
            AgentTaskRequest::GetDelegation { task_id, child_id } => {
                self.ensure_open()?.state(task_id)?;
                self.ensure_delegation(task_id)?;
                let (state, specialist, result) = {
                    let graph = self.delegations.get(&task_id).ok_or(AgentError::NotFound)?;
                    let child = graph
                        .graph()
                        .task(&child_id.to_string())
                        .ok_or(AgentError::NotFound)?;
                    if child.parent_id.as_deref() != Some(task_id.to_string().as_str()) {
                        return Err(AgentError::NotFound);
                    }
                    (
                        child.state.clone(),
                        child.agent_id.clone(),
                        graph.graph().result(&child_id.to_string()).cloned(),
                    )
                };
                let payload = if specialist == "local-summary-agent"
                    && state == ocp_agent_delegation::TaskState::Succeeded
                {
                    let bytes = self
                        .ensure_open()?
                        .load_delegation_result(task_id, child_id)?
                        .ok_or(AgentError::CheckpointCorrupt)?;
                    let decoded: Value = serde_json::from_slice(&bytes)
                        .map_err(|_| AgentError::CheckpointCorrupt)?;
                    if decoded.get("resultRef").and_then(Value::as_str)
                        != result.as_ref().map(|r| r.result_ref.as_str())
                    {
                        return Err(AgentError::CheckpointCorrupt);
                    }
                    Some(decoded)
                } else {
                    None
                };
                Ok(json!({
                    "parentTaskId": task_id, "childId": child_id,
                    "state": state, "specialist": specialist,
                    "result": result, "payload": payload
                }))
            }
            #[cfg(feature = "agent-delegation-experimental")]
            AgentTaskRequest::CancelDelegation { task_id, child_id } => {
                self.ensure_open()?.state(task_id)?;
                self.ensure_delegation(task_id)?;
                let graph = self
                    .delegations
                    .get_mut(&task_id)
                    .ok_or(AgentError::NotFound)?;
                let child = graph
                    .graph()
                    .task(&child_id.to_string())
                    .ok_or(AgentError::NotFound)?;
                if child.parent_id.as_deref() != Some(task_id.to_string().as_str()) {
                    return Err(AgentError::NotFound);
                }
                let cancelled = graph
                    .cancel(&child_id.to_string())
                    .map_err(|_| AgentError::NotFound)?;
                self.persist_delegation(task_id)?;
                Ok(json!({
                    "parentTaskId": task_id, "childId": child_id,
                    "cancelled": cancelled
                }))
            }
            #[cfg(feature = "agent-scheduler-experimental")]
            AgentTaskRequest::Scheduler(request) => self.scheduler_checked(request),
            AgentTaskRequest::Create {
                goal,
                idempotency_key,
            } => {
                let op = self.ensure_open()?;
                to_value(op.create(&goal, None, &idempotency_key)?)
                    .map_err(|_| AgentError::NotFound)
            }
            AgentTaskRequest::Command {
                task_id,
                command,
                expected_revision,
                idempotency_key,
            } => {
                let command = match command {
                    AgentTaskCommand::Run => AgentCommand::Run,
                    AgentTaskCommand::Pause => AgentCommand::Pause,
                    AgentTaskCommand::Resume => AgentCommand::Resume,
                    AgentTaskCommand::Cancel => AgentCommand::Cancel,
                };
                let task = self.ensure_open()?.command(
                    task_id,
                    command,
                    expected_revision,
                    &idempotency_key,
                )?;
                #[cfg(feature = "agent-delegation-experimental")]
                if task.status.terminal() {
                    self.ensure_delegation(task_id)?;
                    if let Some(graph) = self.delegations.get_mut(&task_id) {
                        if graph.graph().task(&task_id.to_string()).is_some() {
                            graph
                                .cancel(&task_id.to_string())
                                .map_err(|_| AgentError::NotFound)?;
                            self.persist_delegation(task_id)?;
                        }
                    }
                }
                to_value(task).map_err(|_| AgentError::NotFound)
            }
            AgentTaskRequest::GetState { task_id } => {
                to_value(self.ensure_open()?.state(task_id)?).map_err(|_| AgentError::NotFound)
            }
            AgentTaskRequest::GetHistory { task_id } => {
                to_value(self.ensure_open()?.history(task_id)?).map_err(|_| AgentError::NotFound)
            }
            AgentTaskRequest::GetResult { task_id } => {
                to_value(self.ensure_open()?.result(task_id)?).map_err(|_| AgentError::NotFound)
            }
            AgentTaskRequest::ProposeAction {
                task_id,
                capability,
                action,
                resource,
                parameters,
                reason,
                idempotency_key,
                expires_at,
            } => {
                // Do not trust taskId/owner/Skill grants from the Task wire.
                // An existing Task can only be accessed by its Cloud principal.
                self.ensure_open()?.state(task_id)?;
                let expiration = DateTime::parse_from_rfc3339(&expires_at)
                    .map_err(|_| AgentError::NotFound)?
                    .with_timezone(&Utc);
                if action == "email.send" && resource == "mailbox:mock-only" {
                    // The caller-specified deadline is advisory only; the
                    // Kernel chooses a shorter 3-minute mock expiry.
                    if expiration <= Utc::now()
                        || expiration > Utc::now() + chrono::Duration::minutes(5)
                    {
                        return Err(AgentError::NotFound);
                    }
                    return self.propose_live_mock_email(
                        task_id,
                        &capability,
                        &resource,
                        &parameters,
                        &idempotency_key,
                    );
                }
                let actor = TrustedActor::from_verified_kernel(
                    &self.identity.owner,
                    task_id,
                    None,
                    ActionSource::Agent,
                )
                .map_err(|_| AgentError::NotFound)?;
                let proposal = self
                    .action_reviews
                    .propose(
                        &actor,
                        ProposalInput {
                            capability,
                            action,
                            resource,
                            parameters,
                            reason,
                            idempotency_key,
                            expires_at: expiration,
                        },
                        Utc::now(),
                    )
                    .map_err(|_| AgentError::NotFound)?;
                // Proposing is inert. No R2/R3 effect can start through this
                // pipe and no ActionApprovalReceipt can be fabricated here.
                to_value(proposal).map_err(|_| AgentError::NotFound)
            }
            AgentTaskRequest::GetActionReview { proposal_id } => {
                if let Some(recovered) = self.persisted_mock_status(proposal_id)? {
                    return Ok(recovered);
                }
                // The session's verified owner also pins the Task id.
                // Never let a wire body supply an authenticated actor.
                let (owner_task, owned) = {
                    // ActionReviewEngine exposes owner-scoped status only via
                    // TrustedActor; the Kernel re-derives trusted task identity.
                    let raw = self
                        .action_reviews
                        .proposal_for_owner(&self.identity.owner, proposal_id)
                        .map_err(|_| AgentError::NotFound)?;
                    (raw.actor.task_id, raw.clone())
                };
                self.ensure_open()?.state(owner_task)?;
                let trusted_actor = TrustedActor::from_verified_kernel(
                    &self.identity.owner,
                    owner_task,
                    None,
                    ActionSource::Agent,
                )
                .map_err(|_| AgentError::NotFound)?;
                let (_, status) = self
                    .action_reviews
                    .get(&trusted_actor, proposal_id)
                    .map_err(|_| AgentError::NotFound)?;
                Ok(json!({"proposal":owned,"status":status,
                    "canApproveFromAgentPipe":false}))
            }
            AgentTaskRequest::PrepareLocalModelMeetingNotes {
                notes,
                idempotency_key,
            } => {
                let root = Self::installed_notes_root()?;
                Self::validate_reference_skill(&root)?;
                let mut registry = SkillRegistry::new();
                registry.install(&root).map_err(|_| AgentError::NotFound)?;
                registry
                    .set_enabled("meeting-notes", true)
                    .map_err(|_| AgentError::NotFound)?;
                let mut provider = Self::local_model()?;
                let (task, result, model_applied) =
                    self.ensure_open()?.prepare_meeting_notes_with_model(
                        &registry,
                        &root,
                        &notes,
                        &idempotency_key,
                        &mut provider,
                    )?;
                Ok(
                    json!({"task":task,"notes":result,"modelMode":if model_applied {"local-evidence-accepted"} else {"deterministic-fallback"}}),
                )
            }
            AgentTaskRequest::PrepareMeetingNotes {
                notes,
                idempotency_key,
            } => {
                // Fail closed unless an explicitly installed per-user Skill
                // with valid metadata is present. This is NOT a Store
                // entitlement check; it remains preview-only and unshipped.
                let root = Self::installed_notes_root()?;
                if !root.is_dir() {
                    return Err(AgentError::NotFound);
                }
                Self::validate_reference_skill(&root)?;
                let mut registry = SkillRegistry::new();
                registry.install(&root).map_err(|_| AgentError::NotFound)?;
                registry
                    .set_enabled("meeting-notes", true)
                    .map_err(|_| AgentError::NotFound)?;
                let (task, result) = self.ensure_open()?.prepare_meeting_notes(
                    &registry,
                    &root,
                    "prepare meeting notes",
                    &notes,
                    &idempotency_key,
                )?;
                Ok(json!({"task":task,"notes":result}))
            }
        }
    }
}

#[cfg(all(test, windows, feature = "agent-task-preview"))]
#[path = "agent_task_preview/physical_native_email.rs"]
mod physical_native_email;

#[cfg(test)]
mod tests {
    use super::*;
    /// Real Windows private named pipe + typed Task API + SQLCipher on a
    /// disposable file. The test intentionally injects fake successful Cloud
    /// verification ONLY after the genuine OS-pinned SEC-040 handshake.
    #[test]
    fn preview_private_pipe_to_leased_sqlcipher_and_revoke_full_reference_e2e() {
        use ocp_agent_runtime::{HostCaller, TaskRepository};
        use ocp_agent_task_store::{EncryptedTaskStore, InMemoryTaskKeyStore};
        use ocp_ipc::{
            agent_async::{
                begin_pending_agent_session, AsyncAgentListener, TrustedKernelProcess,
                TrustedRuntimeProcess,
            },
            agent_task_wire::{AgentTaskReply, AgentTaskRequest},
        };
        use std::time::Duration;
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

        let self_pid = std::process::id();
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[Pid::from_u32(self_pid)]),
            true,
            ProcessRefreshKind::everything(),
        );
        let process = system.process(Pid::from_u32(self_pid)).unwrap();
        let sid = std::ops::Deref::deref(process.user_id().unwrap()).to_string();
        let started = process.start_time();
        let runtime = TrustedRuntimeProcess::from_host_launch(self_pid, started, &sid).unwrap();
        let kernel = TrustedKernelProcess::from_host_launch(self_pid, started, &sid).unwrap();
        let name = format!("ocp-sprint1-task-e2e-{}", Uuid::new_v4());
        let key = "fake-test-sec040-123456789012345";
        let bearer = b"fake-test-cloud-bearer-123456789012345";
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("encrypted-verified-task.db");
        let owner = "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10";
        let epoch = Uuid::new_v4();
        let lease = VerifiedTaskLease::after_cloud_verification(
            owner,
            &sid,
            epoch,
            Duration::from_secs(15),
        )
        .unwrap();
        let mut keys = InMemoryTaskKeyStore::new();
        let mut dispatcher = KernelLeasedTaskDispatcher::open_verified(
            Arc::clone(&lease),
            owner,
            &sid,
            epoch,
            &db,
            &mut keys,
        )
        .unwrap();
        let runtime_async = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let task_id = runtime_async.block_on(async {
            let listener = AsyncAgentListener::bind(&name, Duration::from_secs(2)).unwrap();
            let client = async {
                let pending = begin_pending_agent_session(
                    &name,
                    &kernel,
                    key,
                    bearer,
                    Duration::from_secs(2),
                )
                .await
                .unwrap();
                let mut client = pending
                    .await_cloud_verified(Duration::from_secs(2))
                    .await
                    .unwrap();
                let reply = client
                    .preview_task(
                        &AgentTaskRequest::Create {
                            goal: "test-only owner-private task".into(),
                            idempotency_key: "create".into(),
                        },
                        Duration::from_secs(2),
                    )
                    .await
                    .unwrap();
                assert!(reply.ok);
                let task_id =
                    Uuid::parse_str(reply.payload.as_ref().unwrap()["taskId"].as_str().unwrap())
                        .unwrap();
                let reply = client
                    .preview_task(
                        &AgentTaskRequest::GetHistory { task_id },
                        Duration::from_secs(2),
                    )
                    .await
                    .unwrap();
                assert!(reply.ok);
                assert_eq!(reply.payload.as_ref().unwrap().as_array().unwrap().len(), 1);
                client
                    .revoke_and_wait(Duration::from_secs(2))
                    .await
                    .unwrap();
                task_id
            };
            let server = async {
                let accepted = listener
                    .accept_credential_for_runtime(key, &runtime)
                    .await
                    .unwrap();
                assert_eq!(accepted.credential_bytes(), bearer);
                // This test deliberately stands in for a successful pinned
                // HTTPS /v1/me. Production does NOT bypass the real verifier.
                let confirmed = accepted.confirm_verified().await.unwrap();
                let revoker = Arc::clone(&lease);
                confirmed
                    .serve_task_preview(
                        Duration::from_secs(4),
                        |request| {
                            let result = match request {
                                AgentTaskRequest::Create {
                                    goal,
                                    idempotency_key,
                                } => dispatcher
                                    .create(&goal, None, &idempotency_key)
                                    .ok()
                                    .and_then(|x| serde_json::to_value(x).ok()),
                                AgentTaskRequest::GetHistory { task_id } => dispatcher
                                    .history(task_id)
                                    .ok()
                                    .and_then(|x| serde_json::to_value(x).ok()),
                                _ => None,
                            };
                            result
                                .map(AgentTaskReply::ok)
                                .unwrap_or_else(AgentTaskReply::denied)
                        },
                        || revoker.revoke_and_drain(Duration::from_secs(2)),
                    )
                    .await
                    .unwrap();
            };
            let (id, ()) = tokio::join!(client, server);
            assert!(
                dispatcher.state(id).is_err(),
                "old revoked lease may never read task"
            );
            id
        });
        let profile = format!("ocp-cloud-{owner}");
        let store = EncryptedTaskStore::open_profile(&db, &profile, &mut keys).unwrap();
        let caller = HostCaller::new(&profile).unwrap();
        assert_eq!(
            store.get(&caller, task_id).unwrap().goal,
            "test-only owner-private task"
        );
        assert_eq!(store.history(&caller, task_id).unwrap().len(), 1);
        assert!(store.get(&caller, Uuid::new_v4()).is_err());
        assert!(store
            .get(&HostCaller::new("other-cloud-user").unwrap(), task_id)
            .is_err());
        let bytes = std::fs::read(&db).unwrap();
        assert!(!bytes.starts_with(b"SQLite format 3"));
        assert!(!bytes
            .windows("owner-private task".len())
            .any(|p| p == b"owner-private task"));
    }

    #[test]
    fn preview_bundle_must_match_reviewed_bytes_before_enabling_skill() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        assert!(PreviewTaskExecutor::validate_reference_skill(root).is_err());
        let bundled = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../packages/meeting-notes/assets/meeting-notes");
        for name in ["SKILL.md", "ocp.skill.json", "ocp.discovery.json"] {
            std::fs::copy(bundled.join(name), root.join(name)).unwrap();
        }
        assert!(PreviewTaskExecutor::validate_reference_skill(root).is_ok());
        std::fs::write(
            root.join("ocp.discovery.json"),
            r#"{"schema":"ocp.discovery/1","skillId":"meeting-notes","actions":[]}"#,
        )
        .unwrap();
        assert!(PreviewTaskExecutor::validate_reference_skill(root).is_err());
    }

    /// Physical acceptance: real disposable Cloud bearer via private stdin,
    /// *real Kernel HTTPS /v1/me*, OS-pinned SEC-040 Win32 named pipe,
    /// leased Task IPC + encrypted SQLCipher and revoke-before-ACK.
    ///
    /// Intentionally ignored and never used in default/release test runs.
    /// This validates the source-harness path, not the packaged Desktop UI.
    #[test]
    #[ignore = "requires disposable QA bearer over private process stdin"]
    fn real_cloud_private_task_pipe_qa_e2e() {
        use ocp_agent_runtime::{HostCaller, TaskRepository};
        use ocp_agent_task_store::{EncryptedTaskStore, InMemoryTaskKeyStore};
        use ocp_ipc::{
            agent_async::{
                begin_pending_agent_session, AsyncAgentListener, TrustedKernelProcess,
                TrustedRuntimeProcess,
            },
            agent_task_wire::AgentTaskRequest,
        };
        use std::{io::Read, time::Duration};
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
        use zeroize::Zeroizing;

        let mut bearer = Zeroizing::new(Vec::<u8>::new());
        std::io::stdin()
            .lock()
            .take(16_386)
            .read_to_end(&mut bearer)
            .expect("private QA stdin unreadable");
        while matches!(bearer.last(), Some(b'\r' | b'\n')) {
            bearer.pop();
        }
        // Ignored physical test only: sanitize PowerShell 5.1 stdin BOM,
        // never the real SEC-040 handoff or production Cloud credential.
        if bearer.starts_with(&[0xef, 0xbb, 0xbf]) {
            bearer.drain(..3);
        }
        assert!(
            (16..=16_384).contains(&bearer.len()),
            "private QA bearer missing"
        );
        let pid = std::process::id();
        let mut sys = System::new();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[Pid::from_u32(pid)]),
            true,
            ProcessRefreshKind::everything(),
        );
        let process = sys.process(Pid::from_u32(pid)).unwrap();
        let sid = std::ops::Deref::deref(process.user_id().unwrap()).to_string();
        let born = process.start_time();
        let runtime = TrustedRuntimeProcess::from_host_launch(pid, born, &sid).unwrap();
        let kernel = TrustedKernelProcess::from_host_launch(pid, born, &sid).unwrap();
        let pipe = format!("ocp-cloud-task-qa-{}", Uuid::new_v4());
        let secret = "temporary-sec040-for-cloud-qa-pipe-12345";
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("qa-cloud-task-sqlcipher.db");
        let keys = InMemoryTaskKeyStore::new();
        let reactor = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let ((id, meeting_id), (owner, mut keys)) = reactor.block_on(async {
            let listener = AsyncAgentListener::bind(&pipe, Duration::from_secs(3)).unwrap();
            let client = async {
                let pending = begin_pending_agent_session(
                    &pipe,
                    &kernel,
                    secret,
                    &bearer,
                    Duration::from_secs(4),
                )
                .await
                .unwrap();
                let mut active = pending
                    .await_cloud_verified(Duration::from_secs(5))
                    .await
                    .unwrap_or_else(|e| panic!("Cloud V transport rejected; kind={:?}", e.kind()));
                let response = active
                    .preview_task(
                        &AgentTaskRequest::Create {
                            goal: "disposable Cloud Task physical probe".into(),
                            idempotency_key: "physical-cloud-qa-create".into(),
                        },
                        Duration::from_secs(3),
                    )
                    .await
                    .unwrap();
                assert!(response.ok);
                let id = Uuid::parse_str(
                    response.payload.as_ref().unwrap()["taskId"]
                        .as_str()
                        .unwrap(),
                )
                .unwrap();
                let history = active
                    .preview_task(
                        &AgentTaskRequest::GetHistory { task_id: id },
                        Duration::from_secs(3),
                    )
                    .await
                    .unwrap();
                assert!(history.ok);
                assert_eq!(history.payload.unwrap().as_array().unwrap().len(), 1);
                #[cfg(feature = "agent-delegation-experimental")]
                {
                    let summary_task = active.preview_task(
                        &AgentTaskRequest::Create {
                            goal: "S7 local physical summarization".into(),
                            idempotency_key: "s7-real-cloud-summary-task".into(),
                        },
                        Duration::from_secs(3),
                    ).await.unwrap();
                    assert!(summary_task.ok);
                    let summary_parent = Uuid::parse_str(
                        summary_task.payload.as_ref().unwrap()["taskId"].as_str().unwrap()
                    ).unwrap();
                    let summary_child = Uuid::new_v4();
                    let summary_start = std::time::Instant::now();
                    let summarized = active.preview_task(
                        &AgentTaskRequest::DelegateSummarize {
                            task_id: summary_parent,
                            child_id: summary_child,
                            text: "Safety inspection: an emergency exit is obstructed; remove the obstruction promptly.".into(),
                            idempotency_key: "s7-real-cloud-summary-child".into(),
                        },
                        Duration::from_secs(35),
                    ).await.unwrap_or_else(|e| {
                        eprintln!("S7_SUMMARY_TRANSPORT_KIND={:?}", e.kind());
                        eprintln!("S7_SUMMARY_ELAPSED_SECONDS={}", summary_start.elapsed().as_secs());
                        eprintln!("S7_SUMMARY_LAST_STAGE_CODE={}", S7_QA_SUMMARY_STAGE.load(std::sync::atomic::Ordering::SeqCst));
                        panic!("S7 private summarize transport failed");
                    });
                    let stage = S7_QA_SUMMARY_STAGE.load(std::sync::atomic::Ordering::SeqCst);
                    let label = match stage {
                        0 => "NOT_DISPATCHED",
                        1 => "DISPATCH_RECEIVED",
                        2 => "ENTER_HANDLER",
                        3 => "TASK_OWNER_VERIFIED",
                        4 => "LOCAL_PROVIDER_SELECTED",
                        5 => "CHILD_READY",
                        6 => "MODEL_REQUEST_START",
                        7 => "MODEL_PROVIDER_FAILED",
                        8 => "MODEL_RESPONSE_RECEIVED",
                        _ => "OTHER",
                    };
                    eprintln!("S7_SUMMARY_LAST_STAGE={label}");
                    assert!(summarized.ok, "real Cloud private S7 local model task failed at {label}");
                    let body = summarized.payload.as_ref().unwrap();
                    assert_eq!(body["cloudRequested"], false);
                    assert_eq!(body["externalActions"], false);
                    assert!(body["summary"].as_str().is_some_and(|s| !s.trim().is_empty()));
                    let fetched = active.preview_task(
                        &AgentTaskRequest::GetDelegation {
                            task_id: summary_parent, child_id: summary_child,
                        }, Duration::from_secs(3)
                    ).await.unwrap();
                    assert!(fetched.ok, "S7 model child recovery via private pipe failed");
                    assert_eq!(fetched.payload.as_ref().unwrap()["state"], "Succeeded");
                    assert_eq!(fetched.payload.as_ref().unwrap()["payload"]["summary"], body["summary"]);
                    eprintln!("S7_REAL_CLOUD_PRIVATE_SUMMARIZE=PASS");

                    let child_id = Uuid::new_v4();
                    let delegated = active.preview_task(
                        &AgentTaskRequest::DelegateInspect {
                            task_id: id,
                            child_id,
                            idempotency_key: "s7-real-cloud-inspector".into(),
                        },
                        Duration::from_secs(3),
                    ).await.unwrap();
                    assert!(delegated.ok, "OS private pipe rejected S7 specialist");
                    assert_eq!(delegated.payload.as_ref().unwrap()["externalEffects"], false);
                    let recovered = active.preview_task(
                        &AgentTaskRequest::GetDelegation { task_id: id, child_id },
                        Duration::from_secs(3),
                    ).await.unwrap();
                    assert!(recovered.ok, "S7 specialist state unavailable");
                    assert_eq!(recovered.payload.as_ref().unwrap()["state"], "Succeeded");
                    eprintln!("S7_REAL_CLOUD_PRIVATE_INSPECTOR=PASS");
                }
                let prepared = active.preview_task(
                    &AgentTaskRequest::PrepareMeetingNotes {
                        notes: "Summary: Verified Cloud QA identity\nAction: Check factory inspection".into(),
                        idempotency_key: "physical-cloud-qa-notes".into(),
                    }, Duration::from_secs(3),
                ).await.unwrap();
                assert!(prepared.ok, "Cloud-verified Meeting Notes command refused");
                let meeting_id=Uuid::parse_str(
                    prepared.payload.as_ref().unwrap()["task"]["taskId"]
                        .as_str().unwrap()
                ).unwrap();
                assert_eq!(
                    prepared.payload.as_ref().unwrap()["notes"]["schema"],
                    "ocp.meeting-notes/1"
                );
                let readback=active.preview_task(
                    &AgentTaskRequest::GetResult {task_id:meeting_id},
                    Duration::from_secs(3),
                ).await.unwrap();
                assert!(readback.ok);
                assert_eq!(readback.payload.as_ref().unwrap()["schema"], "ocp.agent-result/1");
                active
                    .revoke_and_wait(Duration::from_secs(3))
                    .await
                    .unwrap();
                (id,meeting_id)
            };
            let qa_bearer = Zeroizing::new(bearer.to_vec());
            let qa_db = db.clone();
            let server = async move {
                let mut keys = keys;
                let accepted = listener
                    .accept_credential_for_runtime(secret, &runtime)
                    .await
                    .unwrap();
                assert!(
                    accepted.credential_bytes() == qa_bearer.as_slice(),
                    "OS private pipe bearer changed"
                );
                eprintln!("KERNEL_TASK_SAFE_STAGE=OS_CREDENTIAL_ACCEPTED");
                // Actual Cloud HTTPS request and canonical UUID verification;
                // no fake verifier can mint this Task lease.
                // In the physical harness client and Kernel share one
                // single-thread test reactor. Real production runs them in
                // *separate processes*. Keep HTTPS verification off this
                // shared test reactor so Tokio can advance the client's
                // SEC-040 / V handshake while Kernel verifies /v1/me.
                let qa_credential = Zeroizing::new(accepted.credential_bytes().to_vec());
                let owner = tokio::task::spawn_blocking(move || {
                    crate::agent_live_gate::verify_disposable_cloud_for_private_pipe(&qa_credential)
                })
                .await
                .expect("QA HTTPS verifier thread failed")
                .expect("Kernel pinned real Cloud verification failed");
                eprintln!("KERNEL_TASK_SAFE_STAGE=CLOUD_HTTPS_VERIFIED");
                let epoch = Uuid::new_v4();
                let lease = VerifiedTaskLease::after_cloud_verification(
                    &owner,
                    &sid,
                    epoch,
                    // QA-only model roundtrip can take up to 22 seconds.
                    // Production lease policy remains unchanged.
                    Duration::from_secs(if cfg!(feature = "agent-delegation-experimental") { 60 } else { 12 }),
                )
                .unwrap();
                let dispatcher = KernelLeasedTaskDispatcher::open_verified(
                    Arc::clone(&lease),
                    &owner,
                    &sid,
                    epoch,
                    &qa_db,
                    &mut keys,
                )
                .unwrap();
                let skill_root=PreviewTaskExecutor::installed_notes_root().unwrap();
                PreviewTaskExecutor::validate_reference_skill(&skill_root)
                    .expect("Reviewed Preview skill must be staged on QA profile");
                let mut reviewed_skills=SkillRegistry::new();
                reviewed_skills.install(&skill_root).unwrap();
                reviewed_skills.set_enabled("meeting-notes",true).unwrap();
                let identity = PreviewIdentity {
                    lease: Arc::clone(&lease),
                    owner: owner.clone(),
                    sid: sid.clone(),
                    epoch,
                };
                let mut svc = PreviewTaskExecutor::from_verified(identity).unwrap();
                svc.dispatcher = Some(dispatcher);
                let confirmed = accepted.confirm_verified().await.unwrap();
                let revoker = Arc::clone(&lease);
                confirmed
                    .serve_task_preview(
                        Duration::from_secs(45),
                        |req| {
                            // The physical harness uses a single-thread Tokio reactor
                            // for both endpoints. Run synchronous local model routing
                            // off-reactor so Ollama's provider runtime is not nested
                            // within that reactor. Only this ignored QA test uses it.
                            std::thread::scope(|scope| {
                                scope.spawn(|| svc.process(req))
                                    .join()
                                    .expect("S7 QA specialist worker panicked")
                            })
                        },
                        || revoker.revoke_and_drain(Duration::from_secs(3)),
                    )
                    .await
                    .unwrap();
                assert!(!svc.process(AgentTaskRequest::Create {
                    goal: "must deny after ACK".into(),
                    idempotency_key: "later".into(),
                }).ok);
                (owner, keys)
            };
            let (client_result, server_result) = tokio::join!(client, tokio::spawn(server));
            (client_result, server_result.expect("S7 QA independent server task failed"))
        });
        let profile = format!("ocp-cloud-{owner}");
        let store = EncryptedTaskStore::open_profile(&db, &profile, &mut keys).unwrap();
        let caller = HostCaller::new(&profile).unwrap();
        assert_eq!(
            store.get(&caller, id).unwrap().goal,
            "disposable Cloud Task physical probe"
        );
        assert!(store
            .get(&HostCaller::new("other-cloud-user").unwrap(), id)
            .is_err());
        let output = store
            .get_result(&caller, meeting_id)
            .unwrap()
            .expect("Encrypted Meeting Notes result survives revoke and reopen");
        assert_eq!(output.schema, "ocp.agent-result/1");
        assert_eq!(store.history(&caller, meeting_id).unwrap().len(), 3);
        assert!(store
            .get_result(&HostCaller::new("other-cloud-user").unwrap(), meeting_id)
            .is_err());
        let bytes = std::fs::read(&db).unwrap();
        assert!(!bytes.starts_with(b"SQLite format 3"));
        assert!(!bytes
            .windows(b"disposable Cloud Task".len())
            .any(|part| part == b"disposable Cloud Task"));
        assert!(!bytes
            .windows(b"Verified Cloud QA identity".len())
            .any(|part| part == b"Verified Cloud QA identity"));
        eprintln!("KERNEL_REAL_CLOUD_PRIVATE_TASK_PIPE=PASS");
    }

    #[cfg(feature = "agent-delegation-experimental")]
    #[test]
    fn s7_verified_owner_inspector_persists_and_denies_foreign_child() {
        use ocp_agent_task_store::InMemoryTaskKeyStore;
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("s7-verified-owner.db");
        let owner = "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10";
        let sid = "S-1-5-21-s7-qa";
        let epoch = Uuid::new_v4();
        let lease =
            VerifiedTaskLease::after_cloud_verification(owner, sid, epoch, Duration::from_secs(30))
                .unwrap();
        let mut keys = InMemoryTaskKeyStore::new();
        let dispatcher = KernelLeasedTaskDispatcher::open_verified(
            Arc::clone(&lease),
            owner,
            sid,
            epoch,
            &db,
            &mut keys,
        )
        .unwrap();
        let identity = PreviewIdentity {
            lease: Arc::clone(&lease),
            owner: owner.into(),
            sid: sid.into(),
            epoch,
        };
        let mut svc = PreviewTaskExecutor::from_verified(identity).unwrap();
        svc.dispatcher = Some(dispatcher);
        let created = svc.process(AgentTaskRequest::Create {
            goal: "Inspect QA Task without side effects".into(),
            idempotency_key: "s7-qa-create".into(),
        });
        assert!(created.ok);
        let id = Uuid::parse_str(
            created.payload.as_ref().unwrap()["taskId"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        let child = Uuid::new_v4();
        let inspected = svc.process(AgentTaskRequest::DelegateInspect {
            task_id: id,
            child_id: child,
            idempotency_key: "s7-qa-inspect".into(),
        });
        assert!(inspected.ok, "{inspected:?}");
        assert_eq!(
            inspected.payload.as_ref().unwrap()["externalEffects"],
            false
        );
        let readback = svc.process(AgentTaskRequest::GetDelegation {
            task_id: id,
            child_id: child,
        });
        assert!(readback.ok);
        assert_eq!(readback.payload.unwrap()["state"], "Succeeded");
        assert!(
            !svc.process(AgentTaskRequest::GetDelegation {
                task_id: id,
                child_id: Uuid::new_v4()
            })
            .ok
        );
        assert!(
            !svc.process(AgentTaskRequest::DelegateInspect {
                task_id: Uuid::new_v4(),
                child_id: Uuid::new_v4(),
                idempotency_key: "s7-qa-foreign".into()
            })
            .ok
        );
        // A second scoped child can be cancelled by the same verified owner,
        // without changing the completed inspector or invoking external work.
        let cancelled_child = Uuid::new_v4();
        let second = svc.process(AgentTaskRequest::DelegateInspect {
            task_id: id,
            child_id: cancelled_child,
            idempotency_key: "s7-qa-second-inspect".into(),
        });
        assert!(second.ok);
        let cancelled = svc.process(AgentTaskRequest::CancelDelegation {
            task_id: id,
            child_id: cancelled_child,
        });
        // A terminal child stays completed; no retroactive cancellation.
        assert!(cancelled.ok);
        assert_eq!(
            cancelled.payload.as_ref().unwrap()["cancelled"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        assert!(
            !svc.process(AgentTaskRequest::DelegateInspect {
                task_id: id,
                child_id: cancelled_child,
                idempotency_key: "s7-qa-second-inspect".into(),
            })
            .ok
        );

        // Keep the original lease alive while testing recovery under the
        // same verified owner. No fake Cloud credential or OS pipe is used.
        svc.delegations.clear();
        let recovered = svc.process(AgentTaskRequest::GetDelegation {
            task_id: id,
            child_id: child,
        });
        assert!(recovered.ok);
        assert_eq!(recovered.payload.unwrap()["state"], "Succeeded");
        lease.revoke_and_drain(Duration::from_secs(1)).unwrap();
        assert!(
            !svc.process(AgentTaskRequest::GetDelegation {
                task_id: id,
                child_id: child
            })
            .ok
        );
    }

    /// Physical-local opt-in: actual loopback Ollama, verified lease, SQLCipher
    /// completion, and restored child payload. No Cloud credential is injected.
    #[cfg(feature = "agent-delegation-experimental")]
    #[test]
    #[ignore = "requires locally installed qwen3.5:2b Ollama model"]
    fn s7_local_ollama_specialist_result_reopens_after_restart() {
        use ocp_agent_task_store::InMemoryTaskKeyStore;
        // This ignored harness runs alone; never expose caller-supplied model
        // selection through the Agent Task request body.
        std::env::set_var("OCP_AGENT_OLLAMA_MODEL", "qwen3.5:2b");
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("s7-real-ollama.db");
        let owner = "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10";
        let sid = "S-1-5-21-s7-local-model";
        let epoch = Uuid::new_v4();
        let lease =
            VerifiedTaskLease::after_cloud_verification(owner, sid, epoch, Duration::from_secs(60))
                .unwrap();
        let mut keys = InMemoryTaskKeyStore::new();
        let dispatcher = KernelLeasedTaskDispatcher::open_verified(
            Arc::clone(&lease),
            owner,
            sid,
            epoch,
            &db,
            &mut keys,
        )
        .unwrap();
        let identity = PreviewIdentity {
            lease: Arc::clone(&lease),
            owner: owner.into(),
            sid: sid.into(),
            epoch,
        };
        let mut svc = PreviewTaskExecutor::from_verified(identity).unwrap();
        svc.dispatcher = Some(dispatcher);
        let created = svc.process(AgentTaskRequest::Create {
            goal: "QA offline local specialist summarize".into(),
            idempotency_key: "s7-model-root".into(),
        });
        assert!(created.ok);
        let id = Uuid::parse_str(
            created.payload.as_ref().unwrap()["taskId"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        let child = Uuid::new_v4();
        let summary = svc.process(AgentTaskRequest::DelegateSummarize {
            task_id: id, child_id: child,
            text: "Summarize briefly: Safety inspection found a blocked emergency exit. The responsible team must remove the obstruction.".into(),
            idempotency_key: "s7-model-child".into(),
        });
        assert!(
            summary.ok,
            "local Ollama specialist denied; check Ollama connectivity and OCP_AGENT_OLLAMA_MODEL"
        );
        let payload = summary.payload.unwrap();
        assert_eq!(payload["cloudRequested"], false);
        assert_eq!(payload["externalActions"], false);
        assert!(payload["summary"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty()));
        svc.delegations.clear();
        let restored = svc.process(AgentTaskRequest::GetDelegation {
            task_id: id,
            child_id: child,
        });
        assert!(restored.ok);
        assert_eq!(restored.payload.as_ref().unwrap()["state"], "Succeeded");
        assert_eq!(
            restored.payload.as_ref().unwrap()["payload"]["summary"],
            payload["summary"]
        );
        assert!(
            !svc.process(AgentTaskRequest::DelegateSummarize {
                task_id: id,
                child_id: child,
                text: "Replay".into(),
                idempotency_key: "s7-model-child".into(),
            })
            .ok
        );
        lease.revoke_and_drain(Duration::from_secs(1)).unwrap();
        assert!(
            !svc.process(AgentTaskRequest::GetDelegation {
                task_id: id,
                child_id: child
            })
            .ok
        );
        eprintln!("S7_LOCAL_OLLAMA_SPECIALIST_SQLCIPHER=PASS");
    }

    #[test]
    fn action_review_private_task_pipe_is_inert_owner_bound_and_revocable() {
        use chrono::{Duration as ChronoDuration, Utc};
        use ocp_agent_task_store::InMemoryTaskKeyStore;
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("qa-review-tasks.db");
        let epoch = Uuid::new_v4();
        let owner = "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10";
        let sid = "S-1-5-21-987";
        let lease =
            VerifiedTaskLease::after_cloud_verification(owner, sid, epoch, Duration::from_secs(12))
                .unwrap();
        let mut keys = InMemoryTaskKeyStore::new();
        let dispatcher = KernelLeasedTaskDispatcher::open_verified(
            Arc::clone(&lease),
            owner,
            sid,
            epoch,
            &db,
            &mut keys,
        )
        .unwrap();
        let identity = PreviewIdentity {
            lease: Arc::clone(&lease),
            owner: owner.into(),
            sid: sid.into(),
            epoch,
        };
        let mut svc = PreviewTaskExecutor::from_verified(identity).unwrap();
        svc.dispatcher = Some(dispatcher);
        let created = svc.process(AgentTaskRequest::Create {
            goal: "Prepare draft for review".into(),
            idempotency_key: "qa-review-task".into(),
        });
        assert!(created.ok);
        let task_id = Uuid::parse_str(
            created.payload.as_ref().unwrap()["taskId"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        let proposal = svc.process(AgentTaskRequest::ProposeAction {
            task_id,
            capability: "email.send".into(),
            action: "email.send".into(),
            resource: "mailbox:qa".into(),
            parameters: json!({"to":"nobody@example.invalid"}),
            reason: "User should review proposed outgoing email".into(),
            idempotency_key: "qa-review-send-proposal".into(),
            expires_at: (Utc::now() + ChronoDuration::minutes(2)).to_rfc3339(),
        });
        assert!(proposal.ok, "R2 proposal must be inert but visible");
        let body = proposal.payload.unwrap();
        assert_eq!(body["risk"], "R2");
        assert_eq!(body["actor"]["owner"], owner);
        assert_eq!(body["actor"]["taskId"], task_id.to_string());
        let id = Uuid::parse_str(body["proposalId"].as_str().unwrap()).unwrap();
        let preview = svc.process(AgentTaskRequest::GetActionReview { proposal_id: id });
        assert!(preview.ok);
        assert_eq!(
            preview.payload.as_ref().unwrap()["canApproveFromAgentPipe"],
            false
        );
        assert_eq!(preview.payload.unwrap()["status"], "pending");
        assert!(
            !svc.process(AgentTaskRequest::ProposeAction {
                task_id: Uuid::new_v4(),
                capability: "email.send".into(),
                action: "email.send".into(),
                resource: "mailbox:qa".into(),
                parameters: json!({}),
                reason: "foreign task".into(),
                idempotency_key: "foreign".into(),
                expires_at: (Utc::now() + ChronoDuration::minutes(2)).to_rfc3339(),
            })
            .ok,
            "unknown/foreign task must be denied"
        );
        assert!(
            !svc.process(AgentTaskRequest::ProposeAction {
                task_id,
                capability: "email.send".into(),
                action: "mcp.admin".into(),
                resource: "mailbox:qa".into(),
                parameters: json!({}),
                reason: "escalate".into(),
                idempotency_key: "forged".into(),
                expires_at: (Utc::now() + ChronoDuration::minutes(2)).to_rfc3339(),
            })
            .ok
        );
        lease.revoke_and_drain(Duration::from_secs(2)).unwrap();
        assert!(
            !svc.process(AgentTaskRequest::GetActionReview { proposal_id: id })
                .ok
        );
    }

    #[test]
    fn action_review_capability_bypass_matrix_is_fail_closed_without_pinned_native() {
        use chrono::{Duration as ChronoDuration, Utc};
        use ocp_agent_task_store::InMemoryTaskKeyStore;

        let temp = tempfile::tempdir().unwrap();
        let owner = "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10";
        let sid = "S-1-5-21-987";
        let epoch = Uuid::new_v4();
        let lease =
            VerifiedTaskLease::after_cloud_verification(owner, sid, epoch, Duration::from_secs(15))
                .unwrap();
        let mut keys = InMemoryTaskKeyStore::new();
        let dispatcher = KernelLeasedTaskDispatcher::open_verified(
            Arc::clone(&lease),
            owner,
            sid,
            epoch,
            &temp.path().join("action-bypass.db"),
            &mut keys,
        )
        .unwrap();
        let identity = PreviewIdentity {
            lease: Arc::clone(&lease),
            owner: owner.into(),
            sid: sid.into(),
            epoch,
        };
        let mut svc = PreviewTaskExecutor::from_verified(identity).unwrap();
        svc.dispatcher = Some(dispatcher);
        let created = svc.process(AgentTaskRequest::Create {
            goal: "QA policy bypass threat matrix".into(),
            idempotency_key: format!("task-{}", Uuid::new_v4()),
        });
        assert!(created.ok);
        let task_id = Uuid::parse_str(
            created.payload.as_ref().unwrap()["taskId"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        let expires = (Utc::now() + ChronoDuration::minutes(2)).to_rfc3339();
        let valid_parameters = json!({
            "to":"qa@example.invalid","subject":"Mock only",
            "body":"No external provider", "simulationOnly":true
        });
        // Each entry attempts to trick a Cloud-verified Task into executing
        // a capability via forged recipient, privilege, agent, MCP, or scope.
        // None is allowed to queue an unpinned native dialog or mint receipt.
        let attack_vectors = [
            (
                "email.send",
                "email.send",
                "mailbox:mock-only",
                json!({"to":"real@example.com","subject":"Mock","body":"exfil","simulationOnly":true}),
            ),
            (
                "email.send",
                "email.send",
                "mailbox:mock-only",
                json!({"to":"qa@example.invalid","subject":"Mock","body":"test","simulationOnly":true,"approved":true}),
            ),
            (
                "email.send",
                "email.send",
                "mailbox:mock-only",
                json!({"to":"qa@example.invalid","subject":"Mock","body":"test","simulationOnly":false}),
            ),
            (
                "mcp.admin",
                "email.send",
                "mailbox:mock-only",
                valid_parameters.clone(),
            ),
            (
                "email.send",
                "email.send",
                "mailbox:real",
                valid_parameters.clone(),
            ),
            (
                "email.send",
                "email.send",
                "mailbox:mock-only",
                valid_parameters.clone(),
            ),
            (
                "filesystem.delete",
                "filesystem.delete",
                "file:///C:/Users",
                json!({"allow":true}),
            ),
            (
                "mcp.execute",
                "mcp.execute",
                "tool:external",
                json!({"approved":true}),
            ),
            (
                "unknown",
                "unknown",
                "mailbox:mock-only",
                json!({"risk":"R0"}),
            ),
            (
                "email.draft",
                "email.send",
                "mailbox:mock-only",
                valid_parameters.clone(),
            ),
        ];
        for (n, (capability, action, resource, parameters)) in
            attack_vectors.into_iter().enumerate()
        {
            let answer = svc.process(AgentTaskRequest::ProposeAction {
                task_id,
                capability: capability.into(),
                action: action.into(),
                resource: resource.into(),
                parameters,
                reason: "untrusted-scope-attempt".into(),
                idempotency_key: format!("matrix-{n}"),
                expires_at: expires.clone(),
            });
            // Some high-risk non-mock operations may be INERT proposals,
            // but none may claim execution. Externally observable effects
            // are forbidden in this reference-only Task preview.
            if answer.ok {
                let proposal = answer.payload.unwrap();
                let proposal_id =
                    Uuid::parse_str(proposal["proposalId"].as_str().unwrap()).unwrap();
                assert_ne!(proposal["risk"], "R0", "risk downgrade");
                let status = svc.process(AgentTaskRequest::GetActionReview { proposal_id });
                assert!(status.ok, "inert proposal must remain owner-readable");
                assert_eq!(status.payload.unwrap()["status"], "pending");
            } else {
                assert_eq!(answer.error_code.as_deref(), Some("agent-task-denied"));
            }
        }
        assert!(
            !svc.process(AgentTaskRequest::GetActionReview {
                proposal_id: Uuid::new_v4()
            })
            .ok,
            "unknown action proposal is not readable"
        );
        lease.revoke_now();
        assert!(
            !svc.process(AgentTaskRequest::Create {
                goal: "after logout".into(),
                idempotency_key: "revoke".into()
            })
            .ok,
            "revoked Task cannot create or execute anything"
        );
    }

    #[test]
    fn verified_preview_identity_denies_wrong_epoch_and_revoked_lease() {
        let epoch = Uuid::new_v4();
        let owner = "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10";
        let sid = "S-1-5-21-987";
        let lease = VerifiedTaskLease::after_cloud_verification(
            owner,
            sid,
            epoch,
            std::time::Duration::from_secs(20),
        )
        .unwrap();
        let valid = PreviewIdentity {
            lease: Arc::clone(&lease),
            owner: owner.into(),
            sid: sid.into(),
            epoch,
        };
        assert!(valid.verify().is_ok());
        let wrong = PreviewIdentity {
            lease: Arc::clone(&lease),
            owner: owner.into(),
            sid: sid.into(),
            epoch: Uuid::new_v4(),
        };
        assert!(PreviewTaskExecutor::from_verified(wrong).is_err());
        let mut svc = PreviewTaskExecutor::from_verified(valid).unwrap();
        lease
            .revoke_and_drain(std::time::Duration::from_secs(1))
            .unwrap();
        // Must fail before touching LOCALAPPDATA or credential store.
        assert!(
            !svc.process(AgentTaskRequest::Create {
                goal: "no".into(),
                idempotency_key: "x".into()
            })
            .ok
        );
    }
}

#[cfg(all(test, windows, feature = "agent-task-preview"))]
mod live_email_mock_e2e {
    use super::*;
    use crate::agent_desktop_pin;
    use ocp_agent_action_review::{os_keystore::open_for_verified_windows_principal, ReviewStatus};
    use ocp_agent_task_store::InMemoryTaskKeyStore;
    use ocp_ipc::{
        desktop_pin::{self, HostDesktopPinPublisher},
        host_bootstrap::TrustedBootstrapProcess,
    };
    use std::{
        path::PathBuf,
        process::Command,
        time::{Duration, Instant},
    };

    /// Only randomly generated disposable QA owner credential/DB is deleted.
    /// Never touches OCP user's active production owner.
    struct DisposableQa {
        owner: String,
        sid: String,
    }
    impl Drop for DisposableQa {
        fn drop(&mut self) {
            agent_desktop_pin::clear_disposable_qa_pin();
            let account = format!("{}:{}", self.sid, self.owner);
            if let Ok(entry) = keyring::v1::Entry::new("ocp-agent-action-review-v1", &account) {
                let _ = entry.delete_credential();
            }
            if let Some(root) = std::env::var_os("LOCALAPPDATA") {
                let db = PathBuf::from(root)
                    .join("Open Companion Platform")
                    .join("action-review-v1")
                    .join(format!("{}.db", self.owner));
                for suffix in ["", "-wal", "-shm"] {
                    let p = if suffix.is_empty() {
                        db.clone()
                    } else {
                        PathBuf::from(format!("{}{}", db.display(), suffix))
                    };
                    let _ = std::fs::remove_file(p);
                }
            }
        }
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "explicit disposable local OS-keyring and real-process mock only"]
    async fn live_cloud_task_to_native_allow_once_receipt_audit_mock_send() {
        assert_eq!(
            std::env::var("OCP_AGENT_NATIVE_APPROVAL_EXPERIMENTAL").as_deref(),
            Ok("1"),
            "must explicitly opt-in for QA"
        );
        let temp = tempfile::tempdir().unwrap();
        let owner = Uuid::new_v4().to_string();
        let runtime = TrustedBootstrapProcess::from_os_process(std::process::id()).unwrap();
        let sid = runtime.owner_sid().to_owned();
        let cleanup = DisposableQa {
            owner: owner.clone(),
            sid: sid.clone(),
        };
        let epoch = Uuid::new_v4();
        let lease = VerifiedTaskLease::after_cloud_verification(
            &owner,
            &sid,
            epoch,
            Duration::from_secs(100),
        )
        .unwrap();
        let mut keys = InMemoryTaskKeyStore::new();
        let mut dispatcher = KernelLeasedTaskDispatcher::open_verified(
            Arc::clone(&lease),
            &owner,
            &sid,
            epoch,
            &temp.path().join("tasks.db"),
            &mut keys,
        )
        .unwrap();
        let task = dispatcher
            .create("QA synthetic mock mail", None, "qa-task")
            .unwrap();
        let task_id = Uuid::parse_str(
            serde_json::to_value(task).unwrap()["taskId"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        let identity = PreviewIdentity {
            lease: Arc::clone(&lease),
            owner: owner.clone(),
            sid: sid.clone(),
            epoch,
        };
        let mut live = PreviewTaskExecutor::from_verified(identity.clone()).unwrap();
        live.dispatcher = Some(dispatcher);

        // Simulate Launcher->Kernel process proof with an ACTUAL OS child,
        // not a synthetic PID or a Task/Renderer-provided identity.
        let pipe = format!("ocp-native-review-{}", Uuid::new_v4().simple());
        let pin_pipe = format!("ocp-agent-desktop-pin-{}", Uuid::new_v4().simple());
        let script = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../packages/ipc/tests/native_approval_client_fixture.cjs"
        );
        let child = Command::new("node")
            .args([script, &pipe, "allow-once"])
            .spawn()
            .unwrap();
        let desktop = TrustedBootstrapProcess::from_os_process(child.id()).unwrap();
        let publisher = HostDesktopPinPublisher::bind(&pin_pipe).unwrap();
        let (sent, proof) = tokio::join!(
            publisher.publish_once(&runtime, &runtime, &desktop, &pipe, Duration::from_secs(5)),
            desktop_pin::receive_once(&pin_pipe, &runtime, &runtime, Duration::from_secs(5)),
        );
        sent.unwrap();
        assert!(agent_desktop_pin::install_disposable_os_verified_qa_pin(
            proof.unwrap(),
            runtime,
        ));

        // Same ProposeAction wire used by verified Cloud Task sessions.
        // There is no approve-action, execute-action or user-grant field.
        let deadline = (Utc::now() + chrono::Duration::minutes(2)).to_rfc3339();
        let body = "synthetic-body-never-written-to-proposal";
        // A real recipient, caller-provided approval and expired request
        // are rejected before any native dialog is queued.
        for invalid in [
            json!({"to":"real@example.com","subject":"Live mock E2E",
                "body":body,"simulationOnly":true}),
            json!({"to":"qa@example.invalid","subject":"Live mock E2E",
                "body":body,"simulationOnly":true,"approved":true}),
            json!({"to":"qa@example.invalid","subject":"Live mock E2E",
                "body":body,"simulationOnly":false}),
        ] {
            let refused = live.process(AgentTaskRequest::ProposeAction {
                task_id,
                capability: "email.send".into(),
                action: "email.send".into(),
                resource: "mailbox:mock-only".into(),
                parameters: invalid,
                reason: "Synthetic QA only".into(),
                idempotency_key: Uuid::new_v4().to_string(),
                expires_at: deadline.clone(),
            });
            assert!(!refused.ok);
        }
        let stale = live.process(AgentTaskRequest::ProposeAction {
            task_id,
            capability: "email.send".into(),
            action: "email.send".into(),
            resource: "mailbox:mock-only".into(),
            parameters: json!({"to":"qa@example.invalid","subject":"Live mock E2E",
                "body":body,"simulationOnly":true}),
            reason: "Synthetic QA only".into(),
            idempotency_key: "expired".into(),
            expires_at: (Utc::now() - chrono::Duration::seconds(1)).to_rfc3339(),
        });
        assert!(!stale.ok);
        let reply = live.process(AgentTaskRequest::ProposeAction {
            task_id,
            capability: "email.send".into(),
            action: "email.send".into(),
            resource: "mailbox:mock-only".into(),
            parameters: json!({"to":"qa@example.invalid","subject":"Live mock E2E",
                "body":body,"simulationOnly":true}),
            reason: "Synthetic QA only".into(),
            idempotency_key: "qa-live-task-1".into(),
            expires_at: deadline.clone(),
        });
        assert!(reply.ok, "verified mock proposal must be accepted");
        let proposal = reply.payload.unwrap();
        assert!(!proposal.to_string().contains(body));
        let id = Uuid::parse_str(proposal["proposalId"].as_str().unwrap()).unwrap();

        let limit = Instant::now() + Duration::from_secs(5);
        let final_status = loop {
            let check = live.process(AgentTaskRequest::GetActionReview { proposal_id: id });
            assert!(check.ok, "read-only Kernel status denied");
            let snapshot = check.payload.unwrap();
            assert_eq!(snapshot["canApproveFromAgentPipe"], false);
            assert_eq!(snapshot["externalDelivery"], false);
            if snapshot["status"] == "succeeded" {
                break snapshot;
            }
            assert!(
                Instant::now() < limit,
                "OS-pinned Native mock consent timeout"
            );
            std::thread::sleep(Duration::from_millis(80));
        };
        assert_eq!(final_status["status"], "succeeded");
        let ledger = open_for_verified_windows_principal(&owner, &sid).unwrap();
        assert_eq!(ledger.status(id).unwrap(), ReviewStatus::Succeeded);
        assert_eq!(
            ledger
                .audit(id)
                .unwrap()
                .iter()
                .map(|a| a.event.as_str())
                .collect::<Vec<_>>(),
            ["proposed", "approved", "claimed", "succeeded"],
        );
        // One mock proposal/session prevents dialog spam and receipt replay.
        let replay = live.process(AgentTaskRequest::ProposeAction {
            task_id,
            capability: "email.send".into(),
            action: "email.send".into(),
            resource: "mailbox:mock-only".into(),
            parameters: json!({"to":"qa@example.invalid","subject":"Live mock E2E",
                "body":body,"simulationOnly":true}),
            reason: "Synthetic QA only".into(),
            idempotency_key: "qa-live-task-2".into(),
            expires_at: deadline,
        });
        assert!(!replay.ok);

        // Simulate preview Kernel restart: all in-memory receipt and one-use
        // capabilities are gone, but owner-bound SQLCipher status is readable.
        drop(live);
        let mut recovered = PreviewTaskExecutor::from_verified(identity).unwrap();
        recovered.dispatcher = Some(
            KernelLeasedTaskDispatcher::open_verified(
                Arc::clone(&lease),
                &owner,
                &sid,
                epoch,
                &temp.path().join("tasks.db"),
                &mut keys,
            )
            .unwrap(),
        );
        let recovered_status =
            recovered.process(AgentTaskRequest::GetActionReview { proposal_id: id });
        assert!(recovered_status.ok);
        let recovery = recovered_status.payload.unwrap();
        assert_eq!(recovery["status"], "succeeded");
        assert_eq!(recovery["canResumeExecutionAfterRestart"], false);
        assert_eq!(recovery["canApproveFromAgentPipe"], false);
        assert_eq!(recovery["sqlcipherAuditSequenceVerified"], true);
        assert_eq!(recovery["sqlcipherAuditEventCount"], 4);
        assert_eq!(recovery["sqlcipherClaimCount"], 1);
        assert_eq!(recovery["sqlcipherEffectCount"], 1);
        // Unknown IDs must not fabricate receipts or approval history.
        assert!(
            !recovered
                .process(AgentTaskRequest::GetActionReview {
                    proposal_id: Uuid::new_v4()
                })
                .ok
        );
        lease.revoke_now();
        assert!(
            !recovered
                .process(AgentTaskRequest::GetActionReview { proposal_id: id })
                .ok
        );
        drop(ledger);
        drop(recovered);
        drop(cleanup);
        let _ = child.wait_with_output();
    }
}
