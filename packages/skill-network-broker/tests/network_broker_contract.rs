use ocp_skill_broker::{BrokerDecision, CapabilityBroker, ConsentChoice};
use ocp_skill_capability::CapabilityManifest;
use ocp_skill_network_broker::{
    request_for_url, HttpResponse, HttpTransport, NetworkBroker, NetworkBrokerError,
};
use url::Url;

#[derive(Debug, Clone)]
struct FakeTransport {
    response: HttpResponse,
}

impl HttpTransport for FakeTransport {
    fn get(
        &self,
        _url: &Url,
        _max_response_bytes: usize,
    ) -> Result<HttpResponse, NetworkBrokerError> {
        Ok(self.response.clone())
    }
}

fn manifest() -> CapabilityManifest {
    CapabilityManifest::parse(
        r#"{
          "schema":"ocp.skill/1",
          "skillId":"weather",
          "execution":{"backend":"prompt-only"},
          "capabilities":{"network":[{"host":"api.open-meteo.com","port":443,"protocol":"https"}]},
          "limits":{"memoryMb":32,"timeoutMs":3000,"maxOutputBytes":65536,"maxConcurrency":1,"maxEventsPerSecond":10}
        }"#,
        "weather",
    )
    .expect("manifest")
}

fn authorized_call() -> ocp_skill_broker::AuthorizedCall {
    let mut broker = CapabilityBroker::new();
    broker.register_manifest(manifest()).expect("register");
    let (_, request) =
        request_for_url("https://api.open-meteo.com/v1/forecast?latitude=1&longitude=2")
            .expect("request");
    let prompt = match broker.authorize("weather", request) {
        BrokerDecision::ConsentRequired(prompt) => prompt,
        other => panic!("expected consent prompt, got {other:?}"),
    };
    let permit = match broker.resolve_consent(prompt.id(), ConsentChoice::AllowOnce) {
        BrokerDecision::Allowed(permit) => permit,
        other => panic!("expected one-shot permit, got {other:?}"),
    };
    broker.consume_permit(permit).expect("authorized call")
}

#[test]
fn exact_origin_authorization_allows_only_matching_host_protocol_and_port() {
    let transport = FakeTransport {
        response: HttpResponse {
            status: 200,
            body: br#"{"ok":true}"#.to_vec(),
            content_type: Some("application/json".into()),
        },
    };
    let network = NetworkBroker::new(transport);
    let response = network
        .execute_get(
            authorized_call(),
            "https://api.open-meteo.com/v1/forecast?latitude=1&longitude=2",
            4096,
        )
        .expect("allowed request");
    assert_eq!(response.status, 200);
}

#[test]
fn permit_cannot_be_retargeted_to_another_host() {
    let network = NetworkBroker::new(FakeTransport {
        response: HttpResponse {
            status: 200,
            body: Vec::new(),
            content_type: None,
        },
    });
    let error = network
        .execute_get(authorized_call(), "https://example.com/steal", 4096)
        .expect_err("retarget must fail");
    assert_eq!(error, NetworkBrokerError::AuthorizationMismatch);
}

#[test]
fn one_shot_network_authorization_rejects_scheme_and_port_changes() {
    let network = NetworkBroker::new(FakeTransport {
        response: HttpResponse {
            status: 200,
            body: Vec::new(),
            content_type: None,
        },
    });
    for target in [
        "http://api.open-meteo.com/v1/forecast",
        "https://api.open-meteo.com:8443/v1/forecast",
    ] {
        let error = network
            .execute_get(authorized_call(), target, 4096)
            .expect_err("a grant for HTTPS:443 cannot be reused for another origin");
        assert_eq!(error, NetworkBrokerError::AuthorizationMismatch);
    }
}

#[test]
fn redirects_are_fail_closed_instead_of_followed_to_a_new_origin() {
    let network = NetworkBroker::new(FakeTransport {
        response: HttpResponse {
            status: 302,
            body: Vec::new(),
            content_type: None,
        },
    });
    let error = network
        .execute_get(
            authorized_call(),
            "https://api.open-meteo.com/v1/forecast",
            4096,
        )
        .expect_err("redirect must fail");
    assert_eq!(error, NetworkBrokerError::RedirectBlocked(302));
}

#[test]
fn response_limit_is_enforced_even_if_transport_misbehaves() {
    let network = NetworkBroker::new(FakeTransport {
        response: HttpResponse {
            status: 200,
            body: vec![0; 65],
            content_type: None,
        },
    });
    let error = network
        .execute_get(
            authorized_call(),
            "https://api.open-meteo.com/v1/forecast",
            64,
        )
        .expect_err("oversized response must fail");
    assert_eq!(
        error,
        NetworkBrokerError::ResponseTooLarge {
            limit: 64,
            actual: 65
        }
    );
}

#[test]
fn ip_literal_and_localhost_targets_are_rejected_before_transport() {
    assert!(matches!(
        request_for_url("https://127.0.0.1/private"),
        Err(NetworkBrokerError::IpLiteralNotAllowed(_))
    ));
    assert!(matches!(
        request_for_url("https://[::1]/private"),
        Err(NetworkBrokerError::IpLiteralNotAllowed(_))
    ));
    assert_eq!(
        request_for_url("https://localhost/admin").unwrap_err(),
        NetworkBrokerError::LocalTargetNotAllowed("localhost".into())
    );
    assert_eq!(
        request_for_url("https://api.localhost/admin").unwrap_err(),
        NetworkBrokerError::LocalTargetNotAllowed("api.localhost".into())
    );
}

#[test]
fn url_credentials_fragments_and_non_http_schemes_are_rejected() {
    assert_eq!(
        request_for_url("https://user:secret@api.open-meteo.com/v1/forecast").unwrap_err(),
        NetworkBrokerError::CredentialsInUrl
    );
    assert_eq!(
        request_for_url("https://api.open-meteo.com/v1/forecast#secret").unwrap_err(),
        NetworkBrokerError::FragmentNotAllowed
    );
    assert!(matches!(
        request_for_url("file:///etc/passwd"),
        Err(NetworkBrokerError::UnsupportedScheme(_))
    ));
}
