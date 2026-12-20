//! S1.1K: isolated privileged Windows Agent Host credential handoff proof.
//!
//! Not a shipping Agent IPC endpoint: compiled exclusively in experimental
//! Rust unit tests. The transport is a *separate*, current-user-only named
//! pipe authenticated with SEC-040, and the OS-bound peer SID comes from
//! the Windows named-pipe server handle, NEVER an IPC-supplied userId/SID.
//!
//! This adapter accepts exactly one bounded opaque token frame per connection.
//! The actual Runtime Cloud Session -> Kernel secure handoff is not yet wired.
//! No live token, process account, user profile or installed binary is used.
#![forbid(unsafe_code)]

use std::io::Read;

use ocp_agent_runtime::AgentError;
use ocp_ipc::transport::{AgentPeerProcessEvidence, Connection};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    agent_cloud_principal::{CloudVerifiedHostPrincipal, HostOwnedCloudCredential},
    agent_session_contract::{TransportVerifiedPeer, TrustedWindowsSidVerifier},
};

const MAX_CREDENTIAL_BYTES: usize = 16_384;

pub(crate) struct HostCredentialHandoff {
    // Keep the authenticated, OS-derived peer's pipe handle alive while the
    // one-use credential is validated against the Cloud /v1/me response.
    _connection: Connection,
    peer: TransportVerifiedPeer,
    token: Zeroizing<String>,
    kernel_epoch: Uuid,
}

impl HostCredentialHandoff {
    fn accept(
        mut connection: Connection,
        evidence: AgentPeerProcessEvidence,
        verifier: &impl TrustedWindowsSidVerifier,
    ) -> Result<Self, AgentError> {
        // SID must match the OS process-token evidence before reading a secret.
        let peer = TransportVerifiedPeer::from_os_peer_with_host_verifier(evidence, verifier)?;
        // Test-only blocking read: this synchronous Windows pipe does not
        // support set_recv_timeout(). Production must use an audited async
        // bounded read with disconnect cancellation before Agent IPC is enabled.

        // Unlike ordinary 1-MiB IPC frames, a secret is bounded BEFORE
        // allocating its buffer, and input is zeroized even on parse failure.
        let mut length = [0u8; 4];
        connection
            .read_exact(&mut length)
            .map_err(|_| AgentError::NotFound)?;
        let size = u32::from_be_bytes(length) as usize;
        if !(16..=MAX_CREDENTIAL_BYTES).contains(&size) {
            return Err(AgentError::NotFound);
        }
        let mut bytes = Zeroizing::new(vec![0u8; size]);
        connection
            .read_exact(&mut bytes)
            .map_err(|_| AgentError::NotFound)?;
        // UTF-8 validation happens *before* moving the allocation. If
        // malformed, Zeroizing<Vec<u8>> still owns and wipes all input.
        if std::str::from_utf8(&bytes).is_err() {
            return Err(AgentError::NotFound);
        }
        let token = Zeroizing::new(
            String::from_utf8(std::mem::take(&mut *bytes)).map_err(|_| AgentError::NotFound)?,
        );
        if !token
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"._~-".contains(&ch))
        {
            return Err(AgentError::NotFound);
        }
        Ok(Self {
            _connection: connection,
            peer,
            token,
            kernel_epoch: Uuid::new_v4(),
        })
    }

    fn cloud_principal_for_fixture(&self, endpoint: String) -> CloudVerifiedHostPrincipal<'_> {
        // THIS CONSTRUCTOR IS TEST-ONLY. A real Cloud principal still needs
        // authenticated Runtime login/logout + token ownership proof.
        CloudVerifiedHostPrincipal::fixture(
            HostOwnedCloudCredential::fixture(
                self.peer.os_sid(),
                self.token.as_str(),
                self.kernel_epoch,
            ),
            endpoint,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agent_account_authority::{LiveHostAccountAuthority, TrustedOcpCloudAccountAuthority},
        agent_session_contract::AgentHostSessionRegistry,
    };
    use ocp_ipc::{
        transport::{connect_authenticated, Listener},
        write_frame,
    };
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
        time::Duration,
    };

    const CLOUD_USER: &str = "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10";
    const TOKEN: &str = "s11k-temporary-fixture-credential-123456789";
    const SEC040: &str = "s11k-private-channel-password";

    struct FixtureSidVerifier {
        pid: u32,
        sid: String,
        start: u64,
        refuse: bool,
    }

    impl TrustedWindowsSidVerifier for FixtureSidVerifier {
        fn verified_sid(&self, pid: u32, start: u64) -> Result<String, AgentError> {
            if self.refuse || pid != self.pid || start != self.start {
                Err(AgentError::NotFound)
            } else {
                Ok(self.sid.clone())
            }
        }
    }

    fn cloud_fixture() -> (String, thread::JoinHandle<bool>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let location = format!("http://{}/v1/me", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut received = [0u8; 4096];
                let len = stream.read(&mut received).unwrap();
                let request = String::from_utf8_lossy(&received[..len]);
                let correct = request.starts_with("GET /v1/me HTTP/1.1")
                    && request.to_ascii_lowercase().contains(
                        "authorization: bearer s11k-temporary-fixture-credential-123456789",
                    );
                let body = format!(
                    r#"{{"userId":"{CLOUD_USER}","displayName":"Fixture","createdAt":"2026-01-01T00:00:00Z"}}"#
                );
                let wire = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
                stream.write_all(wire.as_bytes()).unwrap();
                if !correct {
                    return false;
                }
            }
            true
        });
        (location, worker)
    }

    fn private_pipe_pair(
        token: &'static str,
        peer_reject: bool,
    ) -> (
        ocp_ipc::transport::Connection,
        thread::JoinHandle<Result<HostCredentialHandoff, AgentError>>,
    ) {
        let pipe = format!("ocp-s11k-private-{}", Uuid::new_v4());
        let listener = Listener::bind_agent_private(&pipe).unwrap();
        let server = thread::spawn(move || {
            let (connection, evidence) = listener
                .accept_authenticated_agent_peer(SEC040)
                .map_err(|_| AgentError::NotFound)?;
            let verifier = FixtureSidVerifier {
                pid: std::process::id(),
                sid: evidence.os_user_sid().to_owned(),
                start: evidence.process_start_time(),
                refuse: peer_reject,
            };
            HostCredentialHandoff::accept(connection, evidence, &verifier)
        });
        thread::sleep(Duration::from_millis(30));
        let mut client = connect_authenticated(&pipe, SEC040).unwrap();
        if !token.is_empty() {
            write_frame(&mut client, token.as_bytes()).unwrap();
        }
        (client, server)
    }

    #[test]
    fn s11k_private_pipe_real_os_sid_and_cloud_verified_user_bind_to_host_profile() {
        let (endpoint, cloud) = cloud_fixture();
        let (client, server) = private_pipe_pair(TOKEN, false);
        let handoff = server.join().unwrap().unwrap();
        let provider = handoff.cloud_principal_for_fixture(endpoint);
        assert!(
            provider.verify_active(handoff.peer.os_sid()).is_ok(),
            "Cloud fixture must authenticate independently"
        );
        let mut authority = LiveHostAccountAuthority::new();
        let mut sessions = AgentHostSessionRegistry::new();
        let ticket = authority
            .issue(
                &mut sessions,
                &handoff.peer,
                &provider,
                Duration::from_secs(10),
            )
            .unwrap();
        let profile = authority.authorize(&sessions, &ticket, &handoff.peer, &provider);
        assert!(
            profile.is_ok(),
            "the second Cloud verification should retain the same Host profile"
        );
        assert!(cloud.join().unwrap());
        drop(client);
    }

    #[test]
    fn s11k_sid_verifier_refusal_fails_before_credential_read() {
        let (client, server) = private_pipe_pair(TOKEN, true);
        assert!(server.join().unwrap().is_err());
        drop(client);
    }

    #[test]
    fn s11k_oversized_and_malformed_secret_frames_fail_closed() {
        let (client, server) = private_pipe_pair("contains an embedded space", false);
        assert!(server.join().unwrap().is_err());
        drop(client);

        let pipe = format!("ocp-s11k-too-large-{}", Uuid::new_v4());
        let listener = Listener::bind_agent_private(&pipe).unwrap();
        let server = thread::spawn(move || {
            let (conn, evidence) = listener.accept_authenticated_agent_peer(SEC040).unwrap();
            let verifier = FixtureSidVerifier {
                pid: std::process::id(),
                sid: evidence.os_user_sid().to_owned(),
                start: evidence.process_start_time(),
                refuse: false,
            };
            HostCredentialHandoff::accept(conn, evidence, &verifier)
        });
        thread::sleep(Duration::from_millis(30));
        let mut client = connect_authenticated(&pipe, SEC040).unwrap();
        client
            .write_all(&(MAX_CREDENTIAL_BYTES as u32 + 1).to_be_bytes())
            .unwrap();
        assert!(server.join().unwrap().is_err());
    }
}
