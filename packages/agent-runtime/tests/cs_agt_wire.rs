use ocp_agent_runtime::{
    AgentCommand, CreateTaskInput, HostCaller, InMemoryTaskStore, OcpAgentEngine, TaskCommandInput,
    TaskStatus,
};
use serde_json::json;

#[test]
fn cs_agt_015_wire_disallows_client_supplied_owner_and_capabilities() {
    assert!(serde_json::from_value::<CreateTaskInput>(json!({
        "goal":"note", "idempotencyKey":"key-1", "ownerProfileId":"other-profile"
    }))
    .is_err());
    assert!(serde_json::from_value::<CreateTaskInput>(json!({
        "goal":"note", "idempotencyKey":"key-1", "allowedTools":["mail.send"]
    }))
    .is_err());
    assert!(serde_json::from_value::<TaskCommandInput>(json!({
        "taskId":uuid::Uuid::now_v7(), "command":"pause",
        "expectedRevision":0, "idempotencyKey":"key-2", "profileId":"other-profile"
    }))
    .is_err());
}
#[test]
fn cs_agt_016_wire_owner_comes_only_from_trusted_host_input() {
    let input: CreateTaskInput = serde_json::from_value(json!({
        "goal":"notes","presentationCharacterId":"nene","idempotencyKey":"create-1"
    }))
    .unwrap();
    let caller = HostCaller::new("verified-local-profile").unwrap();
    let mut engine = OcpAgentEngine::new(InMemoryTaskStore::new());
    let task = engine
        .create_task(
            &caller,
            &input.goal,
            input.presentation_character_id.as_deref(),
            &input.idempotency_key,
        )
        .unwrap();
    assert_eq!(task.owner_profile_id, "verified-local-profile");
    let cmd: TaskCommandInput = serde_json::from_value(json!({
        "taskId":task.task_id,"command":"run","expectedRevision":0,"idempotencyKey":"run-1"
    }))
    .unwrap();
    assert_eq!(cmd.command, AgentCommand::Run);
    assert_eq!(
        engine
            .command(
                &caller,
                cmd.task_id,
                cmd.command,
                cmd.expected_revision,
                &cmd.idempotency_key
            )
            .unwrap()
            .status,
        TaskStatus::Planning
    );
    assert!(engine
        .get_state(&HostCaller::new("other-profile").unwrap(), task.task_id)
        .is_err());
}
