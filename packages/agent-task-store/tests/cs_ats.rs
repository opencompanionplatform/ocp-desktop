//! CS-ATS Sprint 1.1B — SQLCipher transactional persistence.
use ocp_agent_runtime::{AgentCommand, AgentError, HostCaller, OcpAgentEngine, TaskStatus};
use ocp_agent_task_store::{EncryptedTaskStore, InMemoryTaskKeyStore, TaskKey};
use std::fs;
use tempfile::tempdir;

fn caller(id: &str) -> HostCaller {
    HostCaller::new(id).unwrap()
}

#[test]
fn cs_ats_001_fresh_encrypted_profile_reopens_with_same_task_and_event_history() {
    let d = tempdir().unwrap();
    let db = d.path().join("tasks.db");
    let mut keys = InMemoryTaskKeyStore::new();
    let id;
    {
        let store = EncryptedTaskStore::open_profile(&db, "user-a", &mut keys).unwrap();
        let mut engine = OcpAgentEngine::new(store);
        let t = engine
            .create_task(&caller("user-a"), "secret task goal", Some("nene"), "key1")
            .unwrap();
        id = t.task_id;
        engine
            .command(&caller("user-a"), id, AgentCommand::Run, 0, "r")
            .unwrap();
        engine
            .command(&caller("user-a"), id, AgentCommand::Pause, 1, "p")
            .unwrap();
    }
    let engine =
        OcpAgentEngine::new(EncryptedTaskStore::open_profile(&db, "user-a", &mut keys).unwrap());
    assert_eq!(
        engine.get_state(&caller("user-a"), id).unwrap().status,
        TaskStatus::Paused
    );
    assert_eq!(engine.get_history(&caller("user-a"), id).unwrap().len(), 3);
    let bytes = fs::read(db).unwrap();
    assert!(!bytes
        .windows("secret task goal".len())
        .any(|part| part == b"secret task goal"));
    assert!(!bytes.starts_with(b"SQLite format 3"));
}
#[test]
fn cs_ats_002_wrong_key_or_lost_key_fail_closed() {
    let d = tempdir().unwrap();
    let db = d.path().join("tasks.db");
    let mut keys = InMemoryTaskKeyStore::new();
    EncryptedTaskStore::open_profile(&db, "user-a", &mut keys).unwrap();
    let wrong = TaskKey::generate().unwrap();
    assert!(EncryptedTaskStore::open_encrypted(&db, "user-a", &wrong).is_err());
    let mut lost = InMemoryTaskKeyStore::new();
    assert!(EncryptedTaskStore::open_profile(&db, "user-a", &mut lost).is_err());
}
#[test]
fn cs_ats_003_commits_snapshot_event_and_idempotency_atomically() {
    let d = tempdir().unwrap();
    let db = d.path().join("tasks.db");
    let mut keys = InMemoryTaskKeyStore::new();
    let mut engine =
        OcpAgentEngine::new(EncryptedTaskStore::open_profile(&db, "u", &mut keys).unwrap());
    let t = engine
        .create_task(&caller("u"), "hello", None, "same")
        .unwrap();
    assert_eq!(
        engine
            .create_task(&caller("u"), "hello", None, "same")
            .unwrap()
            .task_id,
        t.task_id
    );
    assert!(matches!(
        engine.create_task(&caller("u"), "different", None, "same"),
        Err(AgentError::IdempotencyConflict)
    ));
    let ran = engine
        .command(&caller("u"), t.task_id, AgentCommand::Run, 0, "r")
        .unwrap();
    assert_eq!(
        engine
            .command(&caller("u"), t.task_id, AgentCommand::Run, 0, "r")
            .unwrap(),
        ran
    );
    assert!(matches!(
        engine.command(&caller("u"), t.task_id, AgentCommand::Pause, 0, "stale"),
        Err(AgentError::RevisionConflict)
    ));
    assert_eq!(
        engine.get_history(&caller("u"), t.task_id).unwrap().len(),
        2
    );
}
#[test]
fn cs_ats_004_restart_preserves_planning_without_auto_execution() {
    let d = tempdir().unwrap();
    let db = d.path().join("tasks.db");
    let mut keys = InMemoryTaskKeyStore::new();
    let id;
    {
        let mut agent =
            OcpAgentEngine::new(EncryptedTaskStore::open_profile(&db, "u", &mut keys).unwrap());
        let t = agent.create_task(&caller("u"), "notes", None, "c").unwrap();
        id = t.task_id;
        agent
            .command(&caller("u"), id, AgentCommand::Run, 0, "r")
            .unwrap();
    }
    let mut reopened = EncryptedTaskStore::open_profile(&db, "u", &mut keys).unwrap();
    assert_eq!(reopened.recover_interrupted().unwrap(), 1);
    let agent = OcpAgentEngine::new(reopened);
    assert_eq!(
        agent.get_state(&caller("u"), id).unwrap().status,
        TaskStatus::Paused
    );
    assert_eq!(agent.get_state(&caller("u"), id).unwrap().revision, 2);
    assert_eq!(agent.get_history(&caller("u"), id).unwrap().len(), 3);
}
#[test]
fn cs_ats_005_profile_isolation_even_with_same_db_path_and_wrong_owner() {
    let d = tempdir().unwrap();
    let db = d.path().join("tasks.db");
    let key = TaskKey::generate().unwrap();
    let mut a = OcpAgentEngine::new(EncryptedTaskStore::open_encrypted(&db, "a", &key).unwrap());
    let t = a
        .create_task(&caller("a"), "top secret", None, "1")
        .unwrap();
    assert!(matches!(
        a.get_state(&caller("b"), t.task_id),
        Err(AgentError::NotFound)
    ));
    drop(a);
    assert!(EncryptedTaskStore::open_encrypted(&db, "b", &key).is_err());
}
#[test]
fn cs_ats_006_command_dedupe_survives_reopen_and_terminal_immutable() {
    let d = tempdir().unwrap();
    let db = d.path().join("tasks.db");
    let mut keys = InMemoryTaskKeyStore::new();
    let t;
    {
        let mut a =
            OcpAgentEngine::new(EncryptedTaskStore::open_profile(&db, "u", &mut keys).unwrap());
        t = a.create_task(&caller("u"), "note", None, "create").unwrap();
        a.command(&caller("u"), t.task_id, AgentCommand::Cancel, 0, "cancel")
            .unwrap();
    }
    let mut b = OcpAgentEngine::new(EncryptedTaskStore::open_profile(&db, "u", &mut keys).unwrap());
    assert_eq!(
        b.create_task(&caller("u"), "note", None, "create")
            .unwrap()
            .task_id,
        t.task_id
    );
    assert!(matches!(
        b.command(&caller("u"), t.task_id, AgentCommand::Run, 1, "new"),
        Err(AgentError::InvalidTransition)
    ));
    assert_eq!(
        b.command(&caller("u"), t.task_id, AgentCommand::Cancel, 0, "cancel")
            .unwrap()
            .revision,
        1
    );
}

#[test]
fn cs_ats_008_two_open_writers_serialize_revision_update() {
    let d = tempdir().unwrap();
    let db = d.path().join("tasks.db");
    let key = TaskKey::generate().unwrap();
    let mut a = OcpAgentEngine::new(EncryptedTaskStore::open_encrypted(&db, "u", &key).unwrap());
    let mut b = OcpAgentEngine::new(EncryptedTaskStore::open_encrypted(&db, "u", &key).unwrap());
    let task = a.create_task(&caller("u"), "A", None, "create").unwrap();
    let first = a
        .command(&caller("u"), task.task_id, AgentCommand::Run, 0, "run")
        .unwrap();
    assert_eq!(first.revision, 1);
    assert!(matches!(
        b.command(&caller("u"), task.task_id, AgentCommand::Pause, 0, "stale"),
        Err(AgentError::RevisionConflict)
    ));
    let paused = b
        .command(&caller("u"), task.task_id, AgentCommand::Pause, 1, "pause")
        .unwrap();
    assert_eq!(paused.revision, 2);
    assert_eq!(a.get_history(&caller("u"), task.task_id).unwrap().len(), 3);
}
#[cfg(feature = "test-utils")]
#[test]
fn cs_ats_sprint1_minor_migration_preserves_existing_encrypted_tasks_and_history() {
    let d = tempdir().unwrap();
    let db = d.path().join("v1-legacy-task.db");
    let key = TaskKey::generate().unwrap();
    let task_id;
    {
        let mut store = EncryptedTaskStore::open_encrypted(&db, "u", &key).unwrap();
        let mut agent = OcpAgentEngine::new(&mut store);
        let task = agent
            .create_task(&caller("u"), "legacy task", None, "legacy")
            .unwrap();
        task_id = task.task_id;
        let task = agent
            .command(&caller("u"), task_id, AgentCommand::Pause, 0, "pause")
            .unwrap();
        assert_eq!(task.status, TaskStatus::Paused);
        store.downgrade_schema_minor_for_test().unwrap();
    }
    {
        let store = EncryptedTaskStore::open_encrypted(&db, "u", &key).unwrap();
        let mut agent = OcpAgentEngine::new(store);
        let task = agent.get_state(&caller("u"), task_id).unwrap();
        assert_eq!(task.status, TaskStatus::Paused);
        assert_eq!(agent.get_history(&caller("u"), task_id).unwrap().len(), 2);
        assert!(matches!(
            agent.get_state(&caller("v"), task_id),
            Err(AgentError::NotFound)
        ));
        let done = agent
            .command(&caller("u"), task_id, AgentCommand::Resume, 1, "resumed")
            .unwrap();
        assert_eq!(done.status, TaskStatus::Queued);
    }
    let check = std::fs::read(&db).unwrap();
    assert!(!check.starts_with(b"SQLite format 3"));
    assert!(!check
        .windows("legacy task".len())
        .any(|bytes| bytes == b"legacy task"));
}

#[cfg(feature = "test-utils")]
#[test]
fn cs_ats_009_incompatible_schema_major_rejected_after_reopen() {
    let d = tempdir().unwrap();
    let db = d.path().join("tasks.db");
    let key = TaskKey::generate().unwrap();
    let mut store = EncryptedTaskStore::open_encrypted(&db, "u", &key).unwrap();
    store.set_schema_major_for_test(99).unwrap();
    drop(store);
    assert!(EncryptedTaskStore::open_encrypted(&db, "u", &key).is_err());
}
#[cfg(feature = "test-utils")]
#[test]
fn cs_ats_010_recovery_skips_corrupted_task_but_pauses_good_task() {
    let d = tempdir().unwrap();
    let db = d.path().join("tasks.db");
    let key = TaskKey::generate().unwrap();
    let (bad, good);
    {
        let mut agent =
            OcpAgentEngine::new(EncryptedTaskStore::open_encrypted(&db, "u", &key).unwrap());
        bad = agent
            .create_task(&caller("u"), "bad", None, "bad")
            .unwrap()
            .task_id;
        good = agent
            .create_task(&caller("u"), "good", None, "good")
            .unwrap()
            .task_id;
        agent
            .command(&caller("u"), bad, AgentCommand::Run, 0, "bad-run")
            .unwrap();
        agent
            .command(&caller("u"), good, AgentCommand::Run, 0, "good-run")
            .unwrap();
    }
    let mut store = EncryptedTaskStore::open_encrypted(&db, "u", &key).unwrap();
    store.corrupt_checkpoint_for_test(bad).unwrap();
    assert_eq!(store.recover_interrupted().unwrap(), 1);
    assert_eq!(store.recover_interrupted().unwrap(), 0);
    let agent = OcpAgentEngine::new(store);
    assert!(matches!(
        agent.get_state(&caller("u"), bad),
        Err(AgentError::CheckpointCorrupt)
    ));
    assert_eq!(
        agent.get_state(&caller("u"), good).unwrap().status,
        TaskStatus::Paused
    );
}

#[cfg(feature = "test-utils")]
#[test]
fn cs_ats_007_unknown_checkpoint_corruption_is_contained_per_task() {
    let d = tempdir().unwrap();
    let db = d.path().join("tasks.db");
    let mut keys = InMemoryTaskKeyStore::new();
    let (good, bad);
    {
        let mut a =
            OcpAgentEngine::new(EncryptedTaskStore::open_profile(&db, "u", &mut keys).unwrap());
        good = a
            .create_task(&caller("u"), "good", None, "good")
            .unwrap()
            .task_id;
        bad = a
            .create_task(&caller("u"), "bad", None, "bad")
            .unwrap()
            .task_id;
    }
    let mut store = EncryptedTaskStore::open_profile(&db, "u", &mut keys).unwrap();
    store.corrupt_checkpoint_for_test(bad).unwrap();
    assert!(matches!(
        OcpAgentEngine::new(&mut store).get_state(&caller("u"), bad),
        Err(AgentError::CheckpointCorrupt)
    ));
    assert_eq!(
        OcpAgentEngine::new(&mut store)
            .get_state(&caller("u"), good)
            .unwrap()
            .goal,
        "good"
    );
}
