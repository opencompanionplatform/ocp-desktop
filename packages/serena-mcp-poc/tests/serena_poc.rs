use ocp_agent_plugin_loader::{load_plugin, McpComponent};
use ocp_serena_mcp_poc::{SERENA_POC_SERVER_ID, SERENA_POC_SKILL_ID};
use ocp_skill_broker::{
    BrokerDecision, CapabilityBroker, ConsentChoice, ConsentRequirement, ExecutionPermit,
};
use ocp_skill_capability::{CapabilityManifest, CapabilityRequest, RiskClass};
use ocp_skill_loader::SkillCatalog;
use ocp_skill_mcp_broker::{load_mcp_config, McpBroker, StdioSessionFactory};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn plugin_root() -> PathBuf {
    repo_root()
        .join("examples/plugins/serena-poc")
        .canonicalize()
        .expect("Serena PoC plugin root")
}

fn copy_fixture_plugin_to_temp() -> PathBuf {
    let source = plugin_root();
    let target = repo_root().join("target/serena-plugin-fixture");
    let _ = fs::remove_dir_all(&target);
    for directory in [
        "skills/serena-code",
        "fixture-project/src",
        "fixture-project/.serena",
    ] {
        fs::create_dir_all(target.join(directory)).expect("create Serena fixture directory");
    }
    for relative in [
        "plugin.json",
        "mcp.json",
        "skills/serena-code/SKILL.md",
        "skills/serena-code/ocp.skill.json",
        "fixture-project/src/demo.ts",
        "fixture-project/tsconfig.json",
        "fixture-project/.serena/project.yml",
        "fixture-project/.serena/.gitignore",
    ] {
        fs::copy(source.join(relative), target.join(relative)).expect("copy Serena fixture file");
    }
    target
}

fn capability_manifest_from(root: &Path) -> CapabilityManifest {
    let source = fs::read_to_string(root.join("skills/serena-code/ocp.skill.json"))
        .expect("read Serena capability manifest");
    CapabilityManifest::parse(&source, SERENA_POC_SKILL_ID)
        .expect("parse Serena capability manifest")
}

fn allow_once(broker: &mut CapabilityBroker, tool: &str) -> ExecutionPermit {
    let decision = broker.authorize(
        SERENA_POC_SKILL_ID,
        CapabilityRequest::McpTool {
            server: SERENA_POC_SERVER_ID.into(),
            tool: tool.into(),
        },
    );
    let prompt = match decision {
        BrokerDecision::ConsentRequired(prompt) => prompt,
        other => panic!("expected per-action MCP consent prompt, got {other:?}"),
    };
    assert_eq!(prompt.risk(), RiskClass::High);
    assert_eq!(prompt.requirement(), ConsentRequirement::EveryAction);
    match broker.resolve_consent(prompt.id(), ConsentChoice::AllowOnce) {
        BrokerDecision::Allowed(permit) => permit,
        other => panic!("expected one-shot MCP permit, got {other:?}"),
    }
}

#[test]
fn serena_plugin_is_portable_and_capability_scoped() {
    let root = plugin_root();
    let plugin = load_plugin(&root).expect("load Serena Agent Plugin");
    assert_eq!(plugin.manifest.name, "serena-integration");
    assert_eq!(plugin.skills.len(), 1);
    assert_eq!(plugin.skills[0].name, SERENA_POC_SKILL_ID);
    assert!(
        plugin.issues.is_empty(),
        "unexpected plugin issues: {:?}",
        plugin.issues
    );

    let mcp_path = match plugin.mcp {
        McpComponent::Present(path) => path,
        other => panic!("expected mcp.json, got {other:?}"),
    };
    let report = load_mcp_config(&root, &mcp_path).expect("parse mcp.json");
    assert!(
        report.rejected.is_empty(),
        "unexpected MCP rejection: {:?}",
        report.rejected
    );
    assert!(report.servers.contains_key(SERENA_POC_SERVER_ID));

    let discovery = SkillCatalog::discover([root.join("skills")]);
    assert!(discovery.rejected.is_empty());
    let catalog = SkillCatalog::from_report(&discovery).expect("skill catalog");
    let activated = catalog
        .activate(SERENA_POC_SKILL_ID)
        .expect("activate Serena skill");
    assert!(activated
        .instructions
        .contains("semantic symbol inspection"));
    assert!(activated.instructions.contains("untrusted data"));

    let manifest = capability_manifest_from(&root);
    assert_eq!(manifest.capabilities.mcp.len(), 1);
    assert_eq!(manifest.capabilities.mcp[0].server, SERENA_POC_SERVER_ID);
    assert_eq!(
        manifest.capabilities.mcp[0].tools,
        vec![
            "get_symbols_overview".to_string(),
            "find_symbol".to_string()
        ]
    );

    let mut broker = CapabilityBroker::new();
    broker
        .register_manifest(manifest)
        .expect("register Serena policy");
    let denied = broker.authorize(
        SERENA_POC_SKILL_ID,
        CapabilityRequest::McpTool {
            server: SERENA_POC_SERVER_ID.into(),
            tool: "replace_symbol_body".into(),
        },
    );
    assert!(matches!(denied, BrokerDecision::Denied(_)));
}

#[test]
#[ignore = "requires external Serena executable and TypeScript language server"]
fn live_serena_stdio_lists_and_finds_fixture_symbols() {
    let root = copy_fixture_plugin_to_temp();
    let plugin = load_plugin(&root).expect("load Serena Agent Plugin");
    let mcp_path = match plugin.mcp {
        McpComponent::Present(path) => path,
        other => panic!("expected mcp.json, got {other:?}"),
    };
    let report = load_mcp_config(&root, &mcp_path).expect("parse mcp.json");

    let manifest = capability_manifest_from(&root);
    let mut authorization = CapabilityBroker::new();
    authorization
        .register_manifest(manifest)
        .expect("register Serena capability policy");

    let plugin_data =
        std::env::temp_dir().join(format!("ocp-serena-mcp-poc-{}", std::process::id()));
    fs::create_dir_all(&plugin_data).expect("create plugin data");

    let factory =
        StdioSessionFactory::new(Duration::from_secs(45)).with_max_frame_bytes(8 * 1024 * 1024);
    let mut mcp = McpBroker::new(root.clone(), plugin_data.clone(), report, factory);
    mcp.set_max_result_bytes(512 * 1024);

    let overview_permit = allow_once(&mut authorization, "get_symbols_overview");
    let overview_authorized = authorization
        .consume_permit(overview_permit)
        .expect("consume overview permit");
    let overview = mcp
        .call_tool(
            overview_authorized,
            json!({"relative_path":"src/demo.ts","depth":1}),
        )
        .expect("Serena get_symbols_overview");
    assert_eq!(overview.source, "mcp:serena/get_symbols_overview");
    assert!(
        !overview.is_error,
        "Serena overview returned an MCP error: {}",
        serde_json::to_string(&overview.payload).unwrap_or_default()
    );
    let overview_text =
        serde_json::to_string(&overview.payload).expect("serialize overview payload");
    assert!(
        overview_text.contains("CompanionCalculator"),
        "{overview_text}"
    );
    assert!(overview_text.contains("greetCompanion"), "{overview_text}");
    assert_eq!(mcp.active_session_count(), 1);

    let find_permit = allow_once(&mut authorization, "find_symbol");
    let find_authorized = authorization
        .consume_permit(find_permit)
        .expect("consume find_symbol permit");
    let found = mcp
        .call_tool(
            find_authorized,
            json!({
                "name_path_pattern":"CompanionCalculator",
                "relative_path":"src/demo.ts",
                "include_body":true
            }),
        )
        .expect("Serena find_symbol");
    assert_eq!(found.source, "mcp:serena/find_symbol");
    assert!(!found.is_error, "Serena find_symbol returned an MCP error");
    let found_text = serde_json::to_string(&found.payload).expect("serialize find payload");
    assert!(found_text.contains("CompanionCalculator"), "{found_text}");
    assert!(found_text.contains("return left + right"), "{found_text}");
    assert_eq!(
        mcp.active_session_count(),
        1,
        "Serena session should be reused"
    );
    mcp.close_all();
    assert_eq!(mcp.active_session_count(), 0);
    let _ = fs::remove_dir_all(plugin_data);
}
