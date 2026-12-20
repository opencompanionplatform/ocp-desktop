use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};
use tempfile::TempDir;

const HOST: &str = env!("CARGO_BIN_EXE_ocp-skill-test-host");

struct Fixture {
    _temp: TempDir,
    root: PathBuf,
}

fn fixture(name: &str, policy: &str, tool: &str) -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join(name);
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: Studio Runtime test host fixture.\n---\nUse only reviewed behavior."),
    )
    .unwrap();
    fs::write(root.join("ocp.skill.json"), policy).unwrap();
    fs::write(root.join("ocp.tool.json"), tool).unwrap();
    Fixture { _temp: temp, root }
}

struct HostSession {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl HostSession {
    fn start(root: &Path) -> Self {
        let mut child = Command::new(HOST)
            .arg("--skill-root")
            .arg(root)
            // Prompt/MCP authorization tests do not spawn the worker. The host
            // still requires a concrete regular file path, so its own binary is
            // a safe non-executed placeholder for this protocol contract.
            .arg("--worker")
            .arg(HOST)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
        }
    }

    fn send(&mut self, value: Value) -> Value {
        serde_json::to_writer(&mut self.stdin, &value).unwrap();
        self.stdin.write_all(b"\n").unwrap();
        self.stdin.flush().unwrap();
        self.read()
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        assert!(
            !line.is_empty(),
            "test host closed before returning an event"
        );
        serde_json::from_str(&line).unwrap()
    }
}

impl Drop for HostSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn prompt_test_uses_production_skill_runtime_protocol_without_external_worker() {
    let root = fixture(
        "studio-prompt",
        r#"{"schema":"ocp.skill/1","skillId":"studio-prompt","execution":{"backend":"prompt-only"}}"#,
        r#"{"schema":"ocp.skill-tool/2","skillId":"studio-prompt","toolName":"studio_prompt","description":"Prompt Runtime test.","inputSchema":{"type":"object"},"binding":{"kind":"prompt"}}"#,
    );
    let mut host = HostSession::start(&root.root);
    let ready = host.read();
    assert_eq!(ready["schema"], "ocp.skill-test-event/1");
    assert_eq!(ready["status"], "ready");
    assert_eq!(ready["activationCount"], 0);
    let completed = host.send(json!({
        "schema": "ocp.skill-test-command/1",
        "action": "invoke",
        "toolName": "studio_prompt",
        "arguments": {"value": 7}
    }));
    assert_eq!(completed["status"], "completed");
    assert_eq!(completed["result"]["untrusted"], true);
    assert_eq!(completed["result"]["payload"]["binding"], "prompt");
    assert_eq!(completed["activationCount"], 1);
}

#[test]
fn mcp_test_surfaces_exact_high_risk_consent_and_denial_without_executor_dispatch() {
    let root = fixture(
        "studio-mcp",
        r#"{"schema":"ocp.skill/1","skillId":"studio-mcp","execution":{"backend":"prompt-only"},"capabilities":{"mcp":[{"server":"serena","tools":["find_symbol"]}]}}"#,
        r#"{"schema":"ocp.skill-tool/2","skillId":"studio-mcp","toolName":"studio_mcp","description":"MCP Runtime test.","inputSchema":{"type":"object"},"binding":{"kind":"mcp","server":"serena","tool":"find_symbol"}}"#,
    );
    let mut host = HostSession::start(&root.root);
    assert_eq!(host.read()["status"], "ready");
    let consent = host.send(json!({
        "schema": "ocp.skill-test-command/1",
        "action": "invoke",
        "toolName": "studio_mcp",
        "arguments": {"name": "Thing"}
    }));
    assert_eq!(consent["status"], "consent-required");
    assert_eq!(consent["prompt"]["risk"], "high");
    assert_eq!(consent["prompt"]["requirement"], "every-action");
    assert!(consent["prompt"]["request"]
        .as_str()
        .unwrap()
        .contains("find_symbol"));
    let prompt_id = consent["prompt"]["id"].as_u64().unwrap();
    let denied = host.send(json!({
        "schema": "ocp.skill-test-command/1",
        "action": "consent",
        "promptId": prompt_id,
        "choice": "deny"
    }));
    assert_eq!(denied["status"], "failed");
    assert!(denied["error"].as_str().unwrap().contains("user denied"));
}
