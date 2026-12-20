//! Sprint 1 Kernel-local Task dispatcher, feature-gated and deny-by-default.
//!
//! Does not accept wire requests or start a listener. An authenticated Cloud
//! proof and verified OS SID must construct the lease BEFORE this service.
//! Live IPC is deliberately not exposed until user consent/revocation E2E.
#![forbid(unsafe_code)]
#![allow(dead_code)]

#[cfg(feature = "agent-scheduler-experimental")]
#[path = "agent_scheduler_host.rs"]
pub(crate) mod scheduler_host;

use crate::agent_task_lease::{TaskLeasePermit, VerifiedTaskLease};
#[cfg(feature = "agent-task-preview")]
use ocp_agent_model_provider::{AgentModelRequest, ModelCapability, OcpModelProvider};
#[cfg(feature = "agent-pack-preview")]
use ocp_agent_pack::{
    catalog::AgentPackCatalog, owner_lock::try_lock_pack_root,
    signed_install::restore_all_signed_packs_disabled, update::recover_all_interrupted_updates,
};
#[cfg(feature = "agent-task-preview")]
use ocp_agent_runtime::OcpAgentEngine;
use ocp_agent_runtime::{
    AgentCommand, AgentError, AgentTask, HostCaller, TaskHistoryEvent, TaskRepository,
};
use ocp_agent_task_store::{AgentTaskResult, EncryptedTaskStore, TaskKeyStore};
use ocp_meeting_notes::{execute_offline_with_store, MeetingNotesResult};
#[cfg(feature = "agent-task-preview")]
use ocp_meeting_notes::{route_prepare, verify_model_quote};
#[cfg(feature = "agent-pack-preview")]
use ocp_package_loader::TrustStore;
#[cfg(feature = "agent-pack-preview")]
use ocp_skill_broker::AuthorizedCall;
#[cfg(feature = "agent-pack-preview")]
use ocp_skill_capability::{CapabilityRequest, ExecutionBackend};
use ocp_skill_registry::SkillRegistry;
#[cfg(feature = "agent-task-preview")]
use sha2::{Digest, Sha256};
#[cfg(feature = "agent-pack-preview")]
use std::collections::BTreeSet;
use std::{path::Path, sync::Arc};
use uuid::Uuid;

/// Identity is supplied by the Kernel, not by Task JSON or caller arguments.
/// Caller cannot switch accounts while retaining the same lease.
pub(crate) struct KernelLeasedTaskDispatcher {
    lease: Arc<VerifiedTaskLease>,
    cloud_user: String,
    sid: String,
    epoch: Uuid,
    caller: HostCaller,
    store: EncryptedTaskStore,
    #[cfg(feature = "agent-scheduler-experimental")]
    db_path: std::path::PathBuf,
}
impl KernelLeasedTaskDispatcher {
    /// Storage is opened only AFTER a lease minted by the independent
    /// Cloud verifier matches owner+SID+epoch.
    pub(crate) fn open_verified(
        lease: Arc<VerifiedTaskLease>,
        cloud_user: &str,
        sid: &str,
        epoch: Uuid,
        db: &Path,
        keys: &mut dyn TaskKeyStore,
    ) -> Result<Self, AgentError> {
        let guard = lease
            .enter(cloud_user, sid, epoch)
            .map_err(|_| AgentError::NotFound)?;
        // This mapping is internal and stable; never use an untrusted
        // profileId, Skill name, Character id or model-generated identity.
        let caller = HostCaller::new(&format!("ocp-cloud-{cloud_user}"))?;
        let store = EncryptedTaskStore::open_profile(db, caller.profile_id(), keys)?;
        if !guard.is_active() {
            return Err(AgentError::NotFound);
        }
        Ok(Self {
            lease,
            cloud_user: cloud_user.to_owned(),
            sid: sid.to_owned(),
            epoch,
            caller,
            store,
            #[cfg(feature = "agent-scheduler-experimental")]
            db_path: db.canonicalize().map_err(|_| AgentError::NotFound)?,
        })
    }

    fn permit(&self) -> Result<TaskLeasePermit, AgentError> {
        let permit = self
            .lease
            .enter(&self.cloud_user, &self.sid, self.epoch)
            .map_err(|_| AgentError::NotFound)?;
        if !permit.is_active() {
            return Err(AgentError::NotFound);
        }
        Ok(permit)
    }

    pub(crate) fn create(
        &mut self,
        goal: &str,
        character: Option<&str>,
        key: &str,
    ) -> Result<AgentTask, AgentError> {
        let _guard = self.permit()?;
        self.store.create(&self.caller, goal, character, key)
    }
    pub(crate) fn command(
        &mut self,
        id: Uuid,
        command: AgentCommand,
        expected_revision: u64,
        key: &str,
    ) -> Result<AgentTask, AgentError> {
        let _guard = self.permit()?;
        self.store
            .transition(&self.caller, id, command, expected_revision, key)
    }
    #[cfg(feature = "agent-delegation-experimental")]
    pub(crate) fn save_delegation(
        &mut self,
        parent_task_id: Uuid,
        bytes: &[u8],
    ) -> Result<(), AgentError> {
        let _guard = self.permit()?;
        self.store
            .save_delegation_snapshot(&self.caller, parent_task_id, bytes)
    }

    #[cfg(feature = "agent-delegation-experimental")]
    pub(crate) fn save_delegation_result(
        &mut self,
        parent_task_id: Uuid,
        child_id: Uuid,
        payload: &[u8],
    ) -> Result<(), AgentError> {
        let _guard = self.permit()?;
        self.store
            .save_delegation_result(&self.caller, parent_task_id, child_id, payload)
    }

    #[cfg(feature = "agent-delegation-experimental")]
    pub(crate) fn commit_delegation_completion(
        &mut self,
        parent_task_id: Uuid,
        child_id: Uuid,
        snapshot: &[u8],
        payload: &[u8],
    ) -> Result<(), AgentError> {
        let _guard = self.permit()?;
        self.store.commit_delegation_completion(
            &self.caller,
            parent_task_id,
            child_id,
            snapshot,
            payload,
        )
    }

    #[cfg(feature = "agent-delegation-experimental")]
    pub(crate) fn load_delegation_result(
        &self,
        parent_task_id: Uuid,
        child_id: Uuid,
    ) -> Result<Option<Vec<u8>>, AgentError> {
        let _guard = self.permit()?;
        self.store
            .load_delegation_result(&self.caller, parent_task_id, child_id)
    }

    #[cfg(feature = "agent-delegation-experimental")]
    pub(crate) fn load_delegation(
        &self,
        parent_task_id: Uuid,
    ) -> Result<Option<Vec<u8>>, AgentError> {
        let _guard = self.permit()?;
        self.store
            .load_delegation_snapshot(&self.caller, parent_task_id)
    }

    pub(crate) fn state(&self, id: Uuid) -> Result<AgentTask, AgentError> {
        let _guard = self.permit()?;
        self.store.get(&self.caller, id)
    }
    pub(crate) fn history(&self, id: Uuid) -> Result<Vec<TaskHistoryEvent>, AgentError> {
        let _guard = self.permit()?;
        self.store.history(&self.caller, id)
    }
    pub(crate) fn result(&self, id: Uuid) -> Result<Option<AgentTaskResult>, AgentError> {
        let _guard = self.permit()?;
        self.store.get_result(&self.caller, id)
    }

    /// The entire deterministic work cycle retains the same permit through
    /// its SQLCipher COMMIT. Revocation waits for that permit to drop BEFORE
    /// successful ACK, so no effects can continue after the ACK.
    pub(crate) fn prepare_meeting_notes(
        &mut self,
        registry: &SkillRegistry,
        skill_root: &Path,
        request: &str,
        notes: &str,
        key: &str,
    ) -> Result<(AgentTask, MeetingNotesResult), AgentError> {
        let _guard = self.permit()?;
        execute_offline_with_store(
            registry,
            skill_root,
            &mut self.store,
            &self.caller,
            request,
            notes,
            key,
        )
    }

    /// Read signed installed Agent Packs under the existing revocable Task
    /// Lease. The returned catalog is disabled after every restart; this
    /// method cannot authorize execution or mint a Capability Broker permit.
    /// The Owner process must supply its pinned, verified TrustStore and
    /// protected install root. Never accepts a Store/renderer-supplied key.
    #[cfg(feature = "agent-pack-preview")]
    pub(crate) fn read_verified_pack_catalog(
        &self,
        install_root: &Path,
        trust: &TrustStore,
    ) -> Result<(AgentPackCatalog, Vec<String>), AgentError> {
        let guard = self.permit()?;
        let _lock = try_lock_pack_root(install_root).map_err(|_| AgentError::NotFound)?;
        let disconnected = BTreeSet::new();
        recover_all_interrupted_updates(install_root, trust, &disconnected)
            .map_err(|_| AgentError::NotFound)?;
        let mut catalog = AgentPackCatalog::default();
        let ids =
            restore_all_signed_packs_disabled(&mut catalog, install_root, trust, &disconnected)
                .map_err(|_| AgentError::NotFound)?;
        if !guard.is_active()
            || ids
                .iter()
                .any(|id| catalog.routing_enabled(id) || catalog.execution_enabled(id))
        {
            return Err(AgentError::NotFound);
        }
        Ok((catalog, ids))
    }

    /// Sprint 5 Developer preview: reuse the existing verified Task Lease and
    /// SQLCipher-backed deterministic work path for an enabled Pack Skill.
    /// A Pack's routing preference is not a Capability Broker grant.
    /// This is compiled only with `agent-pack-preview`; no IPC verb is added.
    #[cfg(feature = "agent-pack-preview")]
    pub(crate) fn prepare_pack_meeting_notes(
        &mut self,
        packs: &AgentPackCatalog,
        pack_id: &str,
        request: &str,
        notes: &str,
        key: &str,
        authorization: AuthorizedCall,
    ) -> Result<(AgentTask, MeetingNotesResult), AgentError> {
        let _guard = self.permit()?;
        if authorization.skill_id() != "meeting-notes"
            || authorization.request()
                != &(CapabilityRequest::Execute {
                    backend: ExecutionBackend::PromptOnly,
                })
        {
            return Err(AgentError::NotFound);
        }
        if !packs.routing_enabled(pack_id) || !packs.contains_skill(pack_id, "meeting-notes") {
            return Err(AgentError::NotFound);
        }
        let entry = packs
            .registry()
            .get("meeting-notes")
            .filter(|skill| skill.enabled)
            .ok_or(AgentError::NotFound)?;
        self.prepare_meeting_notes(packs.registry(), &entry.metadata.root, request, notes, key)
    }

    /// Explicit model-required branch: the model can contribute only a literal
    /// quote present in the submitted notes; it cannot write arbitrary Task
    /// fields, invent owners/dates or obtain tool capabilities.
    ///
    /// The same revocable permit spans model inference and SQLCipher commit.
    /// A logout/revoke during inference prevents any completed checkpoint.
    #[cfg(feature = "agent-task-preview")]
    pub(crate) fn prepare_meeting_notes_with_model(
        &mut self,
        registry: &SkillRegistry,
        root: &Path,
        notes: &str,
        key: &str,
        model: &mut dyn OcpModelProvider,
    ) -> Result<(AgentTask, MeetingNotesResult, bool), AgentError> {
        let guard = self.permit()?;
        let prepared = {
            let mut engine = OcpAgentEngine::new(&mut self.store);
            route_prepare(
                registry,
                root,
                &mut engine,
                &self.caller,
                "prepare meeting notes",
                notes,
                key,
            )?
        };
        let request = AgentModelRequest {
            task_id: prepared.task.task_id,
            correlation_id: Uuid::new_v4(),
            capability: ModelCapability::Summarize,
            input: notes,
            max_output_tokens: 192,
            request_cloud: false, // LOCAL ONLY: no silent model cloud fallback
        };
        let model_output = model
            .generate(&request)
            .map_err(|_| AgentError::InvalidInput("local model unavailable or refused".into()))?;
        if model_output.task_id != prepared.task.task_id {
            return Err(AgentError::NotFound);
        }
        // A real local model can hallucinate. Never persist unsupported
        // content. Fallback is the same deterministic tagged-facts output,
        // with an explicit applied=false result for the Presenter.
        let quote = verify_model_quote(notes, &model_output.text).ok();
        if !guard.is_active() {
            return Err(AgentError::NotFound);
        }
        let mut result = prepared.notes;
        if let Some(quote) = &quote {
            if !result.summary.contains(quote) {
                result.summary.push(quote.clone());
            }
        }
        let source = format!("{:x}", Sha256::digest(notes.as_bytes()));
        let durable = AgentTaskResult {
            schema: "ocp.agent-result/1".into(),
            skill_id: "meeting-notes".into(),
            skill_version: prepared.skill_version,
            source_sha256: source,
            output: serde_json::to_value(&result).map_err(|_| AgentError::NotFound)?,
        };
        let completed = self.store.complete_with_result(
            &self.caller,
            prepared.task.task_id,
            prepared.task.revision,
            &format!("{key}:complete"),
            &durable,
        )?;
        Ok((completed, result, quote.is_some()))
    }

    /// All persisted Task state is keyed by one OS and Cloud account.
    /// No Task write/execute occurs on open unless explicitly invoked above.
    pub(crate) fn recover_after_reconnect(&mut self) -> Result<usize, AgentError> {
        let _guard = self.permit()?;
        self.store.recover_interrupted()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread, time::Duration};

    const OWNER: &str = "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10";
    const OTHER: &str = "0a229015-6a5d-7f31-8d5f-b3904c3b6b10";
    const SID: &str = "S-1-5-21-800";

    fn verified() -> (Arc<VerifiedTaskLease>, Uuid) {
        let epoch = Uuid::new_v4();
        (
            VerifiedTaskLease::after_cloud_verification(OWNER, SID, epoch, Duration::from_secs(25))
                .unwrap(),
            epoch,
        )
    }

    #[test]
    fn open_fails_closed_for_wrong_account_sid_or_recycled_epoch_without_disk_creation() {
        let (lease, epoch) = verified();
        let dir = tempfile::tempdir().unwrap();
        let mut keys = ocp_agent_task_store::InMemoryTaskKeyStore::new();
        let db = dir.path().join("private.db");
        for (owner, sid, generation) in [
            (OTHER, SID, epoch),
            (OWNER, "S-1-5-21-OTHER", epoch),
            (OWNER, SID, Uuid::new_v4()),
        ] {
            assert!(KernelLeasedTaskDispatcher::open_verified(
                Arc::clone(&lease),
                owner,
                sid,
                generation,
                &db,
                &mut keys,
            )
            .is_err());
        }
        assert!(
            !db.exists(),
            "failed Cloud/SID proof MUST NOT touch disk or key store"
        );
    }

    #[test]
    fn live_lease_guards_create_commands_history_and_reconnect() {
        let (lease, epoch) = verified();
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("private.db");
        let mut keys = ocp_agent_task_store::InMemoryTaskKeyStore::new();
        let mut ops = KernelLeasedTaskDispatcher::open_verified(
            Arc::clone(&lease),
            OWNER,
            SID,
            epoch,
            &db,
            &mut keys,
        )
        .unwrap();
        let t = ops.create("Test only", None, "new").unwrap();
        assert_eq!(ops.history(t.task_id).unwrap().len(), 1);
        let run = ops.command(t.task_id, AgentCommand::Run, 0, "run").unwrap();
        assert_eq!(run.revision, 1);
        assert_eq!(ops.state(t.task_id).unwrap().revision, 1);
        drop(ops);
        let mut reopened = KernelLeasedTaskDispatcher::open_verified(
            Arc::clone(&lease),
            OWNER,
            SID,
            epoch,
            &db,
            &mut keys,
        )
        .unwrap();
        assert_eq!(reopened.recover_after_reconnect().unwrap(), 1);
        assert_eq!(reopened.state(t.task_id).unwrap().revision, 2);
        assert!(reopened
            .command(t.task_id, AgentCommand::Resume, 2, "resume")
            .is_ok());
        let (tx, rx) = mpsc::channel();
        let revoker = Arc::clone(&lease);
        let worker = thread::spawn(move || {
            tx.send(()).unwrap();
            revoker.revoke_and_drain(Duration::from_secs(3))
        });
        rx.recv().unwrap();
        assert!(worker.join().unwrap().is_ok());
        assert!(reopened.create("illegal", None, "later").is_err());
        assert!(reopened.state(t.task_id).is_err());
        assert!(reopened.history(t.task_id).is_err());
        assert!(reopened.result(t.task_id).is_err());
        assert!(reopened
            .command(t.task_id, AgentCommand::Cancel, 3, "later")
            .is_err());
    }

    #[cfg(feature = "agent-task-preview")]
    struct ExactQuoteModel(&'static str);
    #[cfg(feature = "agent-task-preview")]
    impl OcpModelProvider for ExactQuoteModel {
        fn generate(
            &mut self,
            request: &AgentModelRequest<'_>,
        ) -> Result<
            ocp_agent_model_provider::AgentModelResult,
            ocp_agent_model_provider::AgentModelError,
        > {
            assert!(!request.request_cloud);
            assert!(matches!(request.capability, ModelCapability::Summarize));
            Ok(ocp_agent_model_provider::AgentModelResult {
                task_id: request.task_id,
                text: self.0.to_owned(),
                provider_id: "local-reference".into(),
                fallback_depth: 0,
            })
        }
    }
    /// Physical local-only Agent model slice: talks to an actual Ollama
    /// process, never Cloud, never tools. Opt-in with explicit named model.
    #[cfg(feature = "agent-task-preview")]
    #[test]
    #[ignore = "requires locally running Ollama with qwen3.5:2b"]
    fn live_local_ollama_model_is_called_from_leased_agent_task() {
        use ocp_agent_model_provider::RouterModelProvider;
        use ocp_event_bus::InProcessBus;
        use ocp_llm_router::{
            providers::ollama::OllamaAdapter,
            types::{Capability, CostClass},
            InMemoryConsentStore, InMemoryCredentialStore, Router,
        };
        let (lease, epoch) = verified();
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("model-encrypted.db");
        let mut keys = ocp_agent_task_store::InMemoryTaskKeyStore::new();
        let mut dispatch = KernelLeasedTaskDispatcher::open_verified(
            Arc::clone(&lease),
            OWNER,
            SID,
            epoch,
            &db,
            &mut keys,
        )
        .unwrap();
        let skill_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../packages/meeting-notes/assets/meeting-notes");
        let mut registry = SkillRegistry::new();
        registry.install(&skill_root).unwrap();
        registry.set_enabled("meeting-notes", true).unwrap();
        let mut router = Router::new(
            InProcessBus::new(),
            Box::new(InMemoryConsentStore::new()),
            Box::new(InMemoryCredentialStore::new()),
        );
        router.register_provider(Box::new(OllamaAdapter::new(
            "qa-local-ollama",
            "http://127.0.0.1:11434",
            "qwen3.5:2b",
            Duration::from_secs(25),
        )));
        router.register_chain(Capability::Chat, CostClass::Metered, &["qa-local-ollama"]);
        struct QATrace(RouterModelProvider);
        impl OcpModelProvider for QATrace {
            fn generate(
                &mut self,
                req: &AgentModelRequest<'_>,
            ) -> Result<
                ocp_agent_model_provider::AgentModelResult,
                ocp_agent_model_provider::AgentModelError,
            > {
                let out = self.0.generate(req)?;
                // Synthetic QA source only, never production content or token.
                eprintln!("OLLM_SYNTHETIC_MODEL_RESPONSE_RECEIVED=TRUE");
                Ok(out)
            }
        }
        let mut provider = QATrace(RouterModelProvider::local_only(router));
        let notes = "Summary: Factory safety briefing\nAction: Check machine guards";
        let (task, result, model_applied) = dispatch
            .prepare_meeting_notes_with_model(
                &registry,
                &skill_root,
                notes,
                "live-ollama-qa",
                &mut provider,
            )
            .expect("Local Ollama must return a source-supported exact quote");
        assert_eq!(task.status, ocp_agent_runtime::TaskStatus::Completed);
        assert!(result.summary.iter().all(|item| notes.contains(item)));
        eprintln!("SPRINT1_OLLAMA_EVIDENCE_APPLIED={}", model_applied);
        assert!(dispatch.result(task.task_id).unwrap().is_some());
        eprintln!("SPRINT1_REAL_OLLAMA_LEASED_MODEL_TASK=PASS");
    }

    #[cfg(feature = "agent-task-preview")]
    #[test]
    fn model_required_task_persists_only_evidence_bound_exact_quote() {
        let (lease, epoch) = verified();
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("private.db");
        let mut keys = ocp_agent_task_store::InMemoryTaskKeyStore::new();
        let mut ops = KernelLeasedTaskDispatcher::open_verified(
            Arc::clone(&lease),
            OWNER,
            SID,
            epoch,
            &db,
            &mut keys,
        )
        .unwrap();
        let mut registry = SkillRegistry::new();
        let skill_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../packages/meeting-notes/assets/meeting-notes");
        registry.install(&skill_root).unwrap();
        registry.set_enabled("meeting-notes", true).unwrap();
        let notes = "Summary: Safety incident review\nAction: Inspect machine guard";
        let (task, result, model_applied) = ops
            .prepare_meeting_notes_with_model(
                &registry,
                &skill_root,
                notes,
                "with-model",
                &mut ExactQuoteModel("Inspect machine guard"),
            )
            .unwrap();
        assert_eq!(task.status, ocp_agent_runtime::TaskStatus::Completed);
        assert!(model_applied);
        assert!(result.summary.iter().any(|s| s == "Inspect machine guard"));
        assert!(result.action_items[0].owner.is_none());
        assert!(result.action_items[0].due_date.is_none());
        assert_eq!(
            ops.result(task.task_id)
                .unwrap()
                .unwrap()
                .source_sha256
                .len(),
            64
        );
        assert_eq!(ops.history(task.task_id).unwrap().len(), 3);
        drop(ops);
        let again = KernelLeasedTaskDispatcher::open_verified(
            Arc::clone(&lease),
            OWNER,
            SID,
            epoch,
            &db,
            &mut keys,
        )
        .unwrap();
        assert_eq!(
            again.result(task.task_id).unwrap().unwrap().output["schema"],
            "ocp.meeting-notes/1"
        );
        let mut again = again;
        let (fallback_task, fallback_notes, applied) = again
            .prepare_meeting_notes_with_model(
                &registry,
                &skill_root,
                notes,
                "invented",
                &mut ExactQuoteModel("Alice approved next Tuesday"),
            )
            .unwrap();
        assert!(!applied, "invented model statement must never reach output");
        assert_eq!(
            fallback_task.status,
            ocp_agent_runtime::TaskStatus::Completed
        );
        assert!(!fallback_notes.summary.iter().any(|s| s.contains("Alice")));
        assert!(again.result(fallback_task.task_id).unwrap().is_some());
        lease.revoke_and_drain(Duration::from_secs(3)).unwrap();
        assert!(again.result(task.task_id).is_err());
        assert!(again
            .prepare_meeting_notes_with_model(
                &registry,
                &skill_root,
                notes,
                "logout",
                &mut ExactQuoteModel("Inspect machine guard")
            )
            .is_err());
    }

    #[test]
    fn revoked_lease_never_reads_or_writes_encrypted_meeting_notes() {
        let (lease, epoch) = verified();
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("private.db");
        let mut keys = ocp_agent_task_store::InMemoryTaskKeyStore::new();
        let mut ops = KernelLeasedTaskDispatcher::open_verified(
            Arc::clone(&lease),
            OWNER,
            SID,
            epoch,
            &db,
            &mut keys,
        )
        .unwrap();
        let mut reg = SkillRegistry::new();
        let skill_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../packages/meeting-notes/assets/meeting-notes");
        reg.install(&skill_root).unwrap();
        reg.set_enabled("meeting-notes", true).unwrap();
        let (task, notes) = ops
            .prepare_meeting_notes(
                &reg,
                &skill_root,
                "prepare meeting notes",
                "Summary: Explicit fact only\nAction: Test factory safety",
                "run-1",
            )
            .unwrap();
        assert_eq!(task.status, ocp_agent_runtime::TaskStatus::Completed);
        assert_eq!(notes.action_items[0].owner, None);
        assert!(ops.result(task.task_id).unwrap().is_some());
        assert_eq!(ops.history(task.task_id).unwrap().len(), 3);
        lease.revoke_and_drain(Duration::from_secs(3)).unwrap();
        assert!(ops.result(task.task_id).is_err());
        assert!(ops
            .prepare_meeting_notes(
                &reg,
                &skill_root,
                "prepare meeting notes",
                "Summary: New task after logout",
                "run-2",
            )
            .is_err());
        assert!(ops.history(task.task_id).is_err());
        // Encrypted records survive logout for authorized future sessions;
        // revoked connection cannot read and does not delete user data.
    }

    #[cfg(feature = "agent-pack-preview")]
    #[test]
    fn s5_pack_meeting_notes_runs_only_with_enabled_pack_and_verified_lease() {
        use ocp_agent_pack::{catalog::AgentPackCatalog, AgentPackManifest};
        use std::collections::{BTreeMap, BTreeSet};
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/skills/essentials/meeting-notes");
        let manifest = AgentPackManifest::parse(
            r#"{"schema":"ocp.agent-pack/1","packId":"office-pack",
            "version":"0.1.0","skills":["meeting-notes"]}"#,
        )
        .unwrap();
        // A routing toggle alone cannot authorize a Pack execution. Obtain
        // and consume a one-shot permit from the existing Capability Broker.
        use ocp_skill_broker::{BrokerDecision, CapabilityBroker, ConsentChoice};
        let source = std::fs::read_to_string(root.join("ocp.skill.json")).unwrap();
        let policy =
            ocp_skill_capability::CapabilityManifest::parse(&source, "meeting-notes").unwrap();
        let mut broker = CapabilityBroker::new();
        broker.register_manifest(policy).unwrap();
        let mut authorize = || {
            let request = CapabilityRequest::Execute {
                backend: ExecutionBackend::PromptOnly,
            };
            let decision = broker.authorize("meeting-notes", request);
            let permit = match decision {
                BrokerDecision::Allowed(permit) => permit,
                BrokerDecision::ConsentRequired(prompt) => {
                    match broker.resolve_consent(prompt.id(), ConsentChoice::AllowOnce) {
                        BrokerDecision::Allowed(permit) => permit,
                        _ => panic!("test broker denied consent"),
                    }
                }
                _ => panic!("test broker denied execution"),
            };
            broker.consume_permit(permit).unwrap()
        };
        let sources = BTreeMap::from([("meeting-notes".into(), root)]);
        let mut packs = AgentPackCatalog::default();
        packs
            .install_disabled(&manifest, &sources, &BTreeSet::new())
            .unwrap();
        let (lease, epoch) = verified();
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("pack-tasks.db");
        let mut keys = ocp_agent_task_store::InMemoryTaskKeyStore::new();
        let mut task = KernelLeasedTaskDispatcher::open_verified(
            Arc::clone(&lease),
            OWNER,
            SID,
            epoch,
            &db,
            &mut keys,
        )
        .unwrap();
        let raw = "Summary: Inspect emergency exits\nAction: Check fire doors";
        assert!(task
            .prepare_pack_meeting_notes(
                &packs,
                "office-pack",
                "prepare meeting notes",
                raw,
                "disabled",
                authorize(),
            )
            .is_err());
        packs.set_routing_enabled("office-pack", true).unwrap();
        assert!(!packs.execution_enabled("office-pack"));
        let (created, result) = task
            .prepare_pack_meeting_notes(
                &packs,
                "office-pack",
                "prepare meeting notes",
                raw,
                "pack-run",
                authorize(),
            )
            .unwrap();
        assert_eq!(created.status, ocp_agent_runtime::TaskStatus::Completed);
        assert!(!result.summary.is_empty());
        assert!(task.result(created.task_id).unwrap().is_some());
        packs.set_routing_enabled("office-pack", false).unwrap();
        assert!(task
            .prepare_pack_meeting_notes(
                &packs,
                "office-pack",
                "prepare meeting notes",
                raw,
                "after-disable",
                authorize(),
            )
            .is_err());
        lease.revoke_and_drain(Duration::from_secs(3)).unwrap();
        assert!(task
            .prepare_pack_meeting_notes(
                &packs,
                "office-pack",
                "prepare meeting notes",
                raw,
                "after-revoke",
                authorize(),
            )
            .is_err());
    }
}
