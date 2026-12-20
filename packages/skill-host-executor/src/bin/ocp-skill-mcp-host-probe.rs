use ocp_skill_broker::ConsentChoice;
use ocp_skill_host_executor::HostSkillExecutor;
use ocp_skill_runtime::{InvocationOutcome, ProcessSkillExecutor, SkillRuntime};
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, BufRead, Write},
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

fn main() {
    if std::env::args().any(|arg| arg == "--server") {
        if let Err(error) = run_server() {
            eprintln!("{error}");
            std::process::exit(2);
        }
        return;
    }
    if let Err(error) = run_probe() {
        eprintln!("SPRINT2_GATE7_MCP_HOST_PROBE=FAIL {error}");
        std::process::exit(1);
    }
}

fn run_probe() -> Result<(), String> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "ocp-gate7-mcp-host-probe-{}-{nonce}",
        std::process::id()
    ));
    let skill_root = root.join("gate7-probe");
    let data_root = root.join("data");
    fs::create_dir_all(&skill_root).map_err(|error| error.to_string())?;
    let result = run_probe_in(&skill_root, &data_root);
    let _ = fs::remove_dir_all(&root);
    result
}

fn run_probe_in(skill_root: &Path, data_root: &Path) -> Result<(), String> {
    let current = std::env::current_exe().map_err(|error| error.to_string())?;
    #[cfg(windows)]
    let server_name = "probe-server.exe";
    #[cfg(not(windows))]
    let server_name = "probe-server";
    let server_path = skill_root.join(server_name);
    fs::copy(&current, &server_path).map_err(|error| error.to_string())?;

    fs::write(
        skill_root.join("SKILL.md"),
        "---\nname: gate7-probe\ndescription: Gate7 local MCP authority probe.\n---\nUse only the reviewed local probe tool.",
    )
    .map_err(|error| error.to_string())?;
    fs::write(
        skill_root.join("ocp.skill.json"),
        r#"{"schema":"ocp.skill/1","skillId":"gate7-probe","execution":{"backend":"prompt-only"},"capabilities":{"mcp":[{"server":"probe","tools":["echo_probe"]}]}}"#,
    )
    .map_err(|error| error.to_string())?;
    fs::write(
        skill_root.join("ocp.tool.json"),
        r#"{"schema":"ocp.skill-tool/2","skillId":"gate7-probe","toolName":"gate7_probe","description":"Gate7 exact MCP authority probe.","inputSchema":{"type":"object"},"binding":{"kind":"mcp","server":"probe","tool":"echo_probe"}}"#,
    )
    .map_err(|error| error.to_string())?;
    fs::write(
        skill_root.join("mcp.json"),
        format!(
            r#"{{
              "$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
              "mcpServers":{{
                "probe":{{
                  "type":"stdio",
                  "command":"./{server_name}",
                  "args":["--server"],
                  "cwd":"${{PLUGIN_DATA}}"
                }}
              }}
            }}"#
        ),
    )
    .map_err(|error| error.to_string())?;

    let process = ProcessSkillExecutor::new(skill_root.join("missing-worker"));
    let executor =
        HostSkillExecutor::production(process, data_root.to_path_buf(), Duration::from_secs(5));
    let (mut runtime, rejected) = SkillRuntime::discover([skill_root], Box::new(executor))
        .map_err(|error| error.to_string())?;
    if !rejected.is_empty() {
        return Err(format!("skill discovery rejected: {rejected:?}"));
    }
    if runtime.backend_started("gate7-probe") {
        return Err("MCP backend started before authorization".into());
    }

    let first = runtime
        .invoke_tool("gate7_probe", json!({"message":"gate7"}))
        .map_err(|error| error.to_string())?;
    let InvocationOutcome::ConsentRequired(prompt) = first else {
        return Err("high-risk MCP invocation did not require consent".into());
    };
    let prompt_id = prompt.id();
    if runtime.backend_started("gate7-probe") {
        return Err("MCP backend started before AllowOnce".into());
    }

    let completed = runtime
        .resolve_consent(prompt_id, ConsentChoice::AllowOnce)
        .map_err(|error| error.to_string())?;
    let InvocationOutcome::Completed(result) = completed else {
        return Err("AllowOnce did not complete exact MCP call".into());
    };
    if !result.untrusted
        || result.schema != "ocp.untrusted-tool-result/1"
        || result.payload["schema"] != "ocp.mcp-tool-result/1"
        || result.payload["source"] != "mcp:probe/echo_probe"
        || result.payload["payload"]["content"][0]["text"] != "gate7-ok"
    {
        return Err(format!("unexpected untrusted MCP result: {result:?}"));
    }
    if !runtime.backend_started("gate7-probe") {
        return Err("MCP backend was not observed after authorized call".into());
    }

    if runtime
        .resolve_consent(prompt_id, ConsentChoice::AllowOnce)
        .is_ok()
    {
        return Err("consent prompt replay unexpectedly succeeded".into());
    }

    let denied = runtime
        .invoke_tool("gate7_probe", json!({"message":"denied"}))
        .map_err(|error| error.to_string())?;
    let InvocationOutcome::ConsentRequired(deny_prompt) = denied else {
        return Err("second MCP call did not require fresh consent".into());
    };
    if runtime
        .resolve_consent(deny_prompt.id(), ConsentChoice::Deny)
        .is_ok()
    {
        return Err("denied MCP consent unexpectedly completed".into());
    }

    drop(runtime);
    println!("SPRINT2_GATE7_MCP_HOST_PROBE=PASS_EXACT_AUTHORIZED_CALL_STDIO");
    println!("SPRINT2_GATE7_MCP_HOST_LAZY=PASS_NOT_STARTED_BEFORE_ALLOW_ONCE");
    println!("SPRINT2_GATE7_MCP_HOST_REPLAY=PASS_PROMPT_ONE_SHOT");
    println!("SPRINT2_GATE7_MCP_HOST_DENY=PASS_FRESH_CONSENT_DENIED");
    println!("SPRINT2_GATE7_MCP_RESULT=PASS_UNTRUSTED_WRAPPER");
    println!("SPRINT2_GATE7_EXTERNAL_NETWORK=FALSE");
    Ok(())
}

fn run_server() -> Result<(), String> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let line = line.map_err(|error| error.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let request: Value = serde_json::from_str(&line).map_err(|error| error.to_string())?;
        let Some(id) = request.get("id").cloned() else {
            continue;
        };
        let method = request.get("method").and_then(Value::as_str).unwrap_or("");
        let result = match method {
            "initialize" => json!({
                "protocolVersion":"2025-11-25",
                "capabilities":{},
                "serverInfo":{"name":"ocp-gate7-probe","version":"1"}
            }),
            "tools/list" => json!({
                "tools":[{
                    "name":"echo_probe",
                    "description":"Local Gate7 deterministic probe.",
                    "inputSchema":{"type":"object"}
                }]
            }),
            "tools/call" => {
                let name = request
                    .get("params")
                    .and_then(|params| params.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if name != "echo_probe" {
                    let response = json!({
                        "jsonrpc":"2.0",
                        "id":id,
                        "error":{"code":-32601,"message":"unknown tool"}
                    });
                    writeln!(stdout, "{response}").map_err(|error| error.to_string())?;
                    stdout.flush().map_err(|error| error.to_string())?;
                    continue;
                }
                json!({
                    "content":[{"type":"text","text":"gate7-ok"}],
                    "isError":false
                })
            }
            _ => {
                let response = json!({
                    "jsonrpc":"2.0",
                    "id":id,
                    "error":{"code":-32601,"message":"unsupported method"}
                });
                writeln!(stdout, "{response}").map_err(|error| error.to_string())?;
                stdout.flush().map_err(|error| error.to_string())?;
                continue;
            }
        };
        let response = json!({"jsonrpc":"2.0","id":id,"result":result});
        writeln!(stdout, "{response}").map_err(|error| error.to_string())?;
        stdout.flush().map_err(|error| error.to_string())?;
    }
    Ok(())
}
