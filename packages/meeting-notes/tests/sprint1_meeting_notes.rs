use ocp_agent_runtime::{
    AgentCommand, AgentError, HostCaller, InMemoryTaskStore, OcpAgentEngine, TaskStatus,
};
use ocp_meeting_notes::{prepare_tagged_notes, render_markdown, route_prepare, MeetingAction};
use ocp_skill_registry::SkillRegistry;
use std::path::PathBuf;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/meeting-notes")
}
fn registry() -> SkillRegistry {
    let mut skills = SkillRegistry::new();
    skills.install(fixture()).unwrap();
    skills
}
fn agent() -> OcpAgentEngine<InMemoryTaskStore> {
    OcpAgentEngine::new(InMemoryTaskStore::new())
}
fn caller() -> HostCaller {
    // FIXTURE ONLY, not a production authenticated OS principal.
    HostCaller::new("unit-test-profile").unwrap()
}

#[test]
fn meeting_notes_registered_but_disabled_is_not_invokable() {
    let skills = registry();
    assert_eq!(skills.len(), 1);
    assert_eq!(skills.actions().len(), 0, "install is NOT authorization");
    let mut agent = agent();
    assert!(matches!(
        route_prepare(
            &skills,
            &fixture(),
            &mut agent,
            &caller(),
            "prepare meeting notes",
            "Summary: Discussed line item",
            "key"
        ),
        Err(AgentError::NotFound)
    ));
    assert!(!skills.actions().contains("meeting-notes.prepare"));
}

#[test]
fn selected_offline_skill_routes_into_agent_and_emits_structured_notes() {
    let mut skills = registry();
    skills.set_enabled("meeting-notes", true).unwrap();
    assert!(skills.actions().contains("meeting-notes.prepare"));
    assert!(skills.actions().contains("meeting-notes.summarize"));
    let mut agent = agent();
    let raw = "Summary: Reviewed release readiness\nDecision: Recheck staging\nAction: Test rollback | owner: QA | due: 2026-10-15\nAction: Draft SOP\nQuestion: Can offline sync recover?";
    let out = route_prepare(
        &skills,
        &fixture(),
        &mut agent,
        &caller(),
        "prepare meeting notes",
        raw,
        "test-meeting-1",
    )
    .unwrap();
    assert_eq!(out.skill_version, "0.1.0");
    assert_eq!(
        out.task.status,
        TaskStatus::Planning,
        "do NOT claim Completed before checkpoint"
    );
    assert_eq!(out.task.owner_profile_id, "unit-test-profile");
    assert_eq!(out.notes.schema, "ocp.meeting-notes/1");
    assert_eq!(out.notes.decisions, vec!["Recheck staging"]);
    assert_eq!(
        out.notes.action_items,
        vec![
            MeetingAction {
                description: "Test rollback".into(),
                owner: Some("QA".into()),
                due_date: Some("2026-10-15".into())
            },
            MeetingAction {
                description: "Draft SOP".into(),
                owner: None,
                due_date: None
            },
        ]
    );
    assert_eq!(out.notes.open_questions, vec!["Can offline sync recover?"]);
    assert_eq!(
        agent
            .get_history(&caller(), out.task.task_id)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        agent
            .get_state(&caller(), out.task.task_id)
            .unwrap()
            .revision,
        1
    );
    assert!(agent
        .get_history(&HostCaller::new("other").unwrap(), out.task.task_id)
        .is_err());
    let markdown = render_markdown(&out.notes);
    assert!(markdown.contains("## Decisions\n- Recheck staging"));
    assert!(markdown.contains("Test rollback | Owner: QA | Due: 2026-10-15"));
    assert!(markdown.lines().any(|line| line == "- Draft SOP"));
    assert!(!markdown.contains("Draft SOP | Owner"));
    assert!(!markdown.contains("Draft SOP | Due"));
    assert_eq!(
        serde_json::to_value(&out.notes).unwrap()["actionItems"][1]["owner"],
        serde_json::Value::Null
    );
}

#[test]
fn unknown_meeting_facts_are_not_inferred_from_context() {
    let raw = "Manager John joined. We might ship Friday. Bob talked about the plan.\nAction: Verify build\nQuestion: Is QA available?";
    let notes = prepare_tagged_notes(raw).unwrap();
    assert!(notes.decisions.is_empty());
    assert!(notes.summary.is_empty());
    assert_eq!(notes.action_items.len(), 1);
    assert_eq!(notes.action_items[0].owner, None);
    assert_eq!(notes.action_items[0].due_date, None);
    assert_eq!(notes.open_questions, vec!["Is QA available?"]);
    let markdown = render_markdown(&notes);
    assert!(!markdown.contains("John"));
    assert!(!markdown.contains("Bob"));
    assert!(!markdown.contains("Friday"));
}

#[test]
fn thai_labels_are_accepted_only_when_explicit() {
    let raw = "สรุป: ทดสอบออฟไลน์\nมติ: นัดตรวจอีกครั้ง\nงาน: ตรวจ APK | ผู้รับผิดชอบ: ฝ่าย QA\nคำถาม: เครื่อง TC22 พร้อมหรือยัง";
    let out = prepare_tagged_notes(raw).unwrap();
    assert_eq!(out.summary, ["ทดสอบออฟไลน์"]);
    assert_eq!(out.decisions, ["นัดตรวจอีกครั้ง"]);
    assert_eq!(out.action_items[0].owner.as_deref(), Some("ฝ่าย QA"));
    assert_eq!(out.action_items[0].due_date, None);
    assert_eq!(out.open_questions, ["เครื่อง TC22 พร้อมหรือยัง"]);
}

#[test]
fn route_denies_unselected_actions_and_never_executes_summarize() {
    let mut skills = registry();
    skills.set_enabled("meeting-notes", true).unwrap();
    let mut agent = agent();
    for request in ["summarize meeting", "unapproved action", "send email now"] {
        assert!(matches!(
            route_prepare(
                &skills,
                &fixture(),
                &mut agent,
                &caller(),
                request,
                "Summary: test",
                "key"
            ),
            Err(AgentError::NotFound)
        ));
    }
    skills.set_enabled("meeting-notes", false).unwrap();
    assert!(matches!(
        route_prepare(
            &skills,
            &fixture(),
            &mut agent,
            &caller(),
            "prepare meeting notes",
            "Summary: test",
            "key"
        ),
        Err(AgentError::NotFound)
    ));
}

#[test]
fn task_idempotency_fingerprint_rejects_different_notes_with_same_key() {
    let mut skills = registry();
    skills.set_enabled("meeting-notes", true).unwrap();
    let mut agent = agent();
    let first = route_prepare(
        &skills,
        &fixture(),
        &mut agent,
        &caller(),
        "prepare meeting notes",
        "Summary: A",
        "key-1",
    )
    .unwrap();
    let replay = route_prepare(
        &skills,
        &fixture(),
        &mut agent,
        &caller(),
        "prepare meeting notes",
        "Summary: A",
        "key-1",
    )
    .unwrap();
    assert_eq!(first.task.task_id, replay.task.task_id);
    assert_eq!(
        agent
            .get_history(&caller(), first.task.task_id)
            .unwrap()
            .len(),
        2
    );
    assert!(matches!(
        route_prepare(
            &skills,
            &fixture(),
            &mut agent,
            &caller(),
            "prepare meeting notes",
            "Summary: B",
            "key-1"
        ),
        Err(AgentError::IdempotencyConflict)
    ));
}

#[test]
fn bounded_input_rejects_nul_and_oversized_source_before_task_creation() {
    let mut skills = registry();
    skills.set_enabled("meeting-notes", true).unwrap();
    let mut agent = agent();
    for input in ["Action: bad\0text".to_owned(), "A".repeat(32 * 1024 + 1)] {
        assert!(matches!(
            route_prepare(
                &skills,
                &fixture(),
                &mut agent,
                &caller(),
                "prepare meeting notes",
                &input,
                "key"
            ),
            Err(AgentError::InvalidInput(_))
        ));
    }
}

#[test]
fn sqlcipher_task_survives_restart_and_recovery_requires_explicit_resume() {
    use ocp_agent_task_store::{EncryptedTaskStore, InMemoryTaskKeyStore};
    let mut skills = registry();
    skills.set_enabled("meeting-notes", true).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("meeting-notes-agent.db");
    let mut keys = InMemoryTaskKeyStore::new();
    let profile = "unit-test-profile";
    let id;
    {
        let store = EncryptedTaskStore::open_profile(&path, profile, &mut keys).unwrap();
        let mut agent = OcpAgentEngine::new(store);
        let result = route_prepare(
            &skills,
            &fixture(),
            &mut agent,
            &caller(),
            "prepare meeting notes",
            "Summary: Review change request\nAction: Test offline mode",
            "durable-meeting-1",
        )
        .unwrap();
        assert_eq!(result.task.status, TaskStatus::Planning);
        id = result.task.task_id;
        assert_eq!(agent.get_history(&caller(), id).unwrap().len(), 2);
        assert!(agent
            .get_history(&HostCaller::new("different-user").unwrap(), id)
            .is_err());
    }
    {
        // InMemoryTaskKeyStore is a disposable test key custodian. Production
        // must use the OS keystore and an authenticated Kernel lease.
        let mut store = EncryptedTaskStore::open_profile(&path, profile, &mut keys).unwrap();
        assert_eq!(store.recover_interrupted().unwrap(), 1);
        let mut agent = OcpAgentEngine::new(store);
        let restored = agent.get_state(&caller(), id).unwrap();
        assert_eq!(restored.status, TaskStatus::Paused);
        assert_eq!(restored.revision, 2);
        assert_eq!(agent.get_history(&caller(), id).unwrap().len(), 3);
        assert!(agent
            .get_state(&HostCaller::new("different-user").unwrap(), id)
            .is_err());
        let resumed = agent
            .command(
                &caller(),
                id,
                AgentCommand::Resume,
                restored.revision,
                "resume-after-restart",
            )
            .unwrap();
        assert_eq!(resumed.status, TaskStatus::Queued);
        assert!(agent.get_history(&caller(), id).unwrap().len() >= 4);
    }
}

#[test]
fn sqlcipher_meeting_result_is_atomic_durable_owner_scoped_and_idempotent() {
    use ocp_agent_task_store::{AgentTaskResult, EncryptedTaskStore, InMemoryTaskKeyStore};
    use sha2::{Digest, Sha256};
    let mut skills = registry();
    skills.set_enabled("meeting-notes", true).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("meeting-output.db");
    let raw = "Summary: Approved the test plan\nAction: Check deployment | owner: QA\nQuestion: Is staging stable?";
    let hash = format!("{:x}", Sha256::digest(raw.as_bytes()));
    let mut keys = InMemoryTaskKeyStore::new();
    let profile = "unit-test-profile";
    let task_id;
    let expected;
    {
        let store = EncryptedTaskStore::open_profile(&path, profile, &mut keys).unwrap();
        let mut agent = OcpAgentEngine::new(store);
        let prepared = route_prepare(
            &skills,
            &fixture(),
            &mut agent,
            &caller(),
            "prepare meeting notes",
            raw,
            "completed-1",
        )
        .unwrap();
        task_id = prepared.task.task_id;
        assert_eq!(prepared.task.status, TaskStatus::Planning);
        let output = AgentTaskResult {
            schema: "ocp.agent-result/1".into(),
            skill_id: "meeting-notes".into(),
            skill_version: prepared.skill_version,
            source_sha256: hash,
            output: serde_json::to_value(&prepared.notes).unwrap(),
        };
        let mut store = agent.into_store();
        assert!(store.get_result(&caller(), task_id).unwrap().is_none());
        assert!(matches!(
            store.complete_with_result(
                &HostCaller::new("attacker").unwrap(),
                task_id,
                1,
                "finish",
                &output
            ),
            Err(AgentError::NotFound)
        ));
        let completed = store
            .complete_with_result(&caller(), task_id, 1, "finish", &output)
            .unwrap();
        assert_eq!(completed.status, TaskStatus::Completed);
        assert_eq!(completed.revision, 2);
        assert_eq!(
            store.get_result(&caller(), task_id).unwrap(),
            Some(output.clone())
        );
        // Exact durable retry, no new event or duplicate result record.
        assert_eq!(
            store
                .complete_with_result(&caller(), task_id, 1, "finish", &output)
                .unwrap(),
            completed
        );
        assert_eq!(
            OcpAgentEngine::new(&mut store)
                .get_history(&caller(), task_id)
                .unwrap()
                .len(),
            3
        );
        assert!(matches!(
            store.complete_with_result(&caller(), task_id, 1, "different-key", &output),
            Err(AgentError::IdempotencyConflict)
        ));
        let mut swapped = output.clone();
        swapped.output = serde_json::json!({"schema":"ocp.meeting-notes/1","summary":["forged"]});
        assert!(matches!(
            store.complete_with_result(&caller(), task_id, 1, "finish", &swapped),
            Err(AgentError::IdempotencyConflict)
        ));
        assert!(matches!(
            store.get_result(&HostCaller::new("attacker").unwrap(), task_id),
            Err(AgentError::NotFound)
        ));
        expected = output;
    }
    {
        let mut store = EncryptedTaskStore::open_profile(&path, profile, &mut keys).unwrap();
        assert_eq!(
            store.recover_interrupted().unwrap(),
            0,
            "completed task is never auto-reopened"
        );
        assert_eq!(
            store.get_result(&caller(), task_id).unwrap(),
            Some(expected)
        );
        assert_eq!(
            OcpAgentEngine::new(&mut store)
                .get_state(&caller(), task_id)
                .unwrap()
                .status,
            TaskStatus::Completed
        );
        let result = OcpAgentEngine::new(&mut store)
            .get_history(&caller(), task_id)
            .unwrap();
        assert_eq!(result.last().unwrap().command, "complete-result");
        assert_eq!(result.len(), 3);
    }
    let db = std::fs::read(&path).unwrap();
    for secret in [
        "Approved the test plan",
        "Check deployment",
        "staging stable?",
    ] {
        assert!(!db.windows(secret.len()).any(|b| b == secret.as_bytes()));
    }
}

#[test]
fn cancelled_task_revision_or_mismatched_hash_rejects_output_without_partial_write() {
    use ocp_agent_task_store::{AgentTaskResult, EncryptedTaskStore, InMemoryTaskKeyStore};
    use sha2::{Digest, Sha256};
    let mut skills = registry();
    skills.set_enabled("meeting-notes", true).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("cancelled.db");
    let mut keys = InMemoryTaskKeyStore::new();
    let store = EncryptedTaskStore::open_profile(&db, "unit-test-profile", &mut keys).unwrap();
    let mut engine = OcpAgentEngine::new(store);
    let raw = "Summary: Verify";
    let prepared = route_prepare(
        &skills,
        &fixture(),
        &mut engine,
        &caller(),
        "prepare meeting notes",
        raw,
        "new",
    )
    .unwrap();
    let expected = AgentTaskResult {
        schema: "ocp.agent-result/1".into(),
        skill_id: "meeting-notes".into(),
        skill_version: prepared.skill_version,
        source_sha256: format!("{:x}", Sha256::digest(raw.as_bytes())),
        output: serde_json::to_value(prepared.notes).unwrap(),
    };
    let mut store = engine.into_store();
    let mut forged = expected.clone();
    forged.source_sha256 = "0".repeat(64);
    assert!(matches!(
        store.complete_with_result(&caller(), prepared.task.task_id, 1, "finish", &forged),
        Err(AgentError::InvalidInput(_))
    ));
    let mut engine = OcpAgentEngine::new(&mut store);
    let cancelled = engine
        .command(
            &caller(),
            prepared.task.task_id,
            AgentCommand::Cancel,
            1,
            "cancel",
        )
        .unwrap();
    assert_eq!(cancelled.status, TaskStatus::Cancelled);
    assert!(store
        .complete_with_result(&caller(), prepared.task.task_id, 2, "finish", &expected)
        .is_err());
    assert!(store
        .get_result(&caller(), prepared.task.task_id)
        .unwrap()
        .is_none());
    assert_eq!(
        OcpAgentEngine::new(&mut store)
            .get_history(&caller(), prepared.task.task_id)
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn offline_skill_runs_to_completed_checkpoint_with_persisted_result_after_reopen() {
    use ocp_agent_task_store::{EncryptedTaskStore, InMemoryTaskKeyStore};
    use ocp_meeting_notes::execute_offline_with_store;
    let mut skills = registry();
    skills.set_enabled("meeting-notes", true).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("full-offline.db");
    let mut keys = InMemoryTaskKeyStore::new();
    let text = "สรุป: ตรวจสอบสิทธิ์\nงาน: ทดสอบรอบถัดไป";
    let id;
    {
        let mut store =
            EncryptedTaskStore::open_profile(&path, "unit-test-profile", &mut keys).unwrap();
        let (task, notes) = execute_offline_with_store(
            &skills,
            &fixture(),
            &mut store,
            &caller(),
            "เตรียมบันทึกประชุม",
            text,
            "meeting-atomic-1",
        )
        .unwrap();
        assert_eq!(task.status, TaskStatus::Completed);
        assert_eq!(notes.summary, vec!["ตรวจสอบสิทธิ์"]);
        assert_eq!(notes.action_items[0].owner, None);
        assert_eq!(notes.action_items[0].due_date, None);
        id = task.task_id;
        assert_eq!(
            store.get_result(&caller(), id).unwrap().unwrap().skill_id,
            "meeting-notes"
        );
        assert_eq!(
            OcpAgentEngine::new(&mut store)
                .get_history(&caller(), id)
                .unwrap()
                .len(),
            3
        );
        let (retried, _) = execute_offline_with_store(
            &skills,
            &fixture(),
            &mut store,
            &caller(),
            "เตรียมบันทึกประชุม",
            text,
            "meeting-atomic-1",
        )
        .unwrap();
        assert_eq!(retried, task);
        assert_eq!(
            OcpAgentEngine::new(&mut store)
                .get_history(&caller(), id)
                .unwrap()
                .len(),
            3
        );
    }
    {
        let mut store =
            EncryptedTaskStore::open_profile(&path, "unit-test-profile", &mut keys).unwrap();
        assert_eq!(store.recover_interrupted().unwrap(), 0);
        assert_eq!(
            OcpAgentEngine::new(&mut store)
                .get_state(&caller(), id)
                .unwrap()
                .status,
            TaskStatus::Completed
        );
        assert_eq!(
            store.get_result(&caller(), id).unwrap().unwrap().output["summary"][0],
            "ตรวจสอบสิทธิ์"
        );
        assert!(matches!(
            store.get_result(&HostCaller::new("other").unwrap(), id),
            Err(AgentError::NotFound)
        ));
    }
}

#[test]
fn existing_task_can_cancel_but_skill_cannot_grant_execution() {
    let mut skills = registry();
    skills.set_enabled("meeting-notes", true).unwrap();
    let mut agent = agent();
    let result = route_prepare(
        &skills,
        &fixture(),
        &mut agent,
        &caller(),
        "เตรียมบันทึกประชุม",
        "Summary: check",
        "key2",
    )
    .unwrap();
    let cancelled = agent
        .command(
            &caller(),
            result.task.task_id,
            AgentCommand::Cancel,
            result.task.revision,
            "cancel-key",
        )
        .unwrap();
    assert_eq!(cancelled.status, TaskStatus::Cancelled);
    assert_eq!(
        agent
            .get_history(&caller(), cancelled.task_id)
            .unwrap()
            .len(),
        3
    );
    assert!(agent
        .command(
            &caller(),
            cancelled.task_id,
            AgentCommand::Run,
            cancelled.revision,
            "run-again"
        )
        .is_err());
}
