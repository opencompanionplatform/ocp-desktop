//! S1.1M: Windows *physical pipe* -> Kernel host principal integration.
//! Test-only: real OS peer SID/PID, fake Cloud bearer and disposable localhost
//! /v1/me. Never uses an installed user's CloudSession or Task database.
#![forbid(unsafe_code)]

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
        time::Duration,
    };

    use ocp_agent_runtime::AgentError;
    use ocp_ipc::agent_async::{send_one_time_credential, AsyncAgentListener};
    use uuid::Uuid;

    use crate::{
        agent_account_authority::LiveHostAccountAuthority,
        agent_cloud_principal::{CloudVerifiedHostPrincipal, HostOwnedCloudCredential},
        agent_session_contract::{
            AgentHostSessionRegistry, TransportVerifiedPeer, TrustedWindowsSidVerifier,
        },
    };

    const SEC040: &str = "s11m-agent-private-sec040-fixture-123456789";
    const FAKE_ACCESS: &[u8] = b"s11m-fake-cloud-access-token-for-contract-1234";
    const EXPECTED_USER: &str = "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10";

    struct FixtureHostOsPrincipal {
        pid: u32,
        sid: String,
        start: u64,
    }
    impl TrustedWindowsSidVerifier for FixtureHostOsPrincipal {
        fn verified_sid(&self, pid: u32, start: u64) -> Result<String, AgentError> {
            if self.pid != pid || self.start != start {
                return Err(AgentError::NotFound);
            }
            Ok(self.sid.clone())
        }
    }

    fn mock_cloud(statuses: Vec<u16>) -> (String, thread::JoinHandle<bool>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/v1/me", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            for status in statuses {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut incoming = [0u8; 4096];
                let count = stream.read(&mut incoming).unwrap();
                let request = String::from_utf8_lossy(&incoming[..count]).to_ascii_lowercase();
                if !request.starts_with("get /v1/me http/1.1")
                    || !request.contains(
                        "authorization: bearer s11m-fake-cloud-access-token-for-contract-1234",
                    )
                {
                    return false;
                }
                let body = format!(
                    r#"{{"userId":"{EXPECTED_USER}","displayName":"Integration Fixture","createdAt":"2026-01-01T00:00:00Z"}}"#
                );
                let msg = format!(
                    "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    if status == 200 {"OK"} else {"Unauthorized"},
                    body.len()
                );
                stream.write_all(msg.as_bytes()).unwrap();
            }
            true
        });
        (endpoint, worker)
    }

    fn test_kernel_process() -> ocp_ipc::agent_async::TrustedKernelProcess {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
        let pid = std::process::id();
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[Pid::from_u32(pid)]),
            true,
            ProcessRefreshKind::everything(),
        );
        let proc = system.process(Pid::from_u32(pid)).unwrap();
        let sid = std::ops::Deref::deref(proc.user_id().unwrap()).to_string();
        ocp_ipc::agent_async::TrustedKernelProcess::from_host_launch(pid, proc.start_time(), &sid)
            .unwrap()
    }

    async fn real_private_pipe_and_client() -> ocp_ipc::agent_async::AcceptedAgentCredential {
        let pipe = format!("ocp-s11m-cloud-{}", Uuid::new_v4());
        let listener = AsyncAgentListener::bind(&pipe, Duration::from_secs(2)).unwrap();
        let trusted = test_kernel_process();
        let client =
            send_one_time_credential(&pipe, &trusted, SEC040, FAKE_ACCESS, Duration::from_secs(2));
        let server = listener.accept_credential(SEC040);
        let (client, incoming) = tokio::join!(client, server);
        client.unwrap();
        incoming.unwrap()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn s11m_private_runtime_sender_cloud_verified_kernel_owner() {
        let accepted = real_private_pipe_and_client().await;
        assert_eq!(accepted.peer().process_id(), std::process::id());
        let verifier = FixtureHostOsPrincipal {
            pid: accepted.peer().process_id(),
            sid: accepted.peer().os_user_sid().to_owned(),
            start: accepted.peer().process_start_time(),
        };
        let peer = TransportVerifiedPeer::from_os_peer_with_host_verifier(
            accepted.peer().clone(),
            &verifier,
        )
        .unwrap();

        let bearer = std::str::from_utf8(accepted.credential_bytes()).unwrap();
        let epoch = Uuid::new_v4(); // Kernel-owned; not supplied by IPC
        let (endpoint, cloud) = mock_cloud(vec![200, 200]);
        let provider = CloudVerifiedHostPrincipal::fixture(
            HostOwnedCloudCredential::fixture(peer.os_sid(), bearer, epoch),
            endpoint,
        );
        let mut authority = LiveHostAccountAuthority::new();
        let mut sessions = AgentHostSessionRegistry::new();
        let ticket = authority
            .issue(&mut sessions, &peer, &provider, Duration::from_secs(10))
            .unwrap();
        assert_eq!(
            authority
                .authorize(&sessions, &ticket, &peer, &provider)
                .unwrap()
                .caller
                .profile_id(),
            EXPECTED_USER,
        );
        assert!(cloud.join().unwrap());
        drop(accepted);
        assert_eq!(sessions.revoke_connection(&peer), 1);
        assert!(sessions.authorize(&ticket, &peer).is_err());
        // Still no Live Kernel agent Task endpoint nor user Task DB.
    }

    #[tokio::test(flavor = "current_thread")]
    async fn s11m_cloud_401_after_private_handoff_invalidates_old_epoch() {
        let accepted = real_private_pipe_and_client().await;
        let verifier = FixtureHostOsPrincipal {
            pid: accepted.peer().process_id(),
            sid: accepted.peer().os_user_sid().to_owned(),
            start: accepted.peer().process_start_time(),
        };
        let peer = TransportVerifiedPeer::from_os_peer_with_host_verifier(
            accepted.peer().clone(),
            &verifier,
        )
        .unwrap();
        let bearer = std::str::from_utf8(accepted.credential_bytes()).unwrap();
        let (endpoint, cloud) = mock_cloud(vec![200, 401, 200]);
        let provider = CloudVerifiedHostPrincipal::fixture(
            HostOwnedCloudCredential::fixture(peer.os_sid(), bearer, Uuid::new_v4()),
            endpoint,
        );
        let mut authority = LiveHostAccountAuthority::new();
        let mut sessions = AgentHostSessionRegistry::new();
        let ticket = authority
            .issue(&mut sessions, &peer, &provider, Duration::from_secs(10))
            .unwrap();
        assert!(authority
            .authorize(&sessions, &ticket, &peer, &provider)
            .is_err());
        assert!(
            authority
                .issue(&mut sessions, &peer, &provider, Duration::from_secs(10))
                .is_err(),
            "restored Cloud HTTP 200 must not resurrect revoked session epoch"
        );
        assert!(cloud.join().unwrap());
    }
}
