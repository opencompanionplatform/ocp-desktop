//! S1.1I — test-only verified OCP Cloud account authority contract.
//!
//! A RuntimeSnapshot, event, Hello intent, userId, email, or account.signedIn
//! flag is NOT authorization. Only a trusted host-side provider that verifies
//! the current OCP Cloud session may issue an active account binding.
//!
//! This module is test-gated: there is no production Cloud session verifier,
//! no new IPC endpoint, no bearer token persistence or background polling.
#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::time::Instant;
use uuid::Uuid;

use ocp_agent_runtime::AgentError;

use crate::agent_session_contract::{
    AgentHostSessionRegistry, HostProfileDirectory, HostSessionTicket, TransportVerifiedPeer,
};
use crate::agent_task_boot::VerifiedKernelProfile;

// The test-only replay tombstone cache is bounded. Exhaustion fails closed;
// production will need durable, expiry-aware revocation storage instead.
const MAX_REJECTED_SESSION_IDS: usize = 4096;

/// Owned only by the trusted source, never deserialized from any IPC payload.
/// A session-instance UUID is a server-side identity epoch, not a bearer token.
pub(crate) struct VerifiedAccountEvidence {
    pub(crate) windows_sid: String,
    pub(crate) cloud_user_id: String,
    pub(crate) profile_id: String,
    pub(crate) authenticated_session_id: Uuid,
    pub(crate) verified_until: Instant,
}

pub(crate) trait TrustedOcpCloudAccountAuthority {
    /// Returns None when signed out, invalidated, expired or not Cloud-verified.
    /// On failure, access must be denied; do not fall back to UI account state.
    fn verify_active(&self, os_sid: &str) -> Result<Option<VerifiedAccountEvidence>, AgentError>;
}

#[derive(Default)]
pub(crate) struct LiveHostAccountAuthority {
    /// Issued login generation is tracked in HostProfileDirectory.
    directory: HostProfileDirectory,
    /// After sign-out/switch, the same verified session identity is rejected
    /// even if a stale source attempts to reuse it later.
    rejected_session_ids: HashSet<Uuid>,
    active_ids: HashMap<String, Uuid>,
}

impl LiveHostAccountAuthority {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The only path for S1.1I test-only Host Profile activation. It verifies
    /// the authoritative provider on *each call*, and is fail-closed.
    fn reconcile(
        &mut self,
        peer: &TransportVerifiedPeer,
        provider: &impl TrustedOcpCloudAccountAuthority,
    ) -> Result<(), AgentError> {
        let sid = peer.os_sid();
        if self.rejected_session_ids.len() >= MAX_REJECTED_SESSION_IDS {
            self.on_logout(sid);
            return Err(AgentError::Backend(
                "test-only auth revocation capacity exhausted".into(),
            ));
        }
        let verified = match provider.verify_active(sid) {
            Ok(Some(verified)) => verified,
            Ok(None) => {
                self.on_logout(sid);
                return Err(AgentError::NotFound);
            }
            Err(error) => {
                // Failure must not keep a stale grant usable.
                self.on_logout(sid);
                return Err(error);
            }
        };
        if verified.windows_sid != sid
            || Instant::now() >= verified.verified_until
            || verified.cloud_user_id.trim().is_empty()
            || verified.profile_id.trim().is_empty()
            || verified.authenticated_session_id.is_nil()
            || self
                .rejected_session_ids
                .contains(&verified.authenticated_session_id)
        {
            self.on_logout(sid);
            return Err(AgentError::NotFound);
        }
        if self.active_ids.get(sid) == Some(&verified.authenticated_session_id) {
            // Same verified session: preserve the authorization generation.
            // Account/profile cannot drift without a new authenticated epoch.
            if !self.directory.same_active_account(
                sid,
                &verified.cloud_user_id,
                &verified.profile_id,
            ) {
                self.on_logout(sid);
                return Err(AgentError::NotFound);
            }
            return Ok(());
        }
        self.on_logout(sid);
        self.directory
            .on_verified_login(sid, &verified.cloud_user_id, &verified.profile_id)?;
        self.active_ids
            .insert(sid.to_owned(), verified.authenticated_session_id);
        Ok(())
    }

    fn on_logout(&mut self, sid: &str) {
        if let Some(instance) = self.active_ids.remove(sid) {
            if self.rejected_session_ids.len() < MAX_REJECTED_SESSION_IDS {
                self.rejected_session_ids.insert(instance);
            }
            // Once full, every subsequent request fails closed before login.
        }
        self.directory.on_verified_logout(sid);
    }

    pub(crate) fn issue(
        &mut self,
        sessions: &mut AgentHostSessionRegistry,
        peer: &TransportVerifiedPeer,
        provider: &impl TrustedOcpCloudAccountAuthority,
        lifetime: std::time::Duration,
    ) -> Result<HostSessionTicket, AgentError> {
        self.reconcile(peer, provider)?;
        sessions.issue_for_directory(peer, &self.directory, lifetime)
    }

    pub(crate) fn authorize(
        &mut self,
        sessions: &AgentHostSessionRegistry,
        ticket: &HostSessionTicket,
        peer: &TransportVerifiedPeer,
        provider: &impl TrustedOcpCloudAccountAuthority,
    ) -> Result<VerifiedKernelProfile, AgentError> {
        self.reconcile(peer, provider)?;
        sessions.authorize_with_directory(ticket, peer, &self.directory)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::time::Duration;

    #[derive(Clone)]
    struct Identity {
        sid: String,
        user: String,
        profile: String,
        session: Uuid,
        verified_until: Instant,
    }
    struct FakeCloudProvider {
        active: RefCell<Option<Identity>>,
        failing: RefCell<bool>,
    }
    impl FakeCloudProvider {
        fn with_active(sid: &str, user: &str, profile: &str) -> Self {
            Self {
                active: RefCell::new(Some(Identity {
                    sid: sid.to_owned(),
                    user: user.to_owned(),
                    profile: profile.to_owned(),
                    session: Uuid::new_v4(),
                    verified_until: Instant::now() + Duration::from_secs(60),
                })),
                failing: RefCell::new(false),
            }
        }
    }
    impl TrustedOcpCloudAccountAuthority for FakeCloudProvider {
        fn verify_active(
            &self,
            _os_sid: &str,
        ) -> Result<Option<VerifiedAccountEvidence>, AgentError> {
            if *self.failing.borrow() {
                return Err(AgentError::NotFound);
            }
            Ok(self
                .active
                .borrow()
                .as_ref()
                .map(|row| VerifiedAccountEvidence {
                    windows_sid: row.sid.clone(),
                    cloud_user_id: row.user.clone(),
                    profile_id: row.profile.clone(),
                    authenticated_session_id: row.session,
                    verified_until: row.verified_until,
                }))
        }
    }

    #[test]
    fn s11i_revocation_cache_capacity_fails_closed_without_unbounded_growth() {
        let sid = "S-1-5-21-810";
        let peer = TransportVerifiedPeer::simulated_after_handshake(sid).unwrap();
        let mut authority = LiveHostAccountAuthority::new();
        let mut sessions = AgentHostSessionRegistry::new();
        let source = FakeCloudProvider::with_active(sid, "account-a", "profile-a");
        for _ in 0..MAX_REJECTED_SESSION_IDS {
            authority.rejected_session_ids.insert(Uuid::new_v4());
        }
        assert!(authority
            .issue(&mut sessions, &peer, &source, Duration::from_secs(40))
            .is_err());
        assert_eq!(
            authority.rejected_session_ids.len(),
            MAX_REJECTED_SESSION_IDS
        );
    }

    #[test]
    fn s11i_rejects_signed_out_or_unavailable_authority() {
        let sid = "S-1-5-21-700";
        let peer = TransportVerifiedPeer::simulated_after_handshake(sid).unwrap();
        let mut authority = LiveHostAccountAuthority::new();
        let mut sessions = AgentHostSessionRegistry::new();
        let provider = FakeCloudProvider::with_active(sid, "cloud-user-a", "profile-a");
        *provider.active.borrow_mut() = None;
        assert!(authority
            .issue(&mut sessions, &peer, &provider, Duration::from_secs(30))
            .is_err());
        *provider.failing.borrow_mut() = true;
        assert!(authority
            .issue(&mut sessions, &peer, &provider, Duration::from_secs(30))
            .is_err());
    }

    #[test]
    fn s11i_source_logout_and_relogin_invalidates_existing_ticket() {
        let sid = "S-1-5-21-700";
        let peer = TransportVerifiedPeer::simulated_after_handshake(sid).unwrap();
        let mut authority = LiveHostAccountAuthority::new();
        let mut sessions = AgentHostSessionRegistry::new();
        let provider = FakeCloudProvider::with_active(sid, "cloud-user-a", "profile-a");
        let ticket = authority
            .issue(&mut sessions, &peer, &provider, Duration::from_secs(30))
            .unwrap();
        assert_eq!(
            authority
                .authorize(&sessions, &ticket, &peer, &provider)
                .unwrap()
                .caller
                .profile_id(),
            "profile-a"
        );
        let saved = provider.active.borrow().clone().unwrap();
        *provider.active.borrow_mut() = None;
        assert!(authority
            .authorize(&sessions, &ticket, &peer, &provider)
            .is_err());
        // A stale authority cannot resurrect a ticket from a logged-out epoch.
        *provider.active.borrow_mut() = Some(saved);
        assert!(authority
            .issue(&mut sessions, &peer, &provider, Duration::from_secs(30))
            .is_err());
        *provider.active.borrow_mut() = Some(Identity {
            sid: sid.into(),
            user: "cloud-user-b".into(),
            profile: "profile-b".into(),
            session: Uuid::new_v4(),
            verified_until: Instant::now() + Duration::from_secs(60),
        });
        let ticket2 = authority
            .issue(&mut sessions, &peer, &provider, Duration::from_secs(30))
            .unwrap();
        assert!(authority
            .authorize(&sessions, &ticket, &peer, &provider)
            .is_err());
        assert_eq!(
            authority
                .authorize(&sessions, &ticket2, &peer, &provider)
                .unwrap()
                .caller
                .profile_id(),
            "profile-b"
        );
    }

    #[test]
    fn s11i_cloud_authority_guards_every_task_operation() {
        use crate::agent_task_boot::{CloudTaskAuthorization, KernelAgentTaskBoot};
        use ocp_agent_runtime::{CreateTaskInput, TaskCommandInput, TaskStatus};
        use ocp_agent_task_store::InMemoryTaskKeyStore;
        use serde_json::json;

        let sid = "S-1-5-21-800";
        let peer = TransportVerifiedPeer::simulated_after_handshake(sid).unwrap();
        let mut authority = LiveHostAccountAuthority::new();
        let mut sessions = AgentHostSessionRegistry::new();
        let source = FakeCloudProvider::with_active(sid, "account-a", "profile-a");
        let ticket = authority
            .issue(&mut sessions, &peer, &source, Duration::from_secs(40))
            .unwrap();
        let d = tempfile::tempdir().unwrap();
        let mut keys = InMemoryTaskKeyStore::new();
        let mut boot = KernelAgentTaskBoot::disabled();
        let mut access =
            CloudTaskAuthorization::new(&mut authority, &sessions, &ticket, &peer, &source);
        boot.attach_from_cloud_authority(&mut access, &d.path().join("task.db"), &mut keys)
            .unwrap();
        let create: CreateTaskInput = serde_json::from_value(json!({
            "goal":"test-only Meeting Notes","idempotencyKey":"new-1"
        }))
        .unwrap();
        let task = boot
            .create_with_cloud_authority(&mut access, create)
            .unwrap();
        assert_eq!(task.owner_profile_id, "profile-a");
        assert_eq!(
            boot.get_history_with_cloud_authority(&mut access, task.task_id)
                .unwrap()
                .len(),
            1
        );
        let run: TaskCommandInput = serde_json::from_value(json!({
            "taskId":task.task_id,"command":"run",
            "expectedRevision":0,"idempotencyKey":"run-1"
        }))
        .unwrap();
        *source.active.borrow_mut() = None;
        assert!(
            boot.get_history_with_cloud_authority(&mut access, task.task_id)
                .is_err(),
            "Cloud logout must revoke history, not merely commands"
        );
        assert!(boot
            .get_with_cloud_authority(&mut access, task.task_id)
            .is_err());
        assert!(boot
            .command_with_cloud_authority(&mut access, run.clone())
            .is_err());
        *source.active.borrow_mut() = Some(Identity {
            sid: sid.into(),
            user: "account-b".into(),
            profile: "profile-b".into(),
            session: Uuid::new_v4(),
            verified_until: Instant::now() + Duration::from_secs(40),
        });
        assert!(boot.command_with_cloud_authority(&mut access, run).is_err());
        assert_eq!(boot.task(task.task_id).unwrap().status, TaskStatus::Queued);
        assert_eq!(boot.task(task.task_id).unwrap().revision, 0);
    }

    #[test]
    fn s11i_unchanged_cloud_session_preserves_generation_and_grants() {
        let sid = "S-1-5-21-800";
        let peer = TransportVerifiedPeer::simulated_after_handshake(sid).unwrap();
        let source = FakeCloudProvider::with_active(sid, "account-a", "profile-a");
        let mut sessions = AgentHostSessionRegistry::new();
        let mut authority = LiveHostAccountAuthority::new();
        let ticket = authority
            .issue(&mut sessions, &peer, &source, Duration::from_secs(40))
            .unwrap();
        for _ in 0..5 {
            assert_eq!(
                authority
                    .authorize(&sessions, &ticket, &peer, &source)
                    .unwrap()
                    .caller
                    .profile_id(),
                "profile-a"
            );
        }
        let other = TransportVerifiedPeer::simulated_after_handshake("S-1-5-21-999").unwrap();
        assert!(authority
            .authorize(&sessions, &ticket, &other, &source)
            .is_err());
    }

    #[test]
    fn s11i_spoofed_sid_drift_expired_and_failure_fail_closed() {
        let sid = "S-1-5-21-700";
        let peer = TransportVerifiedPeer::simulated_after_handshake(sid).unwrap();
        let mut authority = LiveHostAccountAuthority::new();
        let mut sessions = AgentHostSessionRegistry::new();
        let provider = FakeCloudProvider::with_active(sid, "cloud-user-a", "profile-a");
        let ticket = authority
            .issue(&mut sessions, &peer, &provider, Duration::from_secs(30))
            .unwrap();
        provider.active.borrow_mut().as_mut().unwrap().sid = "S-1-5-21-OTHER".into();
        assert!(authority
            .authorize(&sessions, &ticket, &peer, &provider)
            .is_err());
        let new_provider = FakeCloudProvider::with_active(sid, "cloud-user-a", "profile-a");
        let ticket = authority
            .issue(&mut sessions, &peer, &new_provider, Duration::from_secs(30))
            .unwrap();
        new_provider.active.borrow_mut().as_mut().unwrap().profile = "victim-profile".into();
        assert!(authority
            .authorize(&sessions, &ticket, &peer, &new_provider)
            .is_err());
        let expired = FakeCloudProvider::with_active(sid, "cloud-user-a", "profile-a");
        expired.active.borrow_mut().as_mut().unwrap().verified_until =
            Instant::now() - Duration::from_secs(1);
        assert!(authority
            .issue(&mut sessions, &peer, &expired, Duration::from_secs(30))
            .is_err());
    }
}
