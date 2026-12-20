use ocp_skill_broker::{AuthorizedCall, ConsentChoice};
use ocp_skill_capability::{CapabilityRequest, ExecutionBackend, RiskClass};
use ocp_skill_runtime::{
    ExecutionAuthorization, InvocationOutcome, RuntimeError, SkillExecutor, SkillRuntime,
    ToolBinding,
};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

#[derive(Default)]
struct FakeExecutor {
    started: Vec<String>,
}

impl SkillExecutor for FakeExecutor {
    fn execute(
        &mut self,
        authorization: ExecutionAuthorization,
        _skill_root: &Path,
        binding: ToolBinding,
        arguments: Value,
        _max_output_bytes: usize,
    ) -> Result<Value, String> {
        if !matches!(binding, ToolBinding::Prompt) {
            self.started.push(authorization.skill_id);
        }
        Ok(serde_json::json!({
            "binding": format!("{binding:?}"),
            "arguments": arguments,
        }))
    }

    fn execute_mcp(
        &mut self,
        authorization: AuthorizedCall,
        _skill_root: &Path,
        arguments: Value,
        _max_output_bytes: usize,
    ) -> Result<Value, String> {
        if authorization.skill_id() != "mcp-tool" {
            return Err("unexpected MCP skill authority".into());
        }
        match authorization.request() {
            CapabilityRequest::McpTool { server, tool }
                if server == "serena" && tool == "find_symbol" => {}
            _ => return Err("unexpected MCP request authority".into()),
        }
        self.started.push(authorization.skill_id().to_owned());
        Ok(serde_json::json!({
            "binding": "mcp-authorized-call",
            "arguments": arguments,
        }))
    }

    fn is_started(&self, skill_id: &str) -> bool {
        self.started.iter().any(|started| started == skill_id)
    }
}

struct Fixture {
    _temp: TempDir,
    root: PathBuf,
}

fn skill_root(name: &str, policy: &str, tool: &str, wasm: bool) -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join(name);
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: Reviewed binding fixture.\n---\nUse only the reviewed tool."),
    )
    .unwrap();
    fs::write(root.join("ocp.skill.json"), policy).unwrap();
    fs::write(root.join("ocp.tool.json"), tool).unwrap();
    if wasm {
        fs::create_dir_all(root.join("scripts")).unwrap();
        fs::write(root.join("scripts/tool.wasm"), b"fixture").unwrap();
    }
    Fixture { _temp: temp, root }
}

#[test]
fn prompt_binding_v2_is_reviewed_without_starting_external_backend() {
    let root = skill_root(
        "prompt-tool",
        r#"{"schema":"ocp.skill/1","skillId":"prompt-tool","execution":{"backend":"prompt-only"}}"#,
        r#"{"schema":"ocp.skill-tool/2","skillId":"prompt-tool","toolName":"prompt_tool","description":"Reviewed prompt workflow.","inputSchema":{"type":"object"},"binding":{"kind":"prompt"}}"#,
        false,
    );
    let (mut runtime, rejected) =
        SkillRuntime::discover([root.root.as_path()], Box::<FakeExecutor>::default()).unwrap();
    assert!(rejected.is_empty(), "{rejected:?}");
    assert!(!runtime.backend_started("prompt-tool"));
    let outcome = runtime
        .invoke_tool("prompt_tool", serde_json::json!({"value":"hello"}))
        .unwrap();
    assert!(matches!(outcome, InvocationOutcome::Completed(_)));
    assert!(!runtime.backend_started("prompt-tool"));
}

#[test]
fn generic_wasm_binding_v2_passes_exact_module_and_export_after_execution_permit() {
    let root = skill_root(
        "wasm-tool",
        r#"{"schema":"ocp.skill/1","skillId":"wasm-tool","execution":{"backend":"wasm"}}"#,
        r#"{"schema":"ocp.skill-tool/2","skillId":"wasm-tool","toolName":"wasm_tool","description":"Reviewed generic WASM tool.","inputSchema":{"type":"object"},"binding":{"kind":"wasm","module":"scripts/tool.wasm","export":"ocp_tool_call"}}"#,
        true,
    );
    let (mut runtime, rejected) =
        SkillRuntime::discover([root.root.as_path()], Box::<FakeExecutor>::default()).unwrap();
    assert!(rejected.is_empty(), "{rejected:?}");
    let info = runtime.tool_info();
    assert_eq!(info[0].execution_backend, ExecutionBackend::Wasm);
    assert!(matches!(
        runtime
            .invoke_tool("wasm_tool", serde_json::json!({"n":7}))
            .unwrap(),
        InvocationOutcome::Completed(_)
    ));
    assert!(runtime.backend_started("wasm-tool"));
}

#[test]
fn exact_mcp_binding_requires_high_risk_per_action_consent_before_executor() {
    let root = skill_root(
        "mcp-tool",
        r#"{"schema":"ocp.skill/1","skillId":"mcp-tool","execution":{"backend":"prompt-only"},"capabilities":{"mcp":[{"server":"serena","tools":["find_symbol"]}]}}"#,
        r#"{"schema":"ocp.skill-tool/2","skillId":"mcp-tool","toolName":"mcp_tool","description":"Reviewed exact MCP tool.","inputSchema":{"type":"object"},"binding":{"kind":"mcp","server":"serena","tool":"find_symbol"}}"#,
        false,
    );
    let (mut runtime, rejected) =
        SkillRuntime::discover([root.root.as_path()], Box::<FakeExecutor>::default()).unwrap();
    assert!(rejected.is_empty(), "{rejected:?}");
    let outcome = runtime
        .invoke_tool("mcp_tool", serde_json::json!({"name":"Thing"}))
        .unwrap();
    let InvocationOutcome::ConsentRequired(prompt) = outcome else {
        panic!("MCP must require consent");
    };
    assert_eq!(prompt.risk(), RiskClass::High);
    assert_eq!(runtime.pending_consent_count(), 1);
    assert!(!runtime.backend_started("mcp-tool"));
    let prompt_id = prompt.id();
    let resumed = runtime
        .resolve_consent(prompt_id, ConsentChoice::AllowOnce)
        .unwrap();
    assert!(matches!(resumed, InvocationOutcome::Completed(_)));
    assert_eq!(runtime.pending_consent_count(), 0);
    assert!(runtime.backend_started("mcp-tool"));
}

#[test]
fn mcp_binding_outside_capability_ceiling_is_rejected_during_discovery() {
    let root = skill_root(
        "bad-mcp",
        r#"{"schema":"ocp.skill/1","skillId":"bad-mcp","execution":{"backend":"prompt-only"},"capabilities":{"mcp":[{"server":"serena","tools":["find_symbol"]}]}}"#,
        r#"{"schema":"ocp.skill-tool/2","skillId":"bad-mcp","toolName":"bad_mcp","description":"Bad MCP binding.","inputSchema":{"type":"object"},"binding":{"kind":"mcp","server":"serena","tool":"replace_symbol_body"}}"#,
        false,
    );
    let (runtime, rejected) =
        SkillRuntime::discover([root.root.as_path()], Box::<FakeExecutor>::default()).unwrap();
    assert!(runtime.tool_specs().is_empty());
    assert_eq!(rejected.len(), 1);
    assert!(rejected[0]
        .reason
        .contains("outside the declared capability policy"));
}

#[test]
fn reviewed_tool_v2_rejects_unknown_authority_fields() {
    let root = skill_root(
        "strict-tool",
        r#"{"schema":"ocp.skill/1","skillId":"strict-tool","execution":{"backend":"prompt-only"}}"#,
        r#"{"schema":"ocp.skill-tool/2","skillId":"strict-tool","toolName":"strict_tool","description":"Strict tool.","inputSchema":{"type":"object"},"binding":{"kind":"prompt"},"autoApprove":true}"#,
        false,
    );
    let (runtime, rejected) =
        SkillRuntime::discover([root.root.as_path()], Box::<FakeExecutor>::default()).unwrap();
    assert!(runtime.tool_specs().is_empty());
    assert_eq!(rejected.len(), 1);
    assert!(
        rejected[0].reason.contains("unknown field") || rejected[0].reason.contains("autoApprove")
    );
}

#[test]
fn nested_wasm_module_path_is_rejected_to_match_creator_contract() {
    let root = skill_root(
        "nested-wasm",
        r#"{"schema":"ocp.skill/1","skillId":"nested-wasm","execution":{"backend":"wasm"}}"#,
        r#"{"schema":"ocp.skill-tool/2","skillId":"nested-wasm","toolName":"nested_wasm","description":"Nested WASM path.","inputSchema":{"type":"object"},"binding":{"kind":"wasm","module":"scripts/nested/tool.wasm","export":"ocp_tool_call"}}"#,
        false,
    );
    let (runtime, rejected) =
        SkillRuntime::discover([root.root.as_path()], Box::<FakeExecutor>::default()).unwrap();
    assert!(runtime.tool_specs().is_empty());
    assert_eq!(rejected.len(), 1);
    assert!(rejected[0].reason.contains("scripts/<file>.wasm"));
}

#[test]
fn runtime_result_is_rejected_when_untrusted_wrapper_exceeds_declared_output_limit() {
    let root = skill_root(
        "tiny-output",
        r#"{"schema":"ocp.skill/1","skillId":"tiny-output","execution":{"backend":"prompt-only"},"limits":{"memoryMb":64,"timeoutMs":5000,"maxOutputBytes":1,"maxConcurrency":1,"maxEventsPerSecond":20}}"#,
        r#"{"schema":"ocp.skill-tool/2","skillId":"tiny-output","toolName":"tiny_output","description":"Output limit fixture.","inputSchema":{"type":"object"},"binding":{"kind":"prompt"}}"#,
        false,
    );
    let (mut runtime, rejected) =
        SkillRuntime::discover([root.root.as_path()], Box::<FakeExecutor>::default()).unwrap();
    assert!(rejected.is_empty(), "{rejected:?}");
    let error = runtime
        .invoke_tool("tiny_output", serde_json::json!({"value":1}))
        .unwrap_err();
    assert!(matches!(
        error,
        RuntimeError::ToolResultTooLarge { limit: 1, .. }
    ));
}

#[test]
fn missing_wasm_module_fails_closed_before_activation() {
    let root = skill_root(
        "missing-wasm",
        r#"{"schema":"ocp.skill/1","skillId":"missing-wasm","execution":{"backend":"wasm"}}"#,
        r#"{"schema":"ocp.skill-tool/2","skillId":"missing-wasm","toolName":"missing_wasm","description":"Missing WASM.","inputSchema":{"type":"object"},"binding":{"kind":"wasm","module":"scripts/tool.wasm","export":"ocp_tool_call"}}"#,
        false,
    );
    let (runtime, rejected) =
        SkillRuntime::discover([root.root.as_path()], Box::<FakeExecutor>::default()).unwrap();
    assert!(runtime.tool_specs().is_empty());
    assert_eq!(rejected.len(), 1);
    assert!(matches!(
        rejected[0].reason.as_str(),
        reason if reason.contains("WASM module is unavailable")
    ));
    let _ = RuntimeError::NoValidSkills;
}
