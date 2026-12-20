//! S1.1C: opt-in, *internal* Kernel/SQLCipher Task bridge.
//!
//! Disabled by default and not connected to the production IPC dispatcher.
//! An authenticated host-session verification step must be wired before
//! enabling this for user profiles; never create a session from model/Soul/
//! Skill/user-request payloads. No agent worker/model/tools start on idle.
#![forbid(unsafe_code)]

use crate::agent_account_authority::{LiveHostAccountAuthority, TrustedOcpCloudAccountAuthority};
use crate::agent_session_contract::{
    AgentHostSessionRegistry, HostProfileDirectory, HostSessionTicket, TransportVerifiedPeer,
};
use ocp_agent_runtime::{
    AgentCommand, AgentError, AgentTask, CreateTaskInput, HostCaller, OcpAgentEngine,
    TaskCommandInput, TaskHistoryEvent,
};
use ocp_agent_task_store::{EncryptedTaskStore, TaskKeyStore};
use std::path::Path;
use uuid::Uuid;

pub(crate) struct VerifiedKernelProfile {
    pub(crate) caller: HostCaller,
}
impl VerifiedKernelProfile {
    /// Security precondition: caller has been verified by the *trusted Kernel
    /// host session*. This method does not authenticate a raw IPC client.
    /// No production caller is wired until that boundary is reviewed.
    pub(crate) fn after_host_authentication(profile_id: &str) -> Result<Self, AgentError> {
        Ok(Self {
            caller: HostCaller::new(profile_id)?,
        })
    }
}

/// Explicit bundle ensures the Session, OS Peer and trusted account
/// provider are supplied together, rather than as unrelated Task arguments.
pub(crate) struct CloudTaskAuthorization<'a, P: TrustedOcpCloudAccountAuthority> {
    authority: &'a mut LiveHostAccountAuthority,
    registry: &'a AgentHostSessionRegistry,
    ticket: &'a HostSessionTicket,
    peer: &'a TransportVerifiedPeer,
    provider: &'a P,
}
impl<'a, P: TrustedOcpCloudAccountAuthority> CloudTaskAuthorization<'a, P> {
    pub(crate) fn new(
        authority: &'a mut LiveHostAccountAuthority,
        registry: &'a AgentHostSessionRegistry,
        ticket: &'a HostSessionTicket,
        peer: &'a TransportVerifiedPeer,
        provider: &'a P,
    ) -> Self {
        Self {
            authority,
            registry,
            ticket,
            peer,
            provider,
        }
    }
    fn verify(&mut self) -> Result<VerifiedKernelProfile, AgentError> {
        self.authority
            .authorize(self.registry, self.ticket, self.peer, self.provider)
    }
}

#[derive(Default)]
pub(crate) struct KernelAgentTaskBoot {
    active: Option<(HostCaller, OcpAgentEngine<EncryptedTaskStore>)>,
    bound_session: Option<Uuid>,
}
impl KernelAgentTaskBoot {
    /// Merely constructing this object must not read a key, touch disk,
    /// spawn threads or load a model. Explicit activation is required.
    pub(crate) fn disabled() -> Self {
        Self::default()
    }

    /// Bridge into the existing encrypted Task Repository after the trusted
    /// Kernel host has supplied a verified profile identity.
    /// Recover interrupted tasks *without dispatching any pending effects*.
    pub(crate) fn attach_verified(
        &mut self,
        session: VerifiedKernelProfile,
        path: &Path,
        keys: &mut dyn TaskKeyStore,
    ) -> Result<usize, AgentError> {
        if self.active.is_some() {
            return Err(AgentError::Backend(
                "Agent Task profile already attached".into(),
            ));
        }
        let mut store = EncryptedTaskStore::open_profile(path, session.caller.profile_id(), keys)?;
        let recovered = store.recover_interrupted()?;
        self.active = Some((session.caller, OcpAgentEngine::new(store)));
        Ok(recovered)
    }

    /// Test-only: require a ticket issued for an OS peer/profile mapping.
    /// Every later request must independently validate the same connection.
    pub(crate) fn attach_for_session(
        &mut self,
        registry: &AgentHostSessionRegistry,
        ticket: &HostSessionTicket,
        peer: &TransportVerifiedPeer,
        path: &Path,
        keys: &mut dyn TaskKeyStore,
    ) -> Result<usize, AgentError> {
        let verified = registry.authorize(ticket, peer)?;
        let recovered = self.attach_verified(verified, path, keys)?;
        self.bound_session = Some(ticket.id());
        Ok(recovered)
    }

    fn session_caller_matches(
        &self,
        registry: &AgentHostSessionRegistry,
        ticket: &HostSessionTicket,
        peer: &TransportVerifiedPeer,
    ) -> Result<(), AgentError> {
        if self.bound_session != Some(ticket.id()) {
            return Err(AgentError::NotFound);
        }
        let verified = registry.authorize(ticket, peer)?;
        match self.active.as_ref() {
            Some((active_caller, _)) if active_caller == &verified.caller => Ok(()),
            _ => Err(AgentError::NotFound),
        }
    }

    pub(crate) fn create_for_session(
        &mut self,
        registry: &AgentHostSessionRegistry,
        ticket: &HostSessionTicket,
        peer: &TransportVerifiedPeer,
        input: CreateTaskInput,
    ) -> Result<AgentTask, AgentError> {
        self.session_caller_matches(registry, ticket, peer)?;
        self.create_from_wire(input)
    }

    pub(crate) fn command_for_session(
        &mut self,
        registry: &AgentHostSessionRegistry,
        ticket: &HostSessionTicket,
        peer: &TransportVerifiedPeer,
        input: TaskCommandInput,
    ) -> Result<AgentTask, AgentError> {
        self.session_caller_matches(registry, ticket, peer)?;
        self.command_from_wire(input)
    }

    pub(crate) fn get_for_session(
        &self,
        registry: &AgentHostSessionRegistry,
        ticket: &HostSessionTicket,
        peer: &TransportVerifiedPeer,
        task_id: Uuid,
    ) -> Result<AgentTask, AgentError> {
        self.session_caller_matches(registry, ticket, peer)?;
        self.task(task_id)
    }

    /// Same security boundary as Task read: history is sensitive profile data
    /// and must not bypass the authenticated connection, ticket or SID.
    pub(crate) fn get_history_for_session(
        &self,
        registry: &AgentHostSessionRegistry,
        ticket: &HostSessionTicket,
        peer: &TransportVerifiedPeer,
        task_id: Uuid,
    ) -> Result<Vec<TaskHistoryEvent>, AgentError> {
        self.session_caller_matches(registry, ticket, peer)?;
        self.history(task_id)
    }

    /// S1.1H: host-owned authoritative login mapping. Never attach a DB
    /// merely because the request contains an OS SID or profile string.
    pub(crate) fn attach_from_directory(
        &mut self,
        registry: &AgentHostSessionRegistry,
        ticket: &HostSessionTicket,
        peer: &TransportVerifiedPeer,
        directory: &HostProfileDirectory,
        path: &Path,
        keys: &mut dyn TaskKeyStore,
    ) -> Result<usize, AgentError> {
        let verified = registry.authorize_with_directory(ticket, peer, directory)?;
        let recovered = self.attach_verified(verified, path, keys)?;
        self.bound_session = Some(ticket.id());
        Ok(recovered)
    }

    fn session_caller_matches_directory(
        &self,
        registry: &AgentHostSessionRegistry,
        ticket: &HostSessionTicket,
        peer: &TransportVerifiedPeer,
        directory: &HostProfileDirectory,
    ) -> Result<(), AgentError> {
        if self.bound_session != Some(ticket.id()) {
            return Err(AgentError::NotFound);
        }
        let verified = registry.authorize_with_directory(ticket, peer, directory)?;
        match self.active.as_ref() {
            Some((caller, _)) if caller == &verified.caller => Ok(()),
            _ => Err(AgentError::NotFound),
        }
    }

    pub(crate) fn create_with_host_authority(
        &mut self,
        registry: &AgentHostSessionRegistry,
        ticket: &HostSessionTicket,
        peer: &TransportVerifiedPeer,
        directory: &HostProfileDirectory,
        input: CreateTaskInput,
    ) -> Result<AgentTask, AgentError> {
        self.session_caller_matches_directory(registry, ticket, peer, directory)?;
        self.create_from_wire(input)
    }

    pub(crate) fn command_with_host_authority(
        &mut self,
        registry: &AgentHostSessionRegistry,
        ticket: &HostSessionTicket,
        peer: &TransportVerifiedPeer,
        directory: &HostProfileDirectory,
        input: TaskCommandInput,
    ) -> Result<AgentTask, AgentError> {
        self.session_caller_matches_directory(registry, ticket, peer, directory)?;
        self.command_from_wire(input)
    }

    pub(crate) fn get_with_host_authority(
        &self,
        registry: &AgentHostSessionRegistry,
        ticket: &HostSessionTicket,
        peer: &TransportVerifiedPeer,
        directory: &HostProfileDirectory,
        task_id: Uuid,
    ) -> Result<AgentTask, AgentError> {
        self.session_caller_matches_directory(registry, ticket, peer, directory)?;
        self.task(task_id)
    }

    pub(crate) fn get_history_with_host_authority(
        &self,
        registry: &AgentHostSessionRegistry,
        ticket: &HostSessionTicket,
        peer: &TransportVerifiedPeer,
        directory: &HostProfileDirectory,
        task_id: Uuid,
    ) -> Result<Vec<TaskHistoryEvent>, AgentError> {
        self.session_caller_matches_directory(registry, ticket, peer, directory)?;
        self.history(task_id)
    }

    /// Every request re-verifies the Cloud account through the Host
    /// Authorization Context; UI snapshots/events are never trusted input.
    pub(crate) fn attach_from_cloud_authority(
        &mut self,
        access: &mut CloudTaskAuthorization<'_, impl TrustedOcpCloudAccountAuthority>,
        path: &Path,
        keys: &mut dyn TaskKeyStore,
    ) -> Result<usize, AgentError> {
        let verified = access.verify()?;
        let recovered = self.attach_verified(verified, path, keys)?;
        self.bound_session = Some(access.ticket.id());
        Ok(recovered)
    }

    fn verify_live_cloud_task_access(
        &self,
        access: &mut CloudTaskAuthorization<'_, impl TrustedOcpCloudAccountAuthority>,
    ) -> Result<(), AgentError> {
        if self.bound_session != Some(access.ticket.id()) {
            return Err(AgentError::NotFound);
        }
        let verified = access.verify()?;
        match self.active.as_ref() {
            Some((caller, _)) if *caller == verified.caller => Ok(()),
            _ => Err(AgentError::NotFound),
        }
    }

    pub(crate) fn create_with_cloud_authority(
        &mut self,
        access: &mut CloudTaskAuthorization<'_, impl TrustedOcpCloudAccountAuthority>,
        input: CreateTaskInput,
    ) -> Result<AgentTask, AgentError> {
        self.verify_live_cloud_task_access(access)?;
        self.create_from_wire(input)
    }

    pub(crate) fn command_with_cloud_authority(
        &mut self,
        access: &mut CloudTaskAuthorization<'_, impl TrustedOcpCloudAccountAuthority>,
        input: TaskCommandInput,
    ) -> Result<AgentTask, AgentError> {
        self.verify_live_cloud_task_access(access)?;
        self.command_from_wire(input)
    }

    pub(crate) fn get_with_cloud_authority(
        &self,
        access: &mut CloudTaskAuthorization<'_, impl TrustedOcpCloudAccountAuthority>,
        task_id: Uuid,
    ) -> Result<AgentTask, AgentError> {
        self.verify_live_cloud_task_access(access)?;
        self.task(task_id)
    }

    /// Every history request rechecks live verified Cloud principal, just like
    /// create/get/command. Snapshot claims and model output never grant access.
    pub(crate) fn get_history_with_cloud_authority(
        &self,
        access: &mut CloudTaskAuthorization<'_, impl TrustedOcpCloudAccountAuthority>,
        task_id: Uuid,
    ) -> Result<Vec<TaskHistoryEvent>, AgentError> {
        self.verify_live_cloud_task_access(access)?;
        self.history(task_id)
    }

    pub(crate) fn create_task(
        &mut self,
        goal: &str,
        character: Option<&str>,
        key: &str,
    ) -> Result<AgentTask, AgentError> {
        let (caller, engine) = self
            .active
            .as_mut()
            .ok_or_else(|| AgentError::Backend("Agent Task bridge disabled".into()))?;
        engine.create_task(caller, goal, character, key)
    }

    pub(crate) fn command(
        &mut self,
        task_id: Uuid,
        command: AgentCommand,
        revision: u64,
        key: &str,
    ) -> Result<AgentTask, AgentError> {
        let (caller, engine) = self
            .active
            .as_mut()
            .ok_or_else(|| AgentError::Backend("Agent Task bridge disabled".into()))?;
        engine.command(caller, task_id, command, revision, key)
    }

    /// Accept a restricted, owner-free request shape. An authenticated
    /// host binding, not the request JSON, supplies the profile identity.
    pub(crate) fn create_from_wire(
        &mut self,
        input: CreateTaskInput,
    ) -> Result<AgentTask, AgentError> {
        self.create_task(
            &input.goal,
            input.presentation_character_id.as_deref(),
            &input.idempotency_key,
        )
    }

    pub(crate) fn command_from_wire(
        &mut self,
        input: TaskCommandInput,
    ) -> Result<AgentTask, AgentError> {
        self.command(
            input.task_id,
            input.command,
            input.expected_revision,
            &input.idempotency_key,
        )
    }

    pub(crate) fn task(&self, id: Uuid) -> Result<AgentTask, AgentError> {
        let (caller, engine) = self
            .active
            .as_ref()
            .ok_or_else(|| AgentError::Backend("Agent Task bridge disabled".into()))?;
        engine.get_state(caller, id)
    }

    pub(crate) fn history(&self, id: Uuid) -> Result<Vec<TaskHistoryEvent>, AgentError> {
        let (caller, engine) = self
            .active
            .as_ref()
            .ok_or_else(|| AgentError::Backend("Agent Task bridge disabled".into()))?;
        engine.get_history(caller, id)
    }

    pub(crate) fn detach(&mut self) {
        self.active = None;
        self.bound_session = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ocp_agent_runtime::TaskStatus;
    use ocp_agent_task_store::InMemoryTaskKeyStore;

    #[test]
    fn s11h_logout_and_account_switch_block_loaded_task_even_before_disconnect() {
        use serde_json::json;
        use std::time::Duration;
        let sid = "S-1-5-21-444";
        let peer = TransportVerifiedPeer::simulated_after_handshake(sid).unwrap();
        let mut directory = HostProfileDirectory::new();
        directory
            .on_verified_login(sid, "ocp-account-A", "profile-A")
            .unwrap();
        let mut sessions = AgentHostSessionRegistry::new();
        let ticket = sessions
            .issue_for_directory(&peer, &directory, Duration::from_secs(60))
            .unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let mut keys = InMemoryTaskKeyStore::new();
        let mut boot = KernelAgentTaskBoot::disabled();
        boot.attach_from_directory(
            &sessions,
            &ticket,
            &peer,
            &directory,
            &tmp.path().join("tasks.db"),
            &mut keys,
        )
        .unwrap();
        let input: CreateTaskInput = serde_json::from_value(json!({
            "goal": "notes for A", "idempotencyKey": "created-by-A"
        }))
        .unwrap();
        let task = boot
            .create_with_host_authority(&sessions, &ticket, &peer, &directory, input)
            .unwrap();
        // Sprint 1 getHistory() must be protected identically to getState().
        let events = boot
            .get_history_with_host_authority(&sessions, &ticket, &peer, &directory, task.task_id)
            .unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].command, "create");
        let run: TaskCommandInput = serde_json::from_value(json!({
            "taskId": task.task_id, "command": "run",
            "expectedRevision": 0, "idempotencyKey": "run"
        }))
        .unwrap();
        directory.on_verified_logout(sid);
        assert!(
            boot.get_history_with_host_authority(
                &sessions,
                &ticket,
                &peer,
                &directory,
                task.task_id
            )
            .is_err(),
            "logout must revoke sensitive Task history"
        );
        assert!(boot
            .get_with_host_authority(&sessions, &ticket, &peer, &directory, task.task_id)
            .is_err());
        assert!(boot
            .command_with_host_authority(&sessions, &ticket, &peer, &directory, run.clone())
            .is_err());
        directory
            .on_verified_login(sid, "ocp-account-B", "profile-B")
            .unwrap();
        assert!(boot
            .command_with_host_authority(&sessions, &ticket, &peer, &directory, run.clone())
            .is_err());
        let next_ticket = sessions
            .issue_for_directory(&peer, &directory, Duration::from_secs(60))
            .unwrap();
        assert!(
            boot.get_history_with_host_authority(
                &sessions,
                &next_ticket,
                &peer,
                &directory,
                task.task_id
            )
            .is_err(),
            "new account must never read old profile history"
        );
        assert!(boot
            .get_with_host_authority(&sessions, &next_ticket, &peer, &directory, task.task_id)
            .is_err());
        assert_eq!(
            boot.task(task.task_id).unwrap().revision,
            0,
            "neither logged-out nor newly logged-in account can change old task"
        );
        boot.detach();
        assert_eq!(sessions.revoke_connection(&peer), 2);
        assert!(sessions
            .authorize_with_directory(&next_ticket, &peer, &directory)
            .is_err());
    }

    #[test]
    fn s11e_session_cannot_cross_connection_or_revocation() {
        use serde_json::json;
        use std::time::Duration;
        let mut sessions = AgentHostSessionRegistry::new();
        let peer = TransportVerifiedPeer::simulated_after_handshake("S-1-5-21-test-A").unwrap();
        let other_connection =
            TransportVerifiedPeer::simulated_after_handshake("S-1-5-21-test-A").unwrap();
        let another_user =
            TransportVerifiedPeer::simulated_after_handshake("S-1-5-21-test-B").unwrap();
        let ticket = sessions
            .issue_for_host_mapping(
                &peer,
                "S-1-5-21-test-A",
                "local-profile-A",
                Duration::from_secs(60),
            )
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("agent-tasks.db");
        let mut keys = InMemoryTaskKeyStore::new();
        let mut boot = KernelAgentTaskBoot::disabled();
        assert!(boot
            .create_for_session(
                &sessions,
                &ticket,
                &peer,
                serde_json::from_value(json!({"goal":"no","idempotencyKey":"early"})).unwrap()
            )
            .is_err());
        assert_eq!(
            boot.attach_for_session(&sessions, &ticket, &peer, &db, &mut keys)
                .unwrap(),
            0
        );
        let input: CreateTaskInput = serde_json::from_value(json!({
            "goal":"private task","idempotencyKey":"create-a"
        }))
        .unwrap();
        assert!(boot
            .create_for_session(&sessions, &ticket, &other_connection, input.clone())
            .is_err());
        assert!(boot
            .create_for_session(&sessions, &ticket, &another_user, input.clone())
            .is_err());
        let task = boot
            .create_for_session(&sessions, &ticket, &peer, input)
            .unwrap();
        assert_eq!(
            boot.get_for_session(&sessions, &ticket, &peer, task.task_id)
                .unwrap()
                .owner_profile_id,
            "local-profile-A"
        );
        assert!(boot
            .get_for_session(&sessions, &ticket, &another_user, task.task_id)
            .is_err());
        assert_eq!(
            boot.get_history_for_session(&sessions, &ticket, &peer, task.task_id)
                .unwrap()
                .len(),
            1
        );
        assert!(
            boot.get_history_for_session(&sessions, &ticket, &other_connection, task.task_id)
                .is_err(),
            "Task history cannot be read by a different OS connection"
        );
        let cmd: TaskCommandInput = serde_json::from_value(json!({
            "taskId":task.task_id,"command":"run","expectedRevision":0,"idempotencyKey":"run"
        }))
        .unwrap();
        assert!(boot
            .command_for_session(&sessions, &ticket, &other_connection, cmd.clone())
            .is_err());
        assert!(sessions.revoke(&ticket));
        assert!(
            boot.get_history_for_session(&sessions, &ticket, &peer, task.task_id)
                .is_err(),
            "revoked ticket cannot read history"
        );
        assert!(boot
            .get_for_session(&sessions, &ticket, &peer, task.task_id)
            .is_err());
        assert!(boot
            .command_for_session(&sessions, &ticket, &peer, cmd)
            .is_err());
        // The revoked ticket cannot alter the task even if the DB is still loaded.
        assert_eq!(boot.task(task.task_id).unwrap().status, TaskStatus::Queued);
    }

    #[test]
    fn s11e_expired_session_cannot_be_reused_after_reconnect() {
        use serde_json::json;
        use std::time::Duration;
        let mut sessions = AgentHostSessionRegistry::new();
        let peer = TransportVerifiedPeer::simulated_after_handshake("S-1-5-21-test-A").unwrap();
        let expiring = sessions
            .issue_for_host_mapping(
                &peer,
                "S-1-5-21-test-A",
                "profile-A",
                Duration::from_millis(1),
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(4));
        assert!(sessions.authorize(&expiring, &peer).is_err());
        let fresh = sessions
            .issue_for_host_mapping(
                &peer,
                "S-1-5-21-test-A",
                "profile-A",
                Duration::from_secs(30),
            )
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut keys = InMemoryTaskKeyStore::new();
        let mut boot = KernelAgentTaskBoot::disabled();
        boot.attach_for_session(
            &sessions,
            &fresh,
            &peer,
            &dir.path().join("tasks.db"),
            &mut keys,
        )
        .unwrap();
        let input: CreateTaskInput = serde_json::from_value(json!({
            "goal":"private","idempotencyKey":"create"
        }))
        .unwrap();
        assert!(boot
            .create_for_session(&sessions, &expiring, &peer, input.clone())
            .is_err());
        assert!(boot
            .create_for_session(&sessions, &fresh, &peer, input)
            .is_ok());
        boot.detach();
        assert!(boot
            .get_for_session(&sessions, &fresh, &peer, Uuid::now_v7())
            .is_err());
    }

    #[test]
    fn s11c_core_idle_has_no_disk_or_keyring_side_effects() {
        let mut adapter = KernelAgentTaskBoot::disabled();
        assert!(adapter.active.is_none());
        assert!(matches!(
            adapter.create_task("notes", None, "key"),
            Err(AgentError::Backend(_))
        ));
        adapter.detach();
    }

    #[test]
    fn s11c_verified_kernel_reference_binds_profile_and_pauses_after_restart() {
        let directory = tempfile::tempdir().unwrap();
        let db = directory.path().join("agent-profile.db");
        let mut keys = InMemoryTaskKeyStore::new();
        let mut first = KernelAgentTaskBoot::disabled();
        assert_eq!(
            first
                .attach_verified(
                    VerifiedKernelProfile::after_host_authentication("test-kernel-profile")
                        .unwrap(),
                    &db,
                    &mut keys,
                )
                .unwrap(),
            0
        );
        let task = first
            .create_task("Prepare meeting notes", Some("nene"), "create")
            .unwrap();
        assert_eq!(
            first
                .command(task.task_id, AgentCommand::Run, 0, "run")
                .unwrap()
                .status,
            TaskStatus::Planning
        );
        assert!(first
            .attach_verified(
                VerifiedKernelProfile::after_host_authentication("test-kernel-profile").unwrap(),
                &db,
                &mut keys
            )
            .is_err());
        first.detach();
        let mut next = KernelAgentTaskBoot::disabled();
        assert_eq!(
            next.attach_verified(
                VerifiedKernelProfile::after_host_authentication("test-kernel-profile").unwrap(),
                &db,
                &mut keys,
            )
            .unwrap(),
            1
        );
        let state = next.task(task.task_id).unwrap();
        assert_eq!(state.status, TaskStatus::Paused);
        assert_eq!(state.revision, 2);
        assert!(next
            .command(task.task_id, AgentCommand::Run, 2, "bad-run")
            .is_err());
        assert_eq!(
            next.command(task.task_id, AgentCommand::Resume, 2, "resume")
                .unwrap()
                .status,
            TaskStatus::Queued
        );
    }

    #[test]
    fn s11d_rejects_profile_claims_from_wire_and_uses_host_binding() {
        use serde_json::json;
        assert!(serde_json::from_value::<CreateTaskInput>(json!({
            "goal":"notes", "idempotencyKey":"c", "ownerProfileId":"untrusted-owner"
        }))
        .is_err());
        assert!(serde_json::from_value::<TaskCommandInput>(json!({
            "taskId":Uuid::now_v7(),"command":"cancel",
            "expectedRevision":0,"idempotencyKey":"x","profileId":"untrusted-owner"
        }))
        .is_err());
        let d = tempfile::tempdir().unwrap();
        let mut keys = InMemoryTaskKeyStore::new();
        let mut binding = KernelAgentTaskBoot::disabled();
        let input: CreateTaskInput = serde_json::from_value(json!({
            "goal":"notes","presentationCharacterId":"nene","idempotencyKey":"c"
        }))
        .unwrap();
        // An owner-free wire request cannot activate a disabled bridge.
        assert!(binding.create_from_wire(input.clone()).is_err());
        binding
            .attach_verified(
                VerifiedKernelProfile::after_host_authentication("host-bound-profile").unwrap(),
                &d.path().join("test.db"),
                &mut keys,
            )
            .unwrap();
        let task = binding.create_from_wire(input).unwrap();
        assert_eq!(task.owner_profile_id, "host-bound-profile");
        let cmd: TaskCommandInput = serde_json::from_value(json!({
            "taskId":task.task_id,"command":"run","expectedRevision":0,"idempotencyKey":"r"
        }))
        .unwrap();
        let updated = binding.command_from_wire(cmd).unwrap();
        assert_eq!(updated.owner_profile_id, "host-bound-profile");
        assert_eq!(updated.status, TaskStatus::Planning);
    }

    #[test]
    fn s11c_explicit_profile_binding_rejects_unknown_profile_or_file() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("task.db");
        let mut keys = InMemoryTaskKeyStore::new();
        let mut first = KernelAgentTaskBoot::disabled();
        assert!(VerifiedKernelProfile::after_host_authentication(" ").is_err());
        first
            .attach_verified(
                VerifiedKernelProfile::after_host_authentication("A").unwrap(),
                &db,
                &mut keys,
            )
            .unwrap();
        first.detach();
        let mut second = KernelAgentTaskBoot::disabled();
        assert!(second
            .attach_verified(
                VerifiedKernelProfile::after_host_authentication("B").unwrap(),
                &db,
                &mut keys,
            )
            .is_err());
        assert!(second.active.is_none());
    }
}
