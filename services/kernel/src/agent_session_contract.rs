//! Sprint 1.1G: TEST-ONLY Host Session contract, compiled only with
//! cfg(all(test, feature = "agent-task-experimental")).
//!
//! ocp-ipc now obtains real Windows PID + process-token SID after SEC-040,
//! while this module uses a test Host/Profile SID verifier. It is NOT the
//! shipping Kernel's session principal, IPC route, or authorization boundary.
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::time::{Duration, Instant};
use uuid::Uuid;

use ocp_agent_runtime::{AgentError, HostCaller};
#[cfg(windows)]
use ocp_ipc::transport::AgentPeerProcessEvidence;

use crate::agent_task_boot::VerifiedKernelProfile;

/// A trusted Windows host integration MUST verify OS process-token SID from
/// a still-connected peer, and reject unverifiable/expired/recycled PID
/// evidence. No production implementation exists in Sprint 1.1G.
/// The only implementations in this slice are disposable test doubles.
#[cfg(windows)]
pub(crate) trait TrustedWindowsSidVerifier {
    fn verified_sid(&self, peer_pid: u32, process_start_time: u64) -> Result<String, AgentError>;
}

pub(crate) struct TransportVerifiedPeer {
    connection_id: Uuid,
    os_user_sid: String,
}

impl TransportVerifiedPeer {
    pub(crate) fn os_sid(&self) -> &str {
        &self.os_user_sid
    }

    /// Binds *real post-handshake Windows named-pipe process evidence* to a
    /// host-verifier SID. The verifier is an explicit security dependency,
    /// never a SID in a request/Hello. Fail closed if unavailable.
    ///
    /// The default production app cannot call this: the module is compiled
    /// only for tests and there is no OS SID verifier implementation yet.
    #[cfg(windows)]
    pub(crate) fn from_os_peer_with_host_verifier(
        evidence: AgentPeerProcessEvidence,
        verifier: &impl TrustedWindowsSidVerifier,
    ) -> Result<Self, AgentError> {
        if evidence.process_id() == 0 || evidence.process_start_time() == 0 {
            return Err(AgentError::NotFound);
        }
        let sid = verifier.verified_sid(evidence.process_id(), evidence.process_start_time())?;
        // Neither process PID nor a test-resolver string can override
        // the Windows process-token owner SID read by ocp-ipc.
        if sid != evidence.os_user_sid() {
            return Err(AgentError::NotFound);
        }
        if sid.is_empty()
            || sid.len() > 192
            || sid.trim() != sid
            || !sid.starts_with("S-1-")
            || sid
                .chars()
                .any(|ch| !(ch.is_ascii_digit() || ch == '-' || ch == 'S'))
        {
            return Err(AgentError::NotFound);
        }
        Ok(Self {
            connection_id: Uuid::new_v4(),
            os_user_sid: sid,
        })
    }

    /// Test fixture only. Production must derive this from an OS-verified
    /// named-pipe peer and a successfully authenticated IPC connection.
    pub(crate) fn simulated_after_handshake(os_user_sid: &str) -> Result<Self, AgentError> {
        if os_user_sid.trim().is_empty() || os_user_sid.len() > 192 {
            return Err(AgentError::InvalidInput("invalid OS identity".into()));
        }
        Ok(Self {
            connection_id: Uuid::new_v4(),
            os_user_sid: os_user_sid.to_owned(),
        })
    }
}

/// Test-only stand-in for the eventual authoritative OCP account-login
/// provider. This directory is **not** constructed from Agent IPC payloads.
/// In production, login/logout must come from a verified OCP Account session.
#[derive(Debug, Clone)]
struct AuthorizedHostAccount {
    os_sid: String,
    account_id: String,
    profile_id: String,
    generation: u64,
}

#[derive(Default)]
pub(crate) struct HostProfileDirectory {
    by_sid: HashMap<String, AuthorizedHostAccount>,
    next_generation: u64,
}

impl HostProfileDirectory {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Only a successfully verified Host login could call this in a future
    /// implementation. Current test fixtures use it to model that event.
    pub(crate) fn on_verified_login(
        &mut self,
        sid: &str,
        account_id: &str,
        profile_id: &str,
    ) -> Result<(), AgentError> {
        let caller = HostCaller::new(profile_id)?;
        if !sid.starts_with("S-1-")
            || sid.len() > 192
            || account_id.is_empty()
            || account_id.len() > 160
            || account_id.chars().any(char::is_control)
        {
            return Err(AgentError::NotFound);
        }
        self.next_generation = self
            .next_generation
            .checked_add(1)
            .ok_or_else(|| AgentError::Backend("host account generation overflow".into()))?;
        self.by_sid.insert(
            sid.to_owned(),
            AuthorizedHostAccount {
                os_sid: sid.to_owned(),
                account_id: account_id.to_owned(),
                profile_id: caller.profile_id().to_owned(),
                generation: self.next_generation,
            },
        );
        Ok(())
    }

    /// Logging out invalidates the entire prior generation, including tasks
    /// held by a still-connected Windows process using the same OS SID.
    pub(crate) fn on_verified_logout(&mut self, sid: &str) {
        self.by_sid.remove(sid);
    }

    pub(crate) fn same_active_account(&self, sid: &str, user: &str, profile: &str) -> bool {
        self.by_sid
            .get(sid)
            .is_some_and(|current| current.account_id == user && current.profile_id == profile)
    }

    fn for_peer(&self, peer: &TransportVerifiedPeer) -> Result<&AuthorizedHostAccount, AgentError> {
        self.by_sid
            .get(&peer.os_user_sid)
            .ok_or(AgentError::NotFound)
    }
}

#[derive(Debug)]
pub(crate) struct HostSessionTicket {
    id: Uuid,
}
impl HostSessionTicket {
    pub(crate) fn id(&self) -> Uuid {
        self.id
    }
}

struct Session {
    connection_id: Uuid,
    os_user_sid: String,
    profile: String,
    expires: Instant,
    host_generation: Option<u64>,
    account_id: Option<String>,
}

#[derive(Default)]
pub(crate) struct AgentHostSessionRegistry {
    sessions: HashMap<Uuid, Session>,
}

impl AgentHostSessionRegistry {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The mapping from OS identity -> allowed profile is trusted HOST data.
    /// It must not come from Task request fields, Soul or model output.
    pub(crate) fn issue_for_host_mapping(
        &mut self,
        peer: &TransportVerifiedPeer,
        mapped_os_sid: &str,
        mapped_profile: &str,
        lifetime: Duration,
    ) -> Result<HostSessionTicket, AgentError> {
        if peer.os_user_sid != mapped_os_sid || lifetime.is_zero() {
            return Err(AgentError::NotFound);
        }
        let caller = HostCaller::new(mapped_profile)?;
        let expires = Instant::now()
            .checked_add(lifetime)
            .ok_or_else(|| AgentError::InvalidInput("invalid session lifetime".into()))?;
        let id = Uuid::new_v4();
        self.sessions.insert(
            id,
            Session {
                connection_id: peer.connection_id,
                os_user_sid: peer.os_user_sid.clone(),
                profile: caller.profile_id().to_owned(),
                expires,
                host_generation: None,
                account_id: None,
            },
        );
        Ok(HostSessionTicket { id })
    }

    /// Only the host's current verified-login directory can select an OCP
    /// account/profile. This path has no user-supplied profile argument.
    pub(crate) fn issue_for_directory(
        &mut self,
        peer: &TransportVerifiedPeer,
        directory: &HostProfileDirectory,
        lifetime: Duration,
    ) -> Result<HostSessionTicket, AgentError> {
        let binding = directory.for_peer(peer)?;
        let ticket =
            self.issue_for_host_mapping(peer, &binding.os_sid, &binding.profile_id, lifetime)?;
        let session = self
            .sessions
            .get_mut(&ticket.id)
            .ok_or(AgentError::NotFound)?;
        session.host_generation = Some(binding.generation);
        session.account_id = Some(binding.account_id.clone());
        Ok(ticket)
    }

    /// Every task operation must check this as well as connection identity.
    /// Logout, account switch, and profile change invalidate old tickets.
    pub(crate) fn authorize_with_directory(
        &self,
        ticket: &HostSessionTicket,
        peer: &TransportVerifiedPeer,
        directory: &HostProfileDirectory,
    ) -> Result<VerifiedKernelProfile, AgentError> {
        let verified = self.authorize(ticket, peer)?;
        let session = self.sessions.get(&ticket.id).ok_or(AgentError::NotFound)?;
        let binding = directory.for_peer(peer)?;
        if session.host_generation != Some(binding.generation)
            || session.account_id.as_deref() != Some(binding.account_id.as_str())
            || session.profile != binding.profile_id
        {
            return Err(AgentError::NotFound);
        }
        Ok(verified)
    }

    /// The trusted connection handler calls this on disconnect.
    pub(crate) fn revoke_connection(&mut self, peer: &TransportVerifiedPeer) -> usize {
        let before = self.sessions.len();
        self.sessions
            .retain(|_, session| session.connection_id != peer.connection_id);
        before - self.sessions.len()
    }

    /// Check on EVERY create/command/read, not only at startup.
    pub(crate) fn authorize(
        &self,
        ticket: &HostSessionTicket,
        peer: &TransportVerifiedPeer,
    ) -> Result<VerifiedKernelProfile, AgentError> {
        let session = self.sessions.get(&ticket.id).ok_or(AgentError::NotFound)?;
        if session.connection_id != peer.connection_id
            || session.os_user_sid != peer.os_user_sid
            || Instant::now() >= session.expires
        {
            return Err(AgentError::NotFound);
        }
        VerifiedKernelProfile::after_host_authentication(&session.profile)
    }

    pub(crate) fn revoke(&mut self, ticket: &HostSessionTicket) -> bool {
        self.sessions.remove(&ticket.id).is_some()
    }
}

/// S1.1H test-only lifetime owner for an authenticated Windows named-pipe
/// connection. Closing this handler revokes ALL tickets issued for its peer.
/// The transport handle stays owned by the lease while Task access is allowed.
/// This class remains unavailable to the shipping Kernel until audited
/// account login/session identity and disconnect handling are implemented.
#[cfg(windows)]
pub(crate) struct AgentConnectionLease<'a> {
    _connection: ocp_ipc::transport::Connection,
    peer: TransportVerifiedPeer,
    ticket: HostSessionTicket,
    registry: &'a mut AgentHostSessionRegistry,
}
#[cfg(windows)]
impl<'a> AgentConnectionLease<'a> {
    pub(crate) fn verified(
        connection: ocp_ipc::transport::Connection,
        evidence: AgentPeerProcessEvidence,
        verifier: &impl TrustedWindowsSidVerifier,
        directory: &HostProfileDirectory,
        registry: &'a mut AgentHostSessionRegistry,
        lifetime: Duration,
    ) -> Result<Self, AgentError> {
        let peer = TransportVerifiedPeer::from_os_peer_with_host_verifier(evidence, verifier)?;
        let ticket = registry.issue_for_directory(&peer, directory, lifetime)?;
        Ok(Self {
            _connection: connection,
            peer,
            ticket,
            registry,
        })
    }
    pub(crate) fn authorized_profile(
        &self,
        directory: &HostProfileDirectory,
    ) -> Result<VerifiedKernelProfile, AgentError> {
        self.registry
            .authorize_with_directory(&self.ticket, &self.peer, directory)
    }
}
#[cfg(windows)]
impl Drop for AgentConnectionLease<'_> {
    fn drop(&mut self) {
        self.registry.revoke_connection(&self.peer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    fn authenticated_pipe_evidence() -> AgentPeerProcessEvidence {
        use ocp_ipc::transport::{connect_authenticated, Listener};
        let pipe_name = format!("ocp-s11g-session-{}", Uuid::new_v4());
        let listener = Listener::bind(&pipe_name).expect("disposable pipe");
        let server = std::thread::spawn(move || {
            listener
                .accept_authenticated_agent_peer("s11g-test-secret")
                .map(|(_connection, evidence)| evidence)
        });
        std::thread::sleep(Duration::from_millis(30));
        let client = connect_authenticated(&pipe_name, "s11g-test-secret").expect("SEC-040 client");
        let evidence = server
            .join()
            .expect("server thread")
            .expect("real pipe peer");
        drop(client);
        evidence
    }

    #[cfg(windows)]
    struct TestOnlySidResolver {
        expected_pid: u32,
        sid: String,
        expected_start_time: u64,
        deny: bool,
    }
    #[cfg(windows)]
    impl TrustedWindowsSidVerifier for TestOnlySidResolver {
        fn verified_sid(
            &self,
            peer_pid: u32,
            process_start_time: u64,
        ) -> Result<String, AgentError> {
            if self.deny
                || peer_pid != self.expected_pid
                || process_start_time != self.expected_start_time
            {
                return Err(AgentError::NotFound);
            }
            Ok(self.sid.clone())
        }
    }

    #[cfg(windows)]
    #[test]
    fn s11g_real_os_pipe_pid_then_test_verifier_issues_host_profile_session() {
        use crate::agent_task_boot::KernelAgentTaskBoot;
        use ocp_agent_runtime::{CreateTaskInput, TaskStatus};
        use ocp_agent_task_store::InMemoryTaskKeyStore;

        let evidence = authenticated_pipe_evidence();
        assert_eq!(evidence.process_id(), std::process::id());
        let os_sid = evidence.os_user_sid().to_owned();
        let resolver = TestOnlySidResolver {
            expected_pid: std::process::id(),
            sid: os_sid.clone(),
            expected_start_time: evidence.process_start_time(),
            deny: false,
        };
        let peer = TransportVerifiedPeer::from_os_peer_with_host_verifier(evidence, &resolver)
            .expect("host verifier approved fixture SID");
        let mut sessions = AgentHostSessionRegistry::new();
        let ticket = sessions
            .issue_for_host_mapping(
                &peer,
                &os_sid,
                "profile-from-host-only",
                Duration::from_secs(10),
            )
            .expect("host mapping");
        let tmp = tempfile::tempdir().unwrap();
        let mut keys = InMemoryTaskKeyStore::new();
        let mut adapter = KernelAgentTaskBoot::disabled();
        adapter
            .attach_for_session(
                &sessions,
                &ticket,
                &peer,
                &tmp.path().join("tasks.db"),
                &mut keys,
            )
            .unwrap();
        let input: CreateTaskInput = serde_json::from_value(serde_json::json!({
            "goal":"local readonly task","idempotencyKey":"create"
        }))
        .unwrap();
        let task = adapter
            .create_for_session(&sessions, &ticket, &peer, input)
            .unwrap();
        assert_eq!(task.owner_profile_id, "profile-from-host-only");
        assert_eq!(task.status, TaskStatus::Queued);
        assert!(sessions.revoke(&ticket));
        assert!(adapter
            .get_for_session(&sessions, &ticket, &peer, task.task_id)
            .is_err());
        // This test never executes agent side effects or opens production IPC.
    }

    #[cfg(windows)]
    #[test]
    fn s11g_real_os_pipe_evidence_denies_unverifiable_sid_or_wrong_profile() {
        let evidence = authenticated_pipe_evidence();
        let start = evidence.process_start_time();
        let os_sid = evidence.os_user_sid().to_owned();
        let bad = TestOnlySidResolver {
            expected_pid: std::process::id(),
            sid: os_sid.clone(),
            expected_start_time: start,
            deny: true,
        };
        assert!(
            TransportVerifiedPeer::from_os_peer_with_host_verifier(evidence.clone(), &bad).is_err()
        );
        let pid_mismatch = TestOnlySidResolver {
            expected_pid: u32::MAX,
            sid: os_sid.clone(),
            expected_start_time: start,
            deny: false,
        };
        assert!(TransportVerifiedPeer::from_os_peer_with_host_verifier(
            evidence.clone(),
            &pid_mismatch
        )
        .is_err());
        let start_mismatch = TestOnlySidResolver {
            expected_pid: std::process::id(),
            sid: os_sid.clone(),
            expected_start_time: start.saturating_sub(1),
            deny: false,
        };
        assert!(TransportVerifiedPeer::from_os_peer_with_host_verifier(
            evidence.clone(),
            &start_mismatch
        )
        .is_err());
        let forged = TestOnlySidResolver {
            expected_pid: std::process::id(),
            sid: "S-1-5-21-9999999".into(),
            expected_start_time: start,
            deny: false,
        };
        assert!(
            TransportVerifiedPeer::from_os_peer_with_host_verifier(evidence.clone(), &forged)
                .is_err()
        );
        let correct = TestOnlySidResolver {
            expected_pid: std::process::id(),
            sid: os_sid.clone(),
            expected_start_time: start,
            deny: false,
        };
        let peer =
            TransportVerifiedPeer::from_os_peer_with_host_verifier(evidence, &correct).unwrap();
        let mut sessions = AgentHostSessionRegistry::new();
        assert!(sessions
            .issue_for_host_mapping(
                &peer,
                "S-1-5-21-OTHER-PROFILE",
                "victim",
                Duration::from_secs(10),
            )
            .is_err());
        assert!(sessions
            .issue_for_host_mapping(&peer, "S-1-5-21-20002", "victim", Duration::from_secs(10),)
            .is_err());
    }

    #[cfg(windows)]
    #[test]
    fn s11h_real_pipe_connection_lease_revokes_ticket_on_drop() {
        use ocp_ipc::transport::{connect_authenticated, Listener};
        let pipe_name = format!("ocp-s11h-lease-{}", Uuid::new_v4());
        let listener = Listener::bind(&pipe_name).unwrap();
        let worker = std::thread::spawn(move || {
            listener.accept_authenticated_agent_peer("s11h-fixture-token")
        });
        std::thread::sleep(Duration::from_millis(30));
        let client = connect_authenticated(&pipe_name, "s11h-fixture-token").unwrap();
        let (server_connection, evidence) = worker.join().unwrap().unwrap();
        let sid = evidence.os_user_sid().to_owned();
        let resolver = TestOnlySidResolver {
            expected_pid: std::process::id(),
            sid: sid.clone(),
            expected_start_time: evidence.process_start_time(),
            deny: false,
        };
        let mut directory = HostProfileDirectory::new();
        directory
            .on_verified_login(&sid, "account-A", "profile-A")
            .unwrap();
        let mut registry = AgentHostSessionRegistry::new();
        {
            let lease = AgentConnectionLease::verified(
                server_connection,
                evidence,
                &resolver,
                &directory,
                &mut registry,
                Duration::from_secs(60),
            )
            .unwrap();
            assert_eq!(
                lease
                    .authorized_profile(&directory)
                    .unwrap()
                    .caller
                    .profile_id(),
                "profile-A"
            );
            directory.on_verified_logout(&sid);
            assert!(lease.authorized_profile(&directory).is_err());
            directory
                .on_verified_login(&sid, "account-B", "profile-B")
                .unwrap();
            assert!(lease.authorized_profile(&directory).is_err());
            // The original session cannot be elevated by re-login.
        }
        assert!(
            registry.sessions.is_empty(),
            "dropping the connection lease must revoke all tickets"
        );
        drop(client);
    }

    #[test]
    fn s11h_authority_logout_revokes_even_if_connection_remains_open() {
        let sid = "S-1-5-21-100";
        let peer = TransportVerifiedPeer::simulated_after_handshake(sid).unwrap();
        let mut directory = HostProfileDirectory::new();
        let mut sessions = AgentHostSessionRegistry::new();
        assert!(sessions
            .issue_for_directory(&peer, &directory, Duration::from_secs(30))
            .is_err());
        directory
            .on_verified_login(sid, "account-A", "profile-A")
            .unwrap();
        let ticket = sessions
            .issue_for_directory(&peer, &directory, Duration::from_secs(30))
            .unwrap();
        assert_eq!(
            sessions
                .authorize_with_directory(&ticket, &peer, &directory)
                .unwrap()
                .caller
                .profile_id(),
            "profile-A"
        );
        directory.on_verified_logout(sid);
        assert!(sessions
            .authorize_with_directory(&ticket, &peer, &directory)
            .is_err());
        directory
            .on_verified_login(sid, "account-A", "profile-A")
            .unwrap();
        assert!(
            sessions
                .authorize_with_directory(&ticket, &peer, &directory)
                .is_err(),
            "new login must not reactivate previous-generation ticket"
        );
    }

    #[test]
    fn s11h_account_profile_switch_and_connection_loss_invalidate_sessions() {
        let sid = "S-1-5-21-100";
        let peer = TransportVerifiedPeer::simulated_after_handshake(sid).unwrap();
        let other_connection = TransportVerifiedPeer::simulated_after_handshake(sid).unwrap();
        let other_sid = TransportVerifiedPeer::simulated_after_handshake("S-1-5-21-999").unwrap();
        let mut directory = HostProfileDirectory::new();
        directory
            .on_verified_login(sid, "account-A", "profile-A")
            .unwrap();
        let mut sessions = AgentHostSessionRegistry::new();
        let ticket = sessions
            .issue_for_directory(&peer, &directory, Duration::from_secs(30))
            .unwrap();
        assert!(sessions
            .authorize_with_directory(&ticket, &other_connection, &directory)
            .is_err());
        assert!(sessions
            .authorize_with_directory(&ticket, &other_sid, &directory)
            .is_err());
        directory
            .on_verified_login(sid, "account-B", "profile-B")
            .unwrap();
        assert!(sessions
            .authorize_with_directory(&ticket, &peer, &directory)
            .is_err());
        let second = sessions
            .issue_for_directory(&peer, &directory, Duration::from_secs(30))
            .unwrap();
        assert_eq!(
            sessions
                .authorize_with_directory(&second, &peer, &directory)
                .unwrap()
                .caller
                .profile_id(),
            "profile-B"
        );
        assert_eq!(sessions.revoke_connection(&peer), 2);
        assert!(sessions
            .authorize_with_directory(&second, &peer, &directory)
            .is_err());
    }

    #[test]
    fn s11h_directory_rejects_invalid_or_unverified_profile_data() {
        let mut directory = HostProfileDirectory::new();
        assert!(directory
            .on_verified_login("not-a-SID", "account", "profile")
            .is_err());
        assert!(directory
            .on_verified_login("S-1-5-21-100", "", "profile")
            .is_err());
        assert!(directory
            .on_verified_login("S-1-5-21-100", "account", "  ")
            .is_err());
        let peer = TransportVerifiedPeer::simulated_after_handshake("S-1-5-21-100").unwrap();
        let sessions = &mut AgentHostSessionRegistry::new();
        assert!(sessions
            .issue_for_directory(&peer, &directory, Duration::from_secs(30))
            .is_err());
    }

    #[test]
    fn s11e_rejects_wrong_os_identity_and_blank_profile() {
        let mut registry = AgentHostSessionRegistry::new();
        let a = TransportVerifiedPeer::simulated_after_handshake("S-1-5-21-A").unwrap();
        assert!(registry
            .issue_for_host_mapping(&a, "S-1-5-21-B", "user-a", Duration::from_secs(30))
            .is_err());
        assert!(registry
            .issue_for_host_mapping(&a, "S-1-5-21-A", " ", Duration::from_secs(30))
            .is_err());
        assert!(registry
            .issue_for_host_mapping(&a, "S-1-5-21-A", "user-a", Duration::ZERO)
            .is_err());
    }

    #[test]
    fn s11e_ticket_is_pinned_to_connection_and_revocable() {
        let mut registry = AgentHostSessionRegistry::new();
        let a = TransportVerifiedPeer::simulated_after_handshake("S-1-5-21-A").unwrap();
        let sibling = TransportVerifiedPeer::simulated_after_handshake("S-1-5-21-A").unwrap();
        let other = TransportVerifiedPeer::simulated_after_handshake("S-1-5-21-B").unwrap();
        let ticket = registry
            .issue_for_host_mapping(&a, "S-1-5-21-A", "user-a", Duration::from_secs(30))
            .unwrap();
        assert_eq!(
            registry.authorize(&ticket, &a).unwrap().caller.profile_id(),
            "user-a"
        );
        assert!(registry.authorize(&ticket, &sibling).is_err());
        assert!(registry.authorize(&ticket, &other).is_err());
        assert!(registry.revoke(&ticket));
        assert!(registry.authorize(&ticket, &a).is_err());
    }
}
