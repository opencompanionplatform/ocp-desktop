use ocp_skill_broker::{
    AuditAction, AuthorizationSource, BrokerDecision, BrokerDeny, BrokerError, CapabilityBroker,
    ConsentChoice, ConsentRequirement,
};
use ocp_skill_capability::{
    Access, BrowserAccess, CapabilityManifest, CapabilityRequest, FilesystemScope, NetworkProtocol,
    RiskClass,
};

fn manifest(skill_id: &str) -> CapabilityManifest {
    let json = format!(
        r#"{{
          "schema":"ocp.skill/1",
          "skillId":"{skill_id}",
          "execution":{{"backend":"wasm"}},
          "capabilities":{{
            "network":[{{"host":"api.open-meteo.com","port":443,"protocol":"https"}}],
            "filesystem":[{{"scope":"plugin-data","access":"read"}}],
            "memory":[{{"scope":"relationship","access":"read"}}],
            "clipboard":{{"read":true}},
            "browser":[{{"origin":"https://example.com","access":"automate"}}],
            "computer":{{"observeScreen":true,"controlInput":true}},
            "process":[{{"command":"git.status"}}],
            "mcp":[{{"server":"serena","tools":["find_symbol"]}}],
            "credentials":[{{"provider":"github"}}]
          }}
        }}"#
    );
    CapabilityManifest::parse(&json, skill_id).expect("valid capability manifest")
}

fn weather_request() -> CapabilityRequest {
    CapabilityRequest::Network {
        host: "api.open-meteo.com".into(),
        port: 443,
        protocol: NetworkProtocol::Https,
    }
}

fn low_request() -> CapabilityRequest {
    CapabilityRequest::Filesystem {
        scope: FilesystemScope::PluginData,
        access: Access::Read,
    }
}

fn high_request() -> CapabilityRequest {
    CapabilityRequest::McpTool {
        server: "serena".into(),
        tool: "find_symbol".into(),
    }
}

fn critical_request() -> CapabilityRequest {
    CapabilityRequest::ComputerControlInput
}

fn registered_broker() -> CapabilityBroker {
    let mut broker = CapabilityBroker::new();
    broker
        .register_manifest(manifest("weather"))
        .expect("register weather");
    broker
}

#[test]
fn broker_revalidates_manifests_instead_of_trusting_callers() {
    let mut broker = CapabilityBroker::new();
    let mut invalid = manifest("weather");
    invalid.schema = "ocp.skill/999".into();
    assert!(matches!(
        broker.register_manifest(invalid),
        Err(BrokerError::InvalidManifest(_))
    ));
}

#[test]
fn unknown_skill_and_outside_policy_are_denied() {
    let mut broker = registered_broker();

    assert!(matches!(
        broker.authorize("missing", weather_request()),
        BrokerDecision::Denied(BrokerDeny::UnknownSkill(_))
    ));

    let undeclared = CapabilityRequest::Network {
        host: "evil.example".into(),
        port: 443,
        protocol: NetworkProtocol::Https,
    };
    assert!(matches!(
        broker.authorize("weather", undeclared),
        BrokerDecision::Denied(BrokerDeny::OutsideMachinePolicy(_))
    ));
    assert_eq!(
        broker.audit_events().last().map(|event| event.action),
        Some(AuditAction::PolicyDenied)
    );
}

#[test]
fn low_risk_machine_policy_can_issue_one_shot_permit_without_prompt() {
    let mut broker = registered_broker();
    let permit = match broker.authorize("weather", low_request()) {
        BrokerDecision::Allowed(permit) => permit,
        other => panic!("expected permit, got {other:?}"),
    };
    assert_eq!(permit.risk(), RiskClass::Low);
    assert_eq!(permit.source(), AuthorizationSource::MachinePolicy);

    let call = broker.consume_permit(permit).expect("consume permit");
    assert_eq!(call.skill_id(), "weather");
    assert_eq!(call.source(), AuthorizationSource::MachinePolicy);
}

#[test]
fn medium_risk_allow_once_applies_to_exactly_one_action() {
    let mut broker = registered_broker();
    let prompt = match broker.authorize("weather", weather_request()) {
        BrokerDecision::ConsentRequired(prompt) => prompt,
        other => panic!("expected prompt, got {other:?}"),
    };
    assert_eq!(prompt.risk(), RiskClass::Medium);
    assert_eq!(prompt.requirement(), ConsentRequirement::UserChoice);

    let permit = match broker.resolve_consent(prompt.id(), ConsentChoice::AllowOnce) {
        BrokerDecision::Allowed(permit) => permit,
        other => panic!("expected one-shot permit, got {other:?}"),
    };
    assert_eq!(permit.source(), AuthorizationSource::AllowOnce);
    broker.consume_permit(permit).expect("consume once");

    assert!(matches!(
        broker.authorize("weather", weather_request()),
        BrokerDecision::ConsentRequired(_)
    ));
}

#[test]
fn medium_risk_session_grant_is_reused_until_revoked() {
    let mut broker = registered_broker();
    let prompt = match broker.authorize("weather", weather_request()) {
        BrokerDecision::ConsentRequired(prompt) => prompt,
        other => panic!("expected prompt, got {other:?}"),
    };
    let first = match broker.resolve_consent(prompt.id(), ConsentChoice::AllowSession) {
        BrokerDecision::Allowed(permit) => permit,
        other => panic!("expected session permit, got {other:?}"),
    };
    assert_eq!(first.source(), AuthorizationSource::SessionGrant);
    broker.consume_permit(first).expect("consume first");

    let second = match broker.authorize("weather", weather_request()) {
        BrokerDecision::Allowed(permit) => permit,
        other => panic!("expected reused session grant, got {other:?}"),
    };
    assert_eq!(second.source(), AuthorizationSource::SessionGrant);
    broker.consume_permit(second).expect("consume second");

    assert!(broker.revoke("weather", &weather_request()));
    assert!(matches!(
        broker.authorize("weather", weather_request()),
        BrokerDecision::ConsentRequired(_)
    ));
}

#[test]
fn high_and_critical_risk_are_per_action_and_reject_session_consent() {
    let mut broker = registered_broker();

    for request in [high_request(), critical_request()] {
        let prompt = match broker.authorize("weather", request) {
            BrokerDecision::ConsentRequired(prompt) => prompt,
            other => panic!("expected per-action prompt, got {other:?}"),
        };
        assert_eq!(prompt.requirement(), ConsentRequirement::EveryAction);
        assert!(matches!(
            broker.resolve_consent(prompt.id(), ConsentChoice::AllowSession),
            BrokerDecision::Denied(BrokerDeny::InvalidConsentScope { .. })
        ));
    }
}

#[test]
fn high_risk_allow_once_never_creates_a_session_grant() {
    let mut broker = registered_broker();
    let prompt = match broker.authorize("weather", high_request()) {
        BrokerDecision::ConsentRequired(prompt) => prompt,
        other => panic!("expected prompt, got {other:?}"),
    };
    let permit = match broker.resolve_consent(prompt.id(), ConsentChoice::AllowOnce) {
        BrokerDecision::Allowed(permit) => permit,
        other => panic!("expected allow-once permit, got {other:?}"),
    };
    broker
        .consume_permit(permit)
        .expect("consume high-risk permit");

    assert!(matches!(
        broker.authorize("weather", high_request()),
        BrokerDecision::ConsentRequired(_)
    ));
}

#[test]
fn user_denial_is_audited_and_does_not_grant() {
    let mut broker = registered_broker();
    let prompt = match broker.authorize("weather", weather_request()) {
        BrokerDecision::ConsentRequired(prompt) => prompt,
        other => panic!("expected prompt, got {other:?}"),
    };
    assert_eq!(
        broker.resolve_consent(prompt.id(), ConsentChoice::Deny),
        BrokerDecision::Denied(BrokerDeny::UserDenied)
    );
    assert_eq!(
        broker.audit_events().last().map(|event| event.action),
        Some(AuditAction::UserDenied)
    );
    assert!(matches!(
        broker.authorize("weather", weather_request()),
        BrokerDecision::ConsentRequired(_)
    ));
}

#[test]
fn revocation_invalidates_already_issued_permits_before_execution() {
    let mut broker = registered_broker();
    let permit = match broker.authorize("weather", low_request()) {
        BrokerDecision::Allowed(permit) => permit,
        other => panic!("expected low-risk permit, got {other:?}"),
    };
    let permit_id = permit.id();

    assert!(!broker.revoke("weather", &low_request()));
    assert_eq!(
        broker.consume_permit(permit),
        Err(BrokerDeny::StalePermit(permit_id))
    );
}

#[test]
fn revocation_generation_invalidates_other_pending_prompts_fail_closed() {
    let mut broker = registered_broker();
    let prompt = match broker.authorize("weather", high_request()) {
        BrokerDecision::ConsentRequired(prompt) => prompt,
        other => panic!("expected high-risk prompt, got {other:?}"),
    };

    broker.revoke("weather", &low_request());
    assert_eq!(
        broker.resolve_consent(prompt.id(), ConsentChoice::AllowOnce),
        BrokerDecision::Denied(BrokerDeny::StalePrompt(prompt.id()))
    );
}

#[test]
fn revoke_all_clears_session_grants_and_pending_prompts() {
    let mut broker = registered_broker();
    let prompt = match broker.authorize("weather", weather_request()) {
        BrokerDecision::ConsentRequired(prompt) => prompt,
        other => panic!("expected prompt, got {other:?}"),
    };
    let permit = match broker.resolve_consent(prompt.id(), ConsentChoice::AllowSession) {
        BrokerDecision::Allowed(permit) => permit,
        other => panic!("expected permit, got {other:?}"),
    };
    broker.consume_permit(permit).expect("consume");

    let pending_high = match broker.authorize("weather", high_request()) {
        BrokerDecision::ConsentRequired(prompt) => prompt,
        other => panic!("expected high prompt, got {other:?}"),
    };
    assert!(broker.revoke_all("weather"));
    assert!(matches!(
        broker.resolve_consent(pending_high.id(), ConsentChoice::AllowOnce),
        BrokerDecision::Denied(BrokerDeny::UnknownPrompt(_))
    ));
    assert!(matches!(
        broker.authorize("weather", weather_request()),
        BrokerDecision::ConsentRequired(_)
    ));
}

#[test]
fn grants_are_skill_bound_and_never_cross_to_another_skill() {
    let mut broker = registered_broker();
    broker
        .register_manifest(manifest("weather-copy"))
        .expect("register second skill");

    let prompt = match broker.authorize("weather", weather_request()) {
        BrokerDecision::ConsentRequired(prompt) => prompt,
        other => panic!("expected prompt, got {other:?}"),
    };
    let permit = match broker.resolve_consent(prompt.id(), ConsentChoice::AllowSession) {
        BrokerDecision::Allowed(permit) => permit,
        other => panic!("expected permit, got {other:?}"),
    };
    broker.consume_permit(permit).expect("consume");

    assert!(matches!(
        broker.authorize("weather-copy", weather_request()),
        BrokerDecision::ConsentRequired(_)
    ));
}

#[test]
fn duplicate_pending_requests_reuse_one_prompt_instead_of_spamming_user() {
    let mut broker = registered_broker();
    let first = match broker.authorize("weather", weather_request()) {
        BrokerDecision::ConsentRequired(prompt) => prompt,
        other => panic!("expected prompt, got {other:?}"),
    };
    let second = match broker.authorize("weather", weather_request()) {
        BrokerDecision::ConsentRequired(prompt) => prompt,
        other => panic!("expected prompt, got {other:?}"),
    };
    assert_eq!(first.id(), second.id());
}

#[test]
fn browser_automation_is_high_risk_and_each_action_requires_consent() {
    let mut broker = registered_broker();
    let request = CapabilityRequest::Browser {
        origin: "https://example.com".into(),
        access: BrowserAccess::Automate,
    };
    let prompt = match broker.authorize("weather", request) {
        BrokerDecision::ConsentRequired(prompt) => prompt,
        other => panic!("expected prompt, got {other:?}"),
    };
    assert_eq!(prompt.risk(), RiskClass::High);
    assert_eq!(prompt.requirement(), ConsentRequirement::EveryAction);
}

#[test]
fn audit_sequence_is_monotonic_and_records_permit_consumption() {
    let mut broker = registered_broker();
    let permit = match broker.authorize("weather", low_request()) {
        BrokerDecision::Allowed(permit) => permit,
        other => panic!("expected permit, got {other:?}"),
    };
    broker.consume_permit(permit).expect("consume");

    let events = broker.audit_events();
    assert!(events
        .windows(2)
        .all(|pair| pair[0].sequence < pair[1].sequence));
    assert!(events
        .iter()
        .any(|event| event.action == AuditAction::PermitConsumed));
}
