use ocp_skill_broker::{AuthorizedCall, BrokerDecision, CapabilityBroker, ConsentChoice};
use ocp_skill_capability::{CapabilityManifest, CapabilityRequest};
use ocp_skill_host_executor::HostSkillExecutor;
use ocp_skill_mcp_broker::{
    McpSession, McpSessionFactory, McpToolDescriptor, ResolvedServerConfig,
};
use ocp_skill_runtime::{ProcessSkillExecutor, SkillExecutor};
use serde_json::{json, Value};
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tempfile::TempDir;

#[derive(Clone)]
struct FakeFactory {
    calls: Arc<Mutex<Vec<String>>>,
    advertised: Vec<String>,
    payload: Value,
}

impl McpSessionFactory for FakeFactory {
    fn connect(
        &self,
        server_id: &str,
        _config: &ResolvedServerConfig,
    ) -> Result<Box<dyn McpSession>, ocp_skill_mcp_broker::McpRuntimeError> {
        if server_id != "serena" {
            return Err(ocp_skill_mcp_broker::McpRuntimeError::ServerNotConfigured(
                server_id.to_owned(),
            ));
        }
        Ok(Box::new(FakeSession {
            calls: Arc::clone(&self.calls),
            advertised: self.advertised.clone(),
            payload: self.payload.clone(),
        }))
    }
}

struct FakeSession {
    calls: Arc<Mutex<Vec<String>>>,
    advertised: Vec<String>,
    payload: Value,
}

impl McpSession for FakeSession {
    fn list_tools(
        &mut self,
    ) -> Result<Vec<McpToolDescriptor>, ocp_skill_mcp_broker::McpRuntimeError> {
        Ok(self
            .advertised
            .iter()
            .map(|name| McpToolDescriptor {
                name: name.clone(),
                description: Some("fixture".into()),
                input_schema: json!({"type":"object"}),
            })
            .collect())
    }

    fn call_tool(
        &mut self,
        tool: &str,
        _arguments: Value,
    ) -> Result<Value, ocp_skill_mcp_broker::McpRuntimeError> {
        self.calls.lock().unwrap().push(tool.to_owned());
        Ok(self.payload.clone())
    }

    fn close(&mut self) {}
}

struct Fixture {
    _temp: TempDir,
    root: PathBuf,
    data: PathBuf,
}

fn fixture() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("skill");
    let data = temp.path().join("data");
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("mcp.json"),
        r#"{
          "$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
          "mcpServers":{
            "serena":{
              "type":"stdio",
              "command":"fake-mcp",
              "args":[],
              "cwd":"${PLUGIN_DATA}"
            }
          }
        }"#,
    )
    .unwrap();
    Fixture {
        _temp: temp,
        root,
        data,
    }
}

fn authorized_call(skill_id: &str, server: &str, tool: &str) -> AuthorizedCall {
    let manifest_json = format!(
        r#"{{
          "schema":"ocp.skill/1",
          "skillId":"{skill_id}",
          "execution":{{"backend":"prompt-only"}},
          "capabilities":{{"mcp":[{{"server":"{server}","tools":["{tool}"]}}]}}
        }}"#
    );
    let manifest = CapabilityManifest::parse(&manifest_json, skill_id).unwrap();
    let mut broker = CapabilityBroker::new();
    broker.register_manifest(manifest).unwrap();
    let request = CapabilityRequest::McpTool {
        server: server.to_owned(),
        tool: tool.to_owned(),
    };
    let prompt = match broker.authorize(skill_id, request) {
        BrokerDecision::ConsentRequired(prompt) => prompt,
        other => panic!("expected MCP consent, got {other:?}"),
    };
    let permit = match broker.resolve_consent(prompt.id(), ConsentChoice::AllowOnce) {
        BrokerDecision::Allowed(permit) => permit,
        other => panic!("expected one-shot MCP permit, got {other:?}"),
    };
    broker.consume_permit(permit).unwrap()
}

fn host(
    fixture: &Fixture,
    advertised: Vec<String>,
    payload: Value,
) -> (HostSkillExecutor<FakeFactory>, Arc<Mutex<Vec<String>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let factory = FakeFactory {
        calls: Arc::clone(&calls),
        advertised,
        payload,
    };
    let process = ProcessSkillExecutor::new(fixture.root.join("missing-worker"));
    (
        HostSkillExecutor::new(process, fixture.data.clone(), factory),
        calls,
    )
}

#[test]
fn exact_authorized_call_reaches_mcp_broker_and_result_stays_structured() {
    let fixture = fixture();
    let (mut host, calls) = host(
        &fixture,
        vec!["find_symbol".into()],
        json!({"content":[{"type":"text","text":"Thing"}]}),
    );
    assert!(!host.is_started("mcp-tool"));

    let result = host
        .execute_mcp(
            authorized_call("mcp-tool", "serena", "find_symbol"),
            &fixture.root,
            json!({"name":"Thing"}),
            4096,
        )
        .unwrap();

    assert_eq!(result["schema"], "ocp.mcp-tool-result/1");
    assert_eq!(result["source"], "mcp:serena/find_symbol");
    assert_eq!(result["isError"], false);
    assert_eq!(calls.lock().unwrap().as_slice(), ["find_symbol"]);
    assert!(host.is_started("mcp-tool"));
    assert!(!host.is_started("other-skill"));
    assert_eq!(host.active_mcp_skill_count(), 1);
}

#[test]
fn authorized_but_unadvertised_tool_is_denied_before_tool_call() {
    let fixture = fixture();
    let (mut host, calls) = host(
        &fixture,
        vec!["get_symbols_overview".into()],
        json!({"content":[]}),
    );

    let error = host
        .execute_mcp(
            authorized_call("mcp-tool", "serena", "find_symbol"),
            &fixture.root,
            json!({"name":"Thing"}),
            4096,
        )
        .unwrap_err();

    assert!(error.contains("did not advertise"), "{error}");
    assert!(calls.lock().unwrap().is_empty());
}

#[test]
fn mcp_result_limit_is_enforced_by_host_broker() {
    let fixture = fixture();
    let (mut host, _calls) = host(
        &fixture,
        vec!["find_symbol".into()],
        json!({"content":"x".repeat(2048)}),
    );

    let error = host
        .execute_mcp(
            authorized_call("mcp-tool", "serena", "find_symbol"),
            &fixture.root,
            json!({}),
            128,
        )
        .unwrap_err();

    assert!(error.contains("result") && error.contains("128"), "{error}");
}

#[test]
fn one_skill_id_cannot_be_rebound_to_another_root() {
    let first = fixture();
    let second = fixture();
    let (mut host, _calls) = host(&first, vec!["find_symbol".into()], json!({"content":[]}));

    host.execute_mcp(
        authorized_call("mcp-tool", "serena", "find_symbol"),
        &first.root,
        json!({}),
        4096,
    )
    .unwrap();

    let error = host
        .execute_mcp(
            authorized_call("mcp-tool", "serena", "find_symbol"),
            &second.root,
            json!({}),
            4096,
        )
        .unwrap_err();

    assert!(error.contains("rebound"), "{error}");
}
