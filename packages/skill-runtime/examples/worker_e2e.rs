use ocp_skill_runtime::{InvocationOutcome, ProcessSkillExecutor, SkillRuntime};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn calculator_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("examples")
        .join("skills")
        .join("calculator")
}

fn run_legacy_calculator(worker: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let (mut runtime, rejected) = SkillRuntime::discover(
        [calculator_root()],
        Box::new(ProcessSkillExecutor::new(worker.to_path_buf())),
    )?;
    if !rejected.is_empty() {
        return Err(format!("unexpected rejected legacy Skills: {rejected:?}").into());
    }
    if runtime.backend_started("calculator") {
        return Err("legacy Skill worker started during metadata-only discovery".into());
    }
    let outcome = runtime.invoke_tool(
        "ocp_skill_calculator",
        serde_json::json!({"operation":"add","lhs":20,"rhs":22}),
    )?;
    let InvocationOutcome::Completed(result) = outcome else {
        return Err("zero-resource calculator unexpectedly requested consent".into());
    };
    if result.payload["result"] != serde_json::json!(42) {
        return Err(format!("unexpected calculator result: {}", result.payload).into());
    }
    if !runtime.backend_started("calculator") {
        return Err(
            "legacy Skill worker did not start after one-shot execution authorization".into(),
        );
    }
    Ok(())
}

fn run_generic_reviewed_wasm(worker: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("generic-echo");
    fs::create_dir_all(root.join("scripts"))?;
    fs::write(
        root.join("SKILL.md"),
        "---\nname: generic-echo\ndescription: Generic reviewed WASM E2E.\n---\nReturn the reviewed tool result.",
    )?;
    fs::write(
        root.join("ocp.skill.json"),
        r#"{"schema":"ocp.skill/1","skillId":"generic-echo","execution":{"backend":"wasm"},"limits":{"memoryMb":16,"timeoutMs":1000,"maxOutputBytes":4096,"maxConcurrency":1,"maxEventsPerSecond":10}}"#,
    )?;
    fs::write(
        root.join("ocp.tool.json"),
        r#"{"schema":"ocp.skill-tool/2","skillId":"generic-echo","toolName":"generic_echo","description":"Run the reviewed generic WASM JSON ABI.","inputSchema":{"type":"object","additionalProperties":false,"properties":{}},"binding":{"kind":"wasm","module":"scripts/tool.wasm","export":"ocp_tool_call"}}"#,
    )?;
    let wasm = wat::parse_str(
        r#"(module
          (memory (export "memory") 1)
          (data (i32.const 2048) "{\22ok\22:true}")
          (func (export "ocp_alloc") (param i32) (result i32)
            i32.const 1024)
          (func (export "ocp_tool_call") (param i32 i32) (result i64)
            i64.const 8796093022219))"#,
    )?;
    fs::write(root.join("scripts/tool.wasm"), wasm)?;

    let (mut runtime, rejected) = SkillRuntime::discover(
        [root],
        Box::new(ProcessSkillExecutor::new(worker.to_path_buf())),
    )?;
    if !rejected.is_empty() {
        return Err(format!("unexpected rejected generic Skills: {rejected:?}").into());
    }
    if runtime.backend_started("generic-echo") {
        return Err("generic Skill worker started during metadata-only discovery".into());
    }
    let outcome = runtime.invoke_tool("generic_echo", serde_json::json!({}))?;
    let InvocationOutcome::Completed(result) = outcome else {
        return Err("generic zero-capability WASM unexpectedly requested consent".into());
    };
    if result.payload != serde_json::json!({"ok":true}) {
        return Err(format!("unexpected generic WASM result: {}", result.payload).into());
    }
    if !runtime.backend_started("generic-echo") {
        return Err(
            "generic Skill worker did not start after one-shot execution authorization".into(),
        );
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let worker = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or("usage: worker_e2e <ocp-skill-worker executable>")?;
    run_legacy_calculator(&worker)?;
    run_generic_reviewed_wasm(&worker)?;
    println!("[PASS] lazy worker E2E: legacy v1 + reviewed v2 generic WASM both stay metadata-only until broker-authorized external worker execution");
    Ok(())
}
