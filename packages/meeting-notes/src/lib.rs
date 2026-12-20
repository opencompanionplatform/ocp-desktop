//! Sprint 1 Meeting Notes — deterministic, no-network/no-tool-effects reference.
//!
//! This is an offline integration slice, not a shipping Desktop Task dispatcher.
//! A trusted host must authenticate the caller and approve installation/enable.
//! Route metadata is never a capability grant and SKILL.md is not executable.
#![forbid(unsafe_code)]

use ocp_agent_runtime::{
    AgentCommand, AgentError, AgentTask, HostCaller, OcpAgentEngine, TaskRepository,
};
use ocp_agent_task_store::{AgentTaskResult, EncryptedTaskStore};
use ocp_local_router::{FastGate, FastGateDecision};
use ocp_skill_loader::SkillCatalog;
use ocp_skill_registry::SkillRegistry;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};

const SKILL_ID: &str = "meeting-notes";
const PREPARE: &str = "meeting-notes.prepare";
const MAX_NOTES_BYTES: usize = 32 * 1024;
const MAX_RESULT_LINES: usize = 128;

/// Output is built ONLY from labelled facts copied from caller-provided text.
/// Missing facts stay empty/None; neither an LLM nor a semantic inference path
/// is invoked here.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MeetingNotesResult {
    pub schema: String,
    pub summary: Vec<String>,
    pub decisions: Vec<String>,
    pub action_items: Vec<MeetingAction>,
    pub open_questions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MeetingAction {
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PreparedMeetingNotes {
    /// The reference AgentTask is in Planning state. No completion claim.
    pub task: AgentTask,
    pub notes: MeetingNotesResult,
    pub skill_version: String,
}

/// Parse explicit summary, decision, action and question fields only.
/// "owner" and "due" are accepted only as fields on a labelled Action line,
/// never from context, model guesses, character/persona or nearby sentences.
pub fn prepare_tagged_notes(input: &str) -> Result<MeetingNotesResult, AgentError> {
    if input.len() > MAX_NOTES_BYTES || input.chars().any(|c| c == '\0') {
        return Err(AgentError::InvalidInput(
            "notes exceed limit or contain NUL".into(),
        ));
    }
    let mut output = MeetingNotesResult {
        schema: "ocp.meeting-notes/1".to_owned(),
        summary: Vec::new(),
        decisions: Vec::new(),
        action_items: Vec::new(),
        open_questions: Vec::new(),
    };
    for line in input.lines() {
        let item = line.trim();
        if item.is_empty() {
            continue;
        }
        if let Some(value) = tag(item, &["Summary:", "สรุป:"]) {
            add(&mut output.summary, value)?;
        } else if let Some(value) = tag(item, &["Decision:", "มติ:"]) {
            add(&mut output.decisions, value)?;
        } else if let Some(value) = tag(item, &["Question:", "คำถาม:"]) {
            add(&mut output.open_questions, value)?;
        } else if let Some(value) = tag(item, &["Action:", "งาน:"]) {
            if value.is_empty() {
                continue;
            }
            if output.action_items.len() >= MAX_RESULT_LINES {
                return Err(AgentError::InvalidInput("too many action items".into()));
            }
            // Delimiter is explicit: prose containing "owner" is NOT interpreted
            // as an assignee. Never turn a URL or a date guess into a due date.
            let mut parts = value.split(" | ");
            let description = parts.next().unwrap_or("").trim();
            if description.is_empty() {
                continue;
            }
            let mut owner = None;
            let mut due_date = None;
            for part in parts {
                if let Some(val) = tag(part, &["owner:", "ผู้รับผิดชอบ:"]) {
                    if !val.is_empty() && owner.is_none() {
                        owner = Some(val.to_owned());
                    }
                } else if let Some(val) = tag(part, &["due:", "กำหนด:"]) {
                    if !val.is_empty() && due_date.is_none() {
                        due_date = Some(val.to_owned());
                    }
                }
            }
            output.action_items.push(MeetingAction {
                description: description.to_owned(),
                owner,
                due_date,
            });
        }
    }
    Ok(output)
}

fn tag<'a>(value: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    prefixes
        .iter()
        .find_map(|prefix| value.strip_prefix(prefix).map(str::trim))
}

fn add(output: &mut Vec<String>, value: &str) -> Result<(), AgentError> {
    if !value.is_empty() {
        if output.len() >= MAX_RESULT_LINES {
            return Err(AgentError::InvalidInput(
                "too many meeting note lines".into(),
            ));
        }
        output.push(value.to_owned());
    }
    Ok(())
}

/// The host supplies a pre-enabled Skill Registry and trusted HostCaller.
/// This function does NOT install/enable a Skill, call any model or execute
/// anything outside the in-memory reference AgentTask state machine.
///
/// Sequence: Fast Gate -> validate against Registry -> load SKILL.md for the
/// selected enabled skill ONLY -> create task -> run -> structured output.
/// The returned Task intentionally stays Planning until a future authorized
/// Task executor records an actual Completed checkpoint/output.
pub fn route_prepare<S: TaskRepository>(
    registry: &SkillRegistry,
    skill_root: &Path,
    agent: &mut OcpAgentEngine<S>,
    caller: &HostCaller,
    request: &str,
    notes_input: &str,
    idempotency_key: &str,
) -> Result<PreparedMeetingNotes, AgentError> {
    let mut fast_gate = FastGate::new();
    for alias in ["prepare meeting notes", "เตรียมบันทึกประชุม"]
    {
        fast_gate
            .register_alias(alias, PREPARE, BTreeMap::new())
            .map_err(|_| AgentError::InvalidInput("invalid alias".into()))?;
    }
    let FastGateDecision::Matched { action_id, .. } = fast_gate.route(request) else {
        return Err(AgentError::NotFound);
    };
    if action_id != PREPARE || !registry.actions().contains(&action_id) {
        return Err(AgentError::NotFound);
    }
    let registered = registry.get(SKILL_ID).ok_or(AgentError::NotFound)?;
    if !registered.enabled || registered.metadata.root != skill_root {
        return Err(AgentError::NotFound);
    }
    if notes_input.is_empty() {
        return Err(AgentError::InvalidInput("source notes required".into()));
    }
    // Validate the untrusted input and selected skill before any Task write.
    let result = prepare_tagged_notes(notes_input)?;
    let report = SkillCatalog::discover([skill_root]);
    let catalog = SkillCatalog::from_report(&report)
        .map_err(|_| AgentError::InvalidInput("skill catalog rejected".into()))?;
    let active = catalog
        .activate(SKILL_ID)
        .map_err(|_| AgentError::InvalidInput("selected SKILL.md rejected".into()))?;
    if active.metadata.root != registered.metadata.root {
        return Err(AgentError::NotFound);
    }
    let version = active
        .metadata
        .metadata
        .get("version")
        .cloned()
        .unwrap_or_else(|| "unversioned".into());
    // Bind Task idempotency to exact caller-provided source, without storing
    // its plaintext in the Task goal or exposing it to routing metadata.
    let fingerprint = Sha256::digest(notes_input.as_bytes());
    let goal = format!("Prepare explicitly tagged meeting notes; source sha256={fingerprint:x}");
    let created = agent.create_task(caller, &goal, None, idempotency_key)?;
    let planned = agent.command(
        caller,
        created.task_id,
        AgentCommand::Run,
        created.revision,
        &format!("{idempotency_key}:run"),
    )?;
    Ok(PreparedMeetingNotes {
        task: planned,
        notes: result,
        skill_version: version,
    })
}

/// Execute the entire offline reference on the encrypted Task Store.
///
/// HostCaller MUST already be authorized by Kernel + a revocable Task lease.
/// This is NOT public IPC. An interrupted/revoked operation must not reach
/// commit. Completed checkpoint, event and output share one DB transaction.
pub fn execute_offline_with_store(
    registry: &SkillRegistry,
    skill_root: &Path,
    store: &mut EncryptedTaskStore,
    caller: &HostCaller,
    request: &str,
    notes_input: &str,
    idempotency_key: &str,
) -> Result<(AgentTask, MeetingNotesResult), AgentError> {
    let prepared = {
        let mut engine = OcpAgentEngine::new(&mut *store);
        route_prepare(
            registry,
            skill_root,
            &mut engine,
            caller,
            request,
            notes_input,
            idempotency_key,
        )?
    };
    let source = format!("{:x}", Sha256::digest(notes_input.as_bytes()));
    let result = AgentTaskResult {
        schema: "ocp.agent-result/1".into(),
        skill_id: SKILL_ID.into(),
        skill_version: prepared.skill_version,
        source_sha256: source,
        output: serde_json::to_value(&prepared.notes)
            .map_err(|_| AgentError::InvalidInput("Meeting Notes result serialization".into()))?,
    };
    let completed = store.complete_with_result(
        caller,
        prepared.task.task_id,
        prepared.task.revision,
        &format!("{idempotency_key}:complete"),
        &result,
    )?;
    Ok((completed, prepared.notes))
}

/// Accept only a literal, contiguous excerpt of user-supplied source facts
/// from an untrusted LLM. This is an evidence filter, NOT an instruction to
/// infer decisions, owners or deadlines. The model cannot fabricate structured
/// meeting data or trigger tools. Empty/rewritten/hallucinated text fails shut.
pub fn verify_model_quote(source: &str, candidate: &str) -> Result<String, AgentError> {
    let candidate = candidate.trim();
    if candidate.is_empty()
        || candidate.len() > 500
        || candidate.chars().any(char::is_control)
        || !source.contains(candidate)
    {
        return Err(AgentError::InvalidInput(
            "model summary not an exact quote of meeting source".into(),
        ));
    }
    Ok(candidate.to_owned())
}

#[cfg(test)]
mod model_quote_tests {
    use super::*;
    #[test]
    fn model_cannot_invent_people_decisions_dates_or_rewrite_facts() {
        let raw = "Meeting: machine safety briefing\nSummary: Check emergency-stop\nAction: Inspect guard";
        assert_eq!(
            verify_model_quote(raw, "Check emergency-stop").unwrap(),
            "Check emergency-stop"
        );
        for bad in [
            "Manager approved the budget",
            "Inspect guard by next Monday",
            "owner: Alice",
            "check emergency-stop", // must be EXACT source span, no rewrite
            "Summary: Check emergency-stop\nAction: Inspect guard",
            "",
        ] {
            assert!(
                verify_model_quote(raw, bad).is_err(),
                "accepted unsupported model text: {bad}"
            );
        }
    }
}

/// Pure presenter reference; no writes, email, filesystem, or model calls.
pub fn render_markdown(notes: &MeetingNotesResult) -> String {
    let mut lines = Vec::new();
    lines.push("# Meeting Notes".to_owned());
    for (heading, values) in [
        ("Summary", &notes.summary),
        ("Decisions", &notes.decisions),
        ("Open Questions", &notes.open_questions),
    ] {
        lines.push(format!("\n## {heading}"));
        if values.is_empty() {
            lines.push("- Not provided".to_owned());
        } else {
            lines.extend(values.iter().map(|v| format!("- {v}")));
        }
    }
    lines.push("\n## Action Items".to_owned());
    if notes.action_items.is_empty() {
        lines.push("- Not provided".to_owned());
    } else {
        for action in &notes.action_items {
            let mut value = format!("- {}", action.description);
            if let Some(owner) = &action.owner {
                value.push_str(&format!(" | Owner: {owner}"));
            }
            if let Some(due_date) = &action.due_date {
                value.push_str(&format!(" | Due: {due_date}"));
            }
            lines.push(value);
        }
    }
    lines.join("\n")
}
