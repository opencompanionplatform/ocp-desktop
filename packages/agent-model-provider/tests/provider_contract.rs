use ocp_agent_model_provider::{
    AgentModelError, AgentModelRequest, ModelCapability, OcpModelProvider, RouterModelProvider,
};
use ocp_event_bus::InProcessBus;
use ocp_llm_router::{
    adapter::{LocalEchoAdapter, ProviderError, ScriptedAdapter, ScriptedOutcome},
    types::{Capability, CostClass, LatencyClass, Locality, ModelInfo, ProviderCapabilities},
    InMemoryConsentStore, InMemoryCredentialStore, Router,
};
use uuid::Uuid;

fn caps(name: &str, locality: Locality) -> ProviderCapabilities {
    ProviderCapabilities {
        provider_id: name.into(),
        locality,
        capabilities: vec![Capability::Chat],
        streaming: false,
        context_window: 8_192,
        latency_class: LatencyClass::Interactive,
        cost_class: CostClass::Metered,
        models: vec![ModelInfo {
            model_id: "configured-by-host".into(),
            capabilities: vec![Capability::Chat],
            streaming: false,
        }],
    }
}

fn fixture_router(local: bool, cloud: bool, local_fails: bool) -> Router {
    let mut router = Router::new(
        InProcessBus::new(),
        Box::new(InMemoryConsentStore::new()),
        Box::new(InMemoryCredentialStore::new()),
    );
    if local {
        if local_fails {
            router.register_provider(Box::new(ScriptedAdapter::new(
                caps("local", Locality::Local),
                vec![ScriptedOutcome::Err(ProviderError::Unreachable)],
            )));
        } else {
            router.register_provider(Box::new(LocalEchoAdapter::new(caps(
                "local",
                Locality::Local,
            ))));
        }
    }
    if cloud {
        router.register_provider(Box::new(ScriptedAdapter::new(
            caps("cloud", Locality::Cloud),
            vec![ScriptedOutcome::Ok("cloud mocked success")],
        )));
    }
    let providers: Vec<&str> = match (local, cloud) {
        (true, true) => vec!["local", "cloud"],
        (true, false) => vec!["local"],
        (false, true) => vec!["cloud"],
        _ => vec![],
    };
    router.register_chain(Capability::Chat, CostClass::Metered, &providers);
    router
}

fn req(cloud: bool) -> AgentModelRequest<'static> {
    AgentModelRequest {
        task_id: Uuid::new_v4(),
        correlation_id: Uuid::new_v4(),
        capability: ModelCapability::Summarize,
        input: "Only summarize tagged facts.",
        max_output_tokens: 128,
        request_cloud: cloud,
    }
}

#[test]
fn local_adapter_uses_neutral_agent_model_contract_without_provider_types() {
    let mut model = RouterModelProvider::local_only(fixture_router(true, true, false));
    let output = model.generate(&req(true)).unwrap();
    assert_eq!(output.provider_id, "local");
    assert_eq!(output.fallback_depth, 0);
    assert!(output.text.contains("local echo"));
}

#[test]
fn cloud_requires_both_explicit_host_authorization_and_per_request_intent() {
    let mut model = RouterModelProvider::local_only(fixture_router(false, true, false));
    assert!(matches!(
        model.generate(&req(true)),
        Err(AgentModelError::Unavailable)
    ));
    model.set_host_cloud_authorized(true);
    assert!(matches!(
        model.generate(&req(false)),
        Err(AgentModelError::Unavailable)
    ));
    let response = model.generate(&req(true)).unwrap();
    assert_eq!(response.provider_id, "cloud");
    assert_eq!(response.text, "cloud mocked success");
    model.set_host_cloud_authorized(false);
    assert!(matches!(
        model.generate(&req(true)),
        Err(AgentModelError::Unavailable)
    ));
}

#[test]
fn healthy_local_failure_falls_back_to_cloud_only_with_authorization() {
    let mut model = RouterModelProvider::local_only(fixture_router(true, true, true));
    model.set_host_cloud_authorized(true);
    let response = model.generate(&req(true)).unwrap();
    assert_eq!(response.provider_id, "cloud");
    assert_eq!(response.fallback_depth, 1);
}

#[test]
fn invalid_requests_rejected_before_invoking_provider() {
    let mut model = RouterModelProvider::local_only(fixture_router(true, false, false));
    let mut input = req(false);
    input.task_id = Uuid::nil();
    assert!(matches!(
        model.generate(&input),
        Err(AgentModelError::InvalidRequest)
    ));
    input.task_id = Uuid::new_v4();
    input.max_output_tokens = 0;
    assert!(matches!(
        model.generate(&input),
        Err(AgentModelError::InvalidRequest)
    ));
    input.max_output_tokens = 128;
    input.input = "\0forged";
    assert!(matches!(
        model.generate(&input),
        Err(AgentModelError::InvalidRequest)
    ));
}
