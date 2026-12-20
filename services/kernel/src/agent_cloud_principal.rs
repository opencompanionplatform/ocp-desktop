//! S1.1J: on-demand OCP Cloud /v1/me verification contract.
//!
//! Compiled only for agent-task-experimental Rust tests. No production
//! listener, bearer token transfer, account resolver, polling or persistence.
//! The server-supplied userId is authoritative; client-side signedIn/userId
//! fields, even with a valid SEC-040 IPC token, are never enough.
#![forbid(unsafe_code)]

use std::io::Read;
use std::time::{Duration, Instant};

use ocp_agent_runtime::AgentError;
use serde::Deserialize;
use uuid::Uuid;

use crate::agent_account_authority::{TrustedOcpCloudAccountAuthority, VerifiedAccountEvidence};

const OCP_CLOUD_ME_URL: &str =
    "https://cpetxqbqyrtpppbicdbw.supabase.co/functions/v1/cloud-api/v1/me";
const MAX_PROFILE_BYTES: u64 = 4_096;
const MAX_TOKEN_BYTES: usize = 16_384;
const MAX_PROOF_TTL: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CloudMeResponse {
    user_id: String,
    display_name: String,
    created_at: String,
}

/// An independently hosted /v1/me HTTP response, with fixed size and shape.
/// Accepts only status 200; redirects, 401, 403, malformed or oversized bodies
/// always deny. Invalid server JSON is never logged to avoid secret leakage.
fn parse_cloud_me(status: u16, bytes: &[u8]) -> Result<String, AgentError> {
    if status != 200 || bytes.len() > MAX_PROFILE_BYTES as usize {
        return Err(AgentError::NotFound);
    }
    let body: CloudMeResponse = serde_json::from_slice(bytes).map_err(|_| AgentError::NotFound)?;
    let user_id = Uuid::parse_str(&body.user_id).map_err(|_| AgentError::NotFound)?;
    if body.user_id != user_id.to_string()
        || body.display_name.trim().is_empty()
        || body.display_name.len() > 200
        || body.created_at.len() > 80
    {
        return Err(AgentError::NotFound);
    }
    Ok(user_id.to_string())
}

/// Only a trusted Host integration should own a credential and bind it to a
/// peer SID. This reference must never be built from Task JSON, Soul, model
/// output, a RuntimeSnapshot or unauthenticated IPC data.
pub(crate) struct HostOwnedCloudCredential<'a> {
    os_sid: &'a str,
    access_token: &'a str,
    session_epoch: Uuid,
}

impl<'a> HostOwnedCloudCredential<'a> {
    /// Test-only constructor. Production requires a Host/OS credential
    /// channel with explicit provenance and logout/revocation callback.
    #[cfg(test)]
    pub(crate) fn fixture(os_sid: &'a str, token: &'a str, session_epoch: Uuid) -> Self {
        Self {
            os_sid,
            access_token: token,
            session_epoch,
        }
    }
}

/// Actual HTTPS client that uses the same Cloud /v1/me handler already used
/// by OCP Store. Only instantiated on demand under Rust test feature.
struct OcpCloudMeClient {
    agent: ureq::Agent,
    endpoint: String,
}

impl OcpCloudMeClient {
    fn new() -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(3)))
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .proxy(ureq::Proxy::try_from_env())
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .provider(ureq::tls::TlsProvider::NativeTls)
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            )
            .build()
            .new_agent();
        Self {
            agent,
            endpoint: OCP_CLOUD_ME_URL.to_owned(),
        }
    }

    fn verify(&self, token: &str) -> Result<String, AgentError> {
        if token.len() < 16
            || token.len() > MAX_TOKEN_BYTES
            || !token
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || b"._~-".contains(&ch))
        {
            return Err(AgentError::NotFound);
        }
        let mut response = self
            .agent
            .get(&self.endpoint)
            .header("Authorization", &format!("Bearer {token}"))
            .header("Accept", "application/json")
            .call()
            .map_err(|_| AgentError::NotFound)?;
        let status = response.status().as_u16();
        if status != 200 {
            return Err(AgentError::NotFound);
        }
        if !response
            .headers()
            .get("Content-Type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(';')
                    .next()
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"))
            })
        {
            return Err(AgentError::NotFound);
        }
        let mut bytes = Vec::new();
        response
            .body_mut()
            .as_reader()
            .take(MAX_PROFILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| AgentError::NotFound)?;
        parse_cloud_me(status, &bytes)
    }

    #[cfg(test)]
    fn for_test_loopback(endpoint: String) -> Self {
        // A unit test may exercise the HTTP adapter using a local fixture;
        // production construction is HTTPS-only and endpoint-pinned above.
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(3)))
            .max_redirects(0)
            .http_status_as_error(false)
            .proxy(None)
            .build()
            .new_agent();
        Self { agent, endpoint }
    }
}

/// Host-owned input is paired with an independently validated Cloud response.
/// The OS SID is inherited from the trusted connection handler, not Cloud.
/// The session UUID is host-generated, not a field from /v1/me.
pub(crate) struct CloudVerifiedHostPrincipal<'a> {
    credential: HostOwnedCloudCredential<'a>,
    client: OcpCloudMeClient,
}

impl<'a> CloudVerifiedHostPrincipal<'a> {
    #[cfg(test)]
    pub(crate) fn fixture(credential: HostOwnedCloudCredential<'a>, endpoint: String) -> Self {
        Self {
            credential,
            client: OcpCloudMeClient::for_test_loopback(endpoint),
        }
    }

    /// This is intentionally *not* called from Kernel production boot.
    pub(crate) fn new_for_test_only(credential: HostOwnedCloudCredential<'a>) -> Self {
        Self {
            credential,
            client: OcpCloudMeClient::new(),
        }
    }
}

impl TrustedOcpCloudAccountAuthority for CloudVerifiedHostPrincipal<'_> {
    fn verify_active(&self, os_sid: &str) -> Result<Option<VerifiedAccountEvidence>, AgentError> {
        if os_sid != self.credential.os_sid
            || !os_sid.starts_with("S-1-")
            || self.credential.session_epoch.is_nil()
        {
            return Err(AgentError::NotFound);
        }
        let cloud_user_id = self.client.verify(self.credential.access_token)?;
        Ok(Some(VerifiedAccountEvidence {
            windows_sid: os_sid.to_owned(),
            profile_id: cloud_user_id.clone(),
            cloud_user_id,
            authenticated_session_id: self.credential.session_epoch,
            verified_until: Instant::now() + MAX_PROOF_TTL,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_account_authority::LiveHostAccountAuthority;
    use crate::agent_session_contract::{AgentHostSessionRegistry, TransportVerifiedPeer};
    use std::net::TcpListener;
    use std::thread;

    const CLOUD_USER: &str = "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10";
    const TEST_TOKEN: &str = "test-only-long-bearer-token-123456789";

    fn mock_cloud(payload: String, statuses: Vec<u16>) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral cloud fixture");
        let address = listener.local_addr().unwrap();
        let worker = thread::spawn(move || {
            let mut captured = String::new();
            for status in statuses {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = [0u8; 4096];
                let count = stream.read(&mut request).unwrap();
                let text = String::from_utf8_lossy(&request[..count]);
                let valid = text.starts_with("GET /v1/me HTTP/1.1")
                    && text
                        .to_ascii_lowercase()
                        .contains("authorization: bearer test-only-long-bearer-token-123456789");
                let response = format!(
                "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                if status == 200 { "OK" } else { "Unauthorized" },
                payload.len()
            );
                use std::io::Write;
                stream.write_all(response.as_bytes()).unwrap();
                captured = if valid {
                    "expected bearer sent to mock server".to_owned()
                } else {
                    "wrong request".to_owned()
                };
            }
            captured
        });
        (format!("http://{address}/v1/me"), worker)
    }

    #[test]
    fn s11j_cloud_response_accepts_only_bounded_valid_user_identity() {
        let valid = format!(
            r#"{{"userId":"{CLOUD_USER}","displayName":"Example","createdAt":"2026-01-01T00:00:00Z"}}"#
        );
        assert_eq!(parse_cloud_me(200, valid.as_bytes()).unwrap(), CLOUD_USER);
        for status in [201, 302, 401, 403, 500] {
            assert!(parse_cloud_me(status, valid.as_bytes()).is_err());
        }
        for text in [
            r#"{"userId":"not-uuid","displayName":"Example","createdAt":"2026-01-01"}"#,
            r#"{"userId":"018f9f25-6a5d-7f31-8d5f-b3904c3b6b10"}"#,
            r#"{"userId":"018f9f25-6a5d-7f31-8d5f-b3904c3b6b10","displayName":"Example","createdAt":"2026","accessToken":"injected"}"#,
        ] {
            assert!(parse_cloud_me(200, text.as_bytes()).is_err());
        }
        assert!(parse_cloud_me(200, &vec![b' '; MAX_PROFILE_BYTES as usize + 1]).is_err());
    }

    #[test]
    fn s11j_real_local_http_verification_binds_cloud_user_to_host_sid() {
        let valid = format!(
            r#"{{"userId":"{CLOUD_USER}","displayName":"Example","createdAt":"2026-01-01T00:00:00Z"}}"#
        );
        let (endpoint, worker) = mock_cloud(valid, vec![200, 200]);
        let provider = CloudVerifiedHostPrincipal::fixture(
            HostOwnedCloudCredential::fixture("S-1-5-21-1100", TEST_TOKEN, Uuid::new_v4()),
            endpoint,
        );
        let peer = TransportVerifiedPeer::simulated_after_handshake("S-1-5-21-1100").unwrap();
        let mut host = LiveHostAccountAuthority::new();
        let mut sessions = AgentHostSessionRegistry::new();
        let ticket = host
            .issue(&mut sessions, &peer, &provider, Duration::from_secs(10))
            .unwrap();
        assert_eq!(
            host.authorize(&sessions, &ticket, &peer, &provider)
                .unwrap()
                .caller
                .profile_id(),
            CLOUD_USER
        );
        assert_eq!(
            worker.join().unwrap(),
            "expected bearer sent to mock server"
        );
    }

    #[test]
    fn s11j_rejected_cloud_response_denies_login() {
        let (endpoint, worker) = mock_cloud(
            r#"{"error":{"code":"authentication_required"}}"#.into(),
            vec![401],
        );
        let provider = CloudVerifiedHostPrincipal::fixture(
            HostOwnedCloudCredential::fixture("S-1-5-21-1100", TEST_TOKEN, Uuid::new_v4()),
            endpoint,
        );
        let peer = TransportVerifiedPeer::simulated_after_handshake("S-1-5-21-1100").unwrap();
        let mut host = LiveHostAccountAuthority::new();
        let mut sessions = AgentHostSessionRegistry::new();
        assert!(host
            .issue(&mut sessions, &peer, &provider, Duration::from_secs(10))
            .is_err());
        assert_eq!(
            worker.join().unwrap(),
            "expected bearer sent to mock server"
        );
    }

    #[test]
    fn s11j_pinned_https_constructor_does_not_contact_cloud_for_invalid_token() {
        let provider =
            CloudVerifiedHostPrincipal::new_for_test_only(HostOwnedCloudCredential::fixture(
                "S-1-5-21-1100",
                "invalid token contains whitespace",
                Uuid::new_v4(),
            ));
        // Proves real HTTPS constructor is available but refuses malformed
        // tokens before issuing any network request or writing a credential.
        assert!(provider.verify_active("S-1-5-21-1100").is_err());
        assert_eq!(provider.client.endpoint, OCP_CLOUD_ME_URL);
    }

    #[test]
    fn s11j_cloud_token_revocation_fails_closed_and_old_epoch_cannot_return() {
        let valid = format!(
            r#"{{"userId":"{CLOUD_USER}","displayName":"Example","createdAt":"2026-01-01T00:00:00Z"}}"#
        );
        // First authorized operation succeeds, next Cloud response is 401;
        // even if the same token later receives 200, its old session epoch
        // may not resurrect previously revoked Agent privileges.
        let (endpoint, worker) = mock_cloud(valid, vec![200, 401, 200]);
        let provider = CloudVerifiedHostPrincipal::fixture(
            HostOwnedCloudCredential::fixture("S-1-5-21-1100", TEST_TOKEN, Uuid::new_v4()),
            endpoint,
        );
        let peer = TransportVerifiedPeer::simulated_after_handshake("S-1-5-21-1100").unwrap();
        let mut host = LiveHostAccountAuthority::new();
        let mut sessions = AgentHostSessionRegistry::new();
        let ticket = host
            .issue(&mut sessions, &peer, &provider, Duration::from_secs(10))
            .unwrap();
        assert!(host
            .authorize(&sessions, &ticket, &peer, &provider)
            .is_err());
        assert!(host
            .issue(&mut sessions, &peer, &provider, Duration::from_secs(10))
            .is_err());
        assert_eq!(
            worker.join().unwrap(),
            "expected bearer sent to mock server"
        );
    }

    #[test]
    fn s11j_redirect_is_denied_without_following_location() {
        let valid = format!(
            r#"{{"userId":"{CLOUD_USER}","displayName":"Example","createdAt":"2026-01-01T00:00:00Z"}}"#
        );
        let (endpoint, worker) = mock_cloud(valid, vec![302]);
        let provider = CloudVerifiedHostPrincipal::fixture(
            HostOwnedCloudCredential::fixture("S-1-5-21-1100", TEST_TOKEN, Uuid::new_v4()),
            endpoint,
        );
        assert!(provider.verify_active("S-1-5-21-1100").is_err());
        assert_eq!(
            worker.join().unwrap(),
            "expected bearer sent to mock server"
        );
    }

    #[test]
    fn s11j_wrong_os_sid_and_malformed_bearer_denied_without_http() {
        let provider = CloudVerifiedHostPrincipal::fixture(
            HostOwnedCloudCredential::fixture(
                "S-1-5-21-1100",
                "in valid\r\nbearer",
                Uuid::new_v4(),
            ),
            "http://127.0.0.1:1/v1/me".into(),
        );
        assert!(provider.verify_active("S-1-5-21-1101").is_err());
        assert!(provider.verify_active("S-1-5-21-1100").is_err());
    }
}
