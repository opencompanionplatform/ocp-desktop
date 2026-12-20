//! CS-AGT Sprint 1.1A — providerless, side-effect-free Task state machine.
use ocp_agent_runtime::{
    AgentCommand, AgentError, AgentTask, HostCaller, InMemoryTaskStore, OcpAgentEngine, TaskStatus,
};
use uuid::Uuid;

fn owner(profile: &str) -> HostCaller {
    HostCaller::new(profile).unwrap()
}
fn engine() -> OcpAgentEngine<InMemoryTaskStore> {
    OcpAgentEngine::new(InMemoryTaskStore::new())
}
fn created(engine: &mut OcpAgentEngine<InMemoryTaskStore>, key: &str) -> AgentTask {
    engine
        .create_task(&owner("user-a"), "Summarize notes", Some("nene"), key)
        .unwrap()
}
#[test]
fn cs_agt_001_create_is_queued_revision_zero_and_has_versioned_identity() {
    let mut agent = engine();
    let task = created(&mut agent, "create-1");
    assert_eq!(task.schema, "ocp.agent-task/1");
    assert_eq!(task.status, TaskStatus::Queued);
    assert_eq!(task.revision, 0);
    assert_eq!(task.owner_profile_id, "user-a");
    assert_eq!(task.presentation_character_id.as_deref(), Some("nene"));
    assert_eq!(task.task_id.get_version_num(), 7);
    assert_eq!(
        agent
            .get_history(&owner("user-a"), task.task_id)
            .unwrap()
            .len(),
        1
    );
}
#[test]
fn cs_agt_002_duplicate_create_returns_exact_committed_task() {
    let mut agent = engine();
    let one = created(&mut agent, "same-key");
    let two = created(&mut agent, "same-key");
    assert_eq!(one, two);
    assert_eq!(
        agent
            .get_history(&owner("user-a"), one.task_id)
            .unwrap()
            .len(),
        1
    );
}
#[test]
fn cs_agt_003_same_key_different_payload_rejected_without_mutation() {
    let mut agent = engine();
    let task = created(&mut agent, "same-key");
    let err = agent.create_task(&owner("user-a"), "Delete everything", None, "same-key");
    assert!(matches!(err, Err(AgentError::IdempotencyConflict)));
    assert_eq!(
        agent
            .get_history(&owner("user-a"), task.task_id)
            .unwrap()
            .len(),
        1
    );
}
#[test]
fn cs_agt_004_run_pause_resume_cancel_uses_expected_revision() {
    let mut agent = engine();
    let task = created(&mut agent, "c");
    let a = agent
        .command(&owner("user-a"), task.task_id, AgentCommand::Run, 0, "r")
        .unwrap();
    assert_eq!(a.status, TaskStatus::Planning);
    assert_eq!(a.revision, 1);
    let b = agent
        .command(&owner("user-a"), task.task_id, AgentCommand::Pause, 1, "p")
        .unwrap();
    assert_eq!(b.status, TaskStatus::Paused);
    let c = agent
        .command(
            &owner("user-a"),
            task.task_id,
            AgentCommand::Resume,
            2,
            "re",
        )
        .unwrap();
    assert_eq!(c.status, TaskStatus::Queued);
    let d = agent
        .command(&owner("user-a"), task.task_id, AgentCommand::Cancel, 3, "x")
        .unwrap();
    assert_eq!(d.status, TaskStatus::Cancelled);
    assert_eq!(d.revision, 4);
    assert_eq!(
        agent
            .get_history(&owner("user-a"), task.task_id)
            .unwrap()
            .len(),
        5
    );
}
#[test]
fn cs_agt_005_terminal_immutable_and_illegal_commands_do_not_append_history() {
    let mut agent = engine();
    let task = created(&mut agent, "c");
    assert!(matches!(
        agent.command(
            &owner("user-a"),
            task.task_id,
            AgentCommand::Resume,
            0,
            "bad"
        ),
        Err(AgentError::InvalidTransition)
    ));
    agent
        .command(
            &owner("user-a"),
            task.task_id,
            AgentCommand::Cancel,
            0,
            "can",
        )
        .unwrap();
    assert!(matches!(
        agent.command(&owner("user-a"), task.task_id, AgentCommand::Run, 1, "r"),
        Err(AgentError::InvalidTransition)
    ));
    assert_eq!(
        agent
            .get_history(&owner("user-a"), task.task_id)
            .unwrap()
            .len(),
        2
    );
}
#[test]
fn cs_agt_006_revision_conflict_has_no_side_effect_or_revision_bump() {
    let mut agent = engine();
    let task = created(&mut agent, "c");
    agent
        .command(&owner("user-a"), task.task_id, AgentCommand::Run, 0, "run")
        .unwrap();
    assert!(matches!(
        agent.command(
            &owner("user-a"),
            task.task_id,
            AgentCommand::Pause,
            0,
            "stale"
        ),
        Err(AgentError::RevisionConflict)
    ));
    assert_eq!(
        agent
            .get_state(&owner("user-a"), task.task_id)
            .unwrap()
            .revision,
        1
    );
    assert_eq!(
        agent
            .get_history(&owner("user-a"), task.task_id)
            .unwrap()
            .len(),
        2
    );
}
#[test]
fn cs_agt_007_command_replay_precedes_revision_check() {
    let mut agent = engine();
    let task = created(&mut agent, "c");
    let first = agent
        .command(&owner("user-a"), task.task_id, AgentCommand::Run, 0, "run")
        .unwrap();
    let replay = agent
        .command(&owner("user-a"), task.task_id, AgentCommand::Run, 0, "run")
        .unwrap();
    assert_eq!(first, replay);
    assert_eq!(
        agent
            .get_history(&owner("user-a"), task.task_id)
            .unwrap()
            .len(),
        2
    );
}
#[test]
fn cs_agt_008_idempotency_key_not_reusable_for_different_command_args() {
    let mut agent = engine();
    let task = created(&mut agent, "c");
    agent
        .command(&owner("user-a"), task.task_id, AgentCommand::Run, 0, "run")
        .unwrap();
    assert!(matches!(
        agent.command(&owner("user-a"), task.task_id, AgentCommand::Run, 1, "run"),
        Err(AgentError::IdempotencyConflict)
    ));
    assert_eq!(
        agent
            .get_history(&owner("user-a"), task.task_id)
            .unwrap()
            .len(),
        2
    );
}
#[test]
fn cs_agt_009_host_profile_is_owner_character_is_not_owner() {
    let mut agent = engine();
    let task = created(&mut agent, "c");
    assert!(matches!(
        agent.get_state(&owner("user-b"), task.task_id),
        Err(AgentError::NotFound)
    ));
    assert!(matches!(
        agent.get_history(&owner("user-b"), task.task_id),
        Err(AgentError::NotFound)
    ));
    assert!(matches!(
        agent.command(
            &owner("user-b"),
            task.task_id,
            AgentCommand::Cancel,
            0,
            "try"
        ),
        Err(AgentError::NotFound)
    ));
    assert_eq!(
        agent
            .get_state(&owner("user-a"), task.task_id)
            .unwrap()
            .presentation_character_id
            .as_deref(),
        Some("nene")
    );
    assert_eq!(
        agent
            .get_state(&owner("user-a"), task.task_id)
            .unwrap()
            .owner_profile_id,
        "user-a"
    );
}
#[test]
fn cs_agt_010_scoped_keys_do_not_cross_profiles() {
    let mut agent = engine();
    let a = agent
        .create_task(&owner("a"), "Note", Some("nene"), "same")
        .unwrap();
    let b = agent
        .create_task(&owner("b"), "Note", Some("nene"), "same")
        .unwrap();
    assert_ne!(a.task_id, b.task_id);
}
#[test]
fn cs_agt_011_missing_task_does_not_disclose_existence() {
    let agent = engine();
    assert!(matches!(
        agent.get_state(&owner("u"), Uuid::now_v7()),
        Err(AgentError::NotFound)
    ));
}
#[test]
fn cs_agt_012_no_effects_completion_or_model_from_user_commands() {
    let mut agent = engine();
    let task = created(&mut agent, "c");
    let run = agent
        .command(&owner("user-a"), task.task_id, AgentCommand::Run, 0, "run")
        .unwrap();
    assert_eq!(run.status, TaskStatus::Planning);
    let pause = agent
        .command(&owner("user-a"), task.task_id, AgentCommand::Pause, 1, "p")
        .unwrap();
    assert_eq!(pause.status, TaskStatus::Paused);
    assert_ne!(pause.status, TaskStatus::Completed);
}
#[test]
fn cs_agt_013_rejects_empty_ids_blank_goal_and_too_large_inputs() {
    assert!(HostCaller::new(" ").is_err());
    let mut agent = engine();
    assert!(matches!(
        agent.create_task(&owner("a"), " ", None, "id"),
        Err(AgentError::InvalidInput(_))
    ));
    assert!(matches!(
        agent.create_task(&owner("a"), &"x".repeat(8193), None, "id"),
        Err(AgentError::InvalidInput(_))
    ));
    assert!(matches!(
        agent.create_task(&owner("a"), "ok", None, " "),
        Err(AgentError::InvalidInput(_))
    ));
}
#[test]
fn cs_agt_014_store_reopen_model_is_explicit_not_spontaneous() {
    let mut first = engine();
    let task = created(&mut first, "c");
    let persistent_reference = first.into_store();
    let second = OcpAgentEngine::new(persistent_reference);
    assert_eq!(
        second
            .get_state(&owner("user-a"), task.task_id)
            .unwrap()
            .status,
        TaskStatus::Queued
    );
}
