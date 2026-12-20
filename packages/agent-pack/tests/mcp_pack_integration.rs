//! Sprint 5 vertical contract: Pack permission preview -> separate Broker
//! consent -> one-shot AuthorizedCall -> MCP session; no real connector.
use ocp_agent_pack::{review_pack, AgentPackManifest, McpRequirement};
use ocp_skill_broker::{BrokerDecision, CapabilityBroker, ConsentChoice};
use ocp_skill_capability::{CapabilityManifest, CapabilityRequest};
use ocp_skill_mcp_broker::{
    McpBroker, McpConfigReport, McpRuntimeError, McpServerConfig, McpSession, McpSessionFactory,
    McpToolDescriptor, ResolvedServerConfig, StdioServerConfig,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

struct FixtureSession;
impl McpSession for FixtureSession {
    fn list_tools(&mut self) -> Result<Vec<McpToolDescriptor>, McpRuntimeError> {
        Ok(vec![McpToolDescriptor {
            name: "read-file".into(),
            description: Some("Synthetic, non-production readback".into()),
            input_schema: json!({"type":"object"}),
        }])
    }
    fn call_tool(&mut self, tool: &str, arguments: Value) -> Result<Value, McpRuntimeError> {
        if tool != "read-file" {
            return Err(McpRuntimeError::Protocol("not in fixture".into()));
        }
        Ok(
            json!({"content":[{"type":"text","text":"untrusted fixture"}],
            "argumentsEcho": arguments, "isError":false}),
        )
    }
    fn close(&mut self) {}
}
struct FixtureFactory;
impl McpSessionFactory for FixtureFactory {
    fn connect(
        &self,
        server_id: &str,
        _config: &ResolvedServerConfig,
    ) -> Result<Box<dyn McpSession>, McpRuntimeError> {
        assert_eq!(server_id, "workspace");
        Ok(Box::new(FixtureSession))
    }
}

#[test]
fn s5_pack_does_not_authorize_mcp_until_broker_consumes_consent() {
    let manifest = AgentPackManifest::parse(
        r#"{
        "schema":"ocp.agent-pack/1",
        "packId":"office-pack","version":"0.1.0",
        "skills":["document-summary"],
        "mcpTools":[{"server":"workspace","tool":"read-file"}]
    }"#,
    )
    .unwrap();
    let policy = CapabilityManifest::parse(
        r#"{
        "schema":"ocp.skill/1","skillId":"document-summary",
        "execution":{"backend":"prompt-only"},
        "capabilities":{"mcp":[{"server":"workspace","tools":["read-file"]}]}
    }"#,
        "document-summary",
    )
    .unwrap();
    let available = BTreeSet::from([McpRequirement {
        server: "workspace".into(),
        tool: "read-file".into(),
    }]);
    let preview = review_pack(
        &manifest,
        &BTreeMap::from([("document-summary".into(), policy.clone())]),
        &available,
    )
    .unwrap();
    assert!(preview.ready_for_review);
    assert!(!preview.capabilities_granted);
    assert!(!preview.execution_enabled);

    let mut broker = CapabilityBroker::new();
    broker.register_manifest(policy).unwrap();
    let request = CapabilityRequest::McpTool {
        server: "workspace".into(),
        tool: "read-file".into(),
    };
    let prompt = match broker.authorize("document-summary", request.clone()) {
        BrokerDecision::ConsentRequired(prompt) => prompt,
        other => panic!("unexpected broker decision: {other:?}"),
    };
    // Explicit deny does not create a usable token.
    match broker.resolve_consent(prompt.id(), ConsentChoice::Deny) {
        BrokerDecision::Denied(_) => {}
        other => panic!("consent denial unexpectedly allowed: {other:?}"),
    }
    let prompt = match broker.authorize("document-summary", request) {
        BrokerDecision::ConsentRequired(prompt) => prompt,
        other => panic!("expected a fresh consent prompt: {other:?}"),
    };
    let permit = match broker.resolve_consent(prompt.id(), ConsentChoice::AllowOnce) {
        BrokerDecision::Allowed(permit) => permit,
        other => panic!("consent not issued: {other:?}"),
    };
    let authorized = broker.consume_permit(permit).unwrap();

    let root = std::env::temp_dir().join(format!("ocp-s5-mcp-pack-{}", std::process::id()));
    let _ = fs::create_dir_all(&root);
    let report = McpConfigReport {
        servers: BTreeMap::from([(
            "workspace".into(),
            McpServerConfig::Stdio(StdioServerConfig {
                command: "synthetic-server".into(),
                args: vec![],
                env: BTreeMap::new(),
                cwd: None,
            }),
        )]),
        rejected: vec![],
    };
    let mut mcp = McpBroker::new(root.clone(), root.join("data"), report, FixtureFactory);
    let output = mcp
        .call_tool(authorized, json!({"path":"notes.md"}))
        .unwrap();
    assert_eq!(output.source, "mcp:workspace/read-file");
    assert_eq!(output.payload["content"][0]["text"], "untrusted fixture");
    assert!(!output.is_error);
    assert_eq!(mcp.active_session_count(), 1);
    mcp.close_all();
    assert_eq!(mcp.active_session_count(), 0);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn s5_pack_declared_connector_without_skill_capability_fails_closed() {
    let manifest = AgentPackManifest::parse(
        r#"{
        "schema":"ocp.agent-pack/1","packId":"office-pack",
        "version":"0.1.0","skills":["document-summary"],
        "mcpTools":[{"server":"workspace","tool":"read-file"}]
    }"#,
    )
    .unwrap();
    let denied_policy = CapabilityManifest::parse(
        r#"{
        "schema":"ocp.skill/1","skillId":"document-summary",
        "execution":{"backend":"prompt-only"},"capabilities":{}
    }"#,
        "document-summary",
    )
    .unwrap();
    assert!(review_pack(
        &manifest,
        &BTreeMap::from([("document-summary".into(), denied_policy)]),
        &BTreeSet::from([McpRequirement {
            server: "workspace".into(),
            tool: "read-file".into()
        }]),
    )
    .is_err());
}
