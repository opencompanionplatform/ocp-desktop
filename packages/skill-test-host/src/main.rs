#![forbid(unsafe_code)]

use ocp_skill_broker::{ConsentChoice, ConsentRequirement};
use ocp_skill_runtime::{InvocationOutcome, ProcessSkillExecutor, SkillRuntime};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    env,
    io::{self, BufRead, Write},
    path::PathBuf,
};

const COMMAND_SCHEMA: &str = "ocp.skill-test-command/1";
const EVENT_SCHEMA: &str = "ocp.skill-test-event/1";

#[derive(Debug)]
struct Args {
    skill_root: PathBuf,
    worker: PathBuf,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case", deny_unknown_fields)]
enum TestCommand {
    Invoke {
        schema: String,
        #[serde(rename = "toolName")]
        tool_name: String,
        arguments: Value,
    },
    Consent {
        schema: String,
        #[serde(rename = "promptId")]
        prompt_id: u64,
        choice: ConsentChoiceWire,
    },
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum ConsentChoiceWire {
    Deny,
    AllowOnce,
    AllowSession,
}

impl From<ConsentChoiceWire> for ConsentChoice {
    fn from(value: ConsentChoiceWire) -> Self {
        match value {
            ConsentChoiceWire::Deny => Self::Deny,
            ConsentChoiceWire::AllowOnce => Self::AllowOnce,
            ConsentChoiceWire::AllowSession => Self::AllowSession,
        }
    }
}

fn parse_args() -> Result<Args, String> {
    let mut skill_root = None;
    let mut worker = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--skill-root" => skill_root = args.next().map(PathBuf::from),
            "--worker" => worker = args.next().map(PathBuf::from),
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    let skill_root = skill_root.ok_or_else(|| "--skill-root is required".to_owned())?;
    let worker = worker.ok_or_else(|| "--worker is required".to_owned())?;
    if !skill_root.is_dir() {
        return Err("Skill test root is not a directory".into());
    }
    if !worker.is_file() {
        return Err("Skill worker executable is unavailable".into());
    }
    Ok(Args { skill_root, worker })
}

fn write_event(value: Value) -> Result<(), String> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &value).map_err(|error| error.to_string())?;
    stdout
        .write_all(b"\n")
        .and_then(|_| stdout.flush())
        .map_err(|error| error.to_string())
}

fn ready_event(
    runtime: &SkillRuntime,
    rejected: &[ocp_skill_runtime::RuntimeRejectedSkill],
) -> Value {
    let tools = runtime
        .tool_info()
        .into_iter()
        .map(|tool| {
            json!({
                "skillId": tool.skill_id,
                "toolName": tool.tool_name,
                "description": tool.description,
                "inputSchema": tool.input_schema,
                "executionBackend": format!("{:?}", tool.execution_backend).to_ascii_lowercase(),
            })
        })
        .collect::<Vec<_>>();
    let rejected = rejected
        .iter()
        .map(|item| json!({ "path": item.path.to_string_lossy(), "reason": item.reason }))
        .collect::<Vec<_>>();
    json!({
        "schema": EVENT_SCHEMA,
        "status": "ready",
        "tools": tools,
        "rejected": rejected,
        "activationCount": runtime.activation_count(),
        "pendingConsentCount": runtime.pending_consent_count(),
    })
}

fn requirement_label(requirement: ConsentRequirement) -> &'static str {
    match requirement {
        ConsentRequirement::None => "none",
        ConsentRequirement::UserChoice => "user-choice",
        ConsentRequirement::EveryAction => "every-action",
    }
}

fn invocation_event(runtime: &SkillRuntime, outcome: InvocationOutcome) -> Value {
    match outcome {
        InvocationOutcome::Completed(result) => json!({
            "schema": EVENT_SCHEMA,
            "status": "completed",
            "result": result,
            "activationCount": runtime.activation_count(),
            "pendingConsentCount": runtime.pending_consent_count(),
        }),
        InvocationOutcome::ConsentRequired(prompt) => json!({
            "schema": EVENT_SCHEMA,
            "status": "consent-required",
            "prompt": {
                "id": prompt.id(),
                "skillId": prompt.skill_id(),
                "request": format!("{:?}", prompt.request()),
                "risk": format!("{:?}", prompt.risk()).to_ascii_lowercase(),
                "requirement": requirement_label(prompt.requirement()),
            },
            "activationCount": runtime.activation_count(),
            "pendingConsentCount": runtime.pending_consent_count(),
        }),
    }
}

fn process_command(runtime: &mut SkillRuntime, command: TestCommand) -> Value {
    let result = match command {
        TestCommand::Invoke {
            schema,
            tool_name,
            arguments,
        } => {
            if schema != COMMAND_SCHEMA {
                return failed_event(format!("unsupported command schema: {schema}"));
            }
            runtime.invoke_tool(&tool_name, arguments)
        }
        TestCommand::Consent {
            schema,
            prompt_id,
            choice,
        } => {
            if schema != COMMAND_SCHEMA {
                return failed_event(format!("unsupported command schema: {schema}"));
            }
            runtime.resolve_consent(prompt_id, choice.into())
        }
    };
    match result {
        Ok(outcome) => invocation_event(runtime, outcome),
        Err(error) => failed_event(error.to_string()),
    }
}

fn failed_event(error: String) -> Value {
    json!({
        "schema": EVENT_SCHEMA,
        "status": "failed",
        "error": error,
    })
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let (mut runtime, rejected) = SkillRuntime::discover(
        [args.skill_root.as_path()],
        Box::new(ProcessSkillExecutor::new(args.worker)),
    )
    .map_err(|error| error.to_string())?;
    write_event(ready_event(&runtime, &rejected))?;

    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let line = line.map_err(|error| format!("stdin read failed: {error}"))?;
        if line.trim().is_empty() {
            continue;
        }
        let command = match serde_json::from_str::<TestCommand>(&line) {
            Ok(command) => command,
            Err(error) => {
                write_event(failed_event(format!("invalid test command: {error}")))?;
                continue;
            }
        };
        write_event(process_command(&mut runtime, command))?;
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        let _ = write_event(failed_event(error.clone()));
        eprintln!("[ocp-skill-test-host] {error}");
        std::process::exit(1);
    }
}
