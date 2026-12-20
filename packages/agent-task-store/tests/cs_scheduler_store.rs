#![cfg(feature = "scheduler-experimental")]
//! CS-SCH-STORE: ADR-0067, encrypted persistence/SEC-022/033/040/041.
//! All keys/SQL corruption hooks are disposable fixtures, not OS credentials.
use chrono::{Duration, TimeZone, Utc};
use ocp_agent_runtime::{AgentCommand, AgentError, HostCaller, TaskRepository};
use ocp_agent_scheduler::{
    CreateScheduleInput, Job, JobState, ScheduleCommand, ScheduleCommandInput,
};
use ocp_agent_task_store::{EncryptedTaskStore, TaskKey, WorkerCommit, WorkerUpdate};
use rusqlite::{params, Connection};
use tempfile::{tempdir, TempDir};
use uuid::Uuid;

fn owner() -> HostCaller {
    HostCaller::new("s4-private-fixture-profile").unwrap()
}
fn now() -> chrono::DateTime<Utc> {
    Utc.timestamp_opt(1_800_000_000, 0).unwrap()
}
struct Fixture {
    store: EncryptedTaskStore,
    key: TaskKey,
    dir: TempDir,
}
impl Fixture {
    fn new(enabled: bool) -> Self {
        let dir = tempdir().unwrap();
        let key = TaskKey::from_hex(&"ab".repeat(32)).unwrap();
        let mut store = EncryptedTaskStore::open_encrypted(
            &dir.path().join("task.db"),
            owner().profile_id(),
            &key,
        )
        .unwrap();
        if enabled {
            store.enable_scheduler(&owner()).unwrap();
            store.recover_schedules(&owner()).unwrap();
        }
        Self { store, key, dir }
    }
    fn raw(&self) -> Connection {
        let c = Connection::open(self.dir.path().join("task.db")).unwrap();
        c.execute_batch(&format!("PRAGMA key=\"x'{}'\";", "ab".repeat(32)))
            .unwrap();
        c
    }
    fn create(&mut self, key: &str, steps: u32) -> (CreateScheduleInput, Job) {
        let task = self
            .store
            .create(&owner(), "private fixture goal", None, key)
            .unwrap();
        let input = CreateScheduleInput {
            schema: "ocp.agent-schedule-create/1".into(),
            task_id: task.task_id,
            due_at: now(),
            idempotency_key: key.into(),
        };
        let j = self.store.create_schedule(&owner(), &input, steps).unwrap();
        (input, j)
    }
}
fn control(j: &Job, command: ScheduleCommand, key: &str) -> ScheduleCommandInput {
    ScheduleCommandInput {
        job_id: j.id,
        command,
        expected_revision: j.revision,
        idempotency_key: key.into(),
    }
}
fn worker(j: &Job, update: WorkerUpdate, key: &str) -> WorkerCommit {
    WorkerCommit {
        job_id: j.id,
        expected_revision: j.revision,
        attempt_id: j.attempt_id.unwrap(),
        update,
        idempotency_key: key.into(),
    }
}
fn count(c: &Connection, table: &str) -> i64 {
    // Only literal fixture table names supplied below, never a user value.
    c.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

#[test]
fn cs_schs_001_open_is_inert_migration_explicit_and_owner_checked() {
    let mut f = Fixture::new(false);
    let raw = f.raw();
    let task = f.store.create(&owner(), "old task", None, "old").unwrap();
    assert_eq!(
        raw.query_row("SELECT minor FROM agent_task_schema_version", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert!(raw.prepare("SELECT * FROM agent_schedule").is_err());
    assert!(matches!(
        f.store.enable_scheduler(&HostCaller::new("other").unwrap()),
        Err(AgentError::NotFound)
    ));
    f.store.enable_scheduler(&owner()).unwrap();
    f.store.enable_scheduler(&owner()).unwrap();
    assert_eq!(
        raw.query_row("SELECT minor FROM agent_task_schema_version", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        3
    );
    assert_eq!(f.store.history(&owner(), task.task_id).unwrap().len(), 1);
    assert_eq!(count(&raw, "agent_schedule"), 0);
    assert!(f
        .store
        .claim_schedule_due(&owner(), true, now(), Uuid::new_v4())
        .is_err());
    assert_eq!(f.store.recover_schedules(&owner()).unwrap().paused, 0);
    assert!(f
        .store
        .claim_schedule_due(&owner(), true, now(), Uuid::new_v4())
        .unwrap()
        .is_none());
}

#[test]
fn cs_schs_002_create_dedupe_conflicts_and_single_task_binding_are_atomic() {
    let mut f = Fixture::new(true);
    let (input, j) = f.create("create", 3);
    assert_eq!(f.store.create_schedule(&owner(), &input, 3).unwrap(), j);
    let mut different = input.clone();
    different.due_at += Duration::seconds(1);
    assert!(matches!(
        f.store.create_schedule(&owner(), &different, 3),
        Err(AgentError::IdempotencyConflict)
    ));
    assert!(matches!(
        f.store.create_schedule(&owner(), &input, 4),
        Err(AgentError::IdempotencyConflict)
    ));
    different = input.clone();
    different.idempotency_key = "other-key".into();
    assert!(f.store.create_schedule(&owner(), &different, 3).is_err());
    let raw = f.raw();
    assert_eq!(count(&raw, "agent_schedule_work"), 1);
    assert_eq!(count(&raw, "agent_schedule_dedupe"), 1);
    assert_eq!(
        f.store
            .schedule_history(&owner(), j.id, None, 64)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn cs_schs_003_reopen_requires_recovery_manual_resume_and_fresh_attempt() {
    let mut f = Fixture::new(true);
    let (_, j) = f.create("create", 3);
    let old = Uuid::new_v4();
    let r = f
        .store
        .claim_schedule_due(&owner(), true, now(), old)
        .unwrap()
        .unwrap();
    let r = f
        .store
        .commit_schedule_worker(
            &owner(),
            &worker(&r, WorkerUpdate::Checkpoint { completed_steps: 1 }, "step"),
        )
        .unwrap();
    let db = f.dir.path().join("task.db");
    drop(f.store);
    let mut reopened =
        EncryptedTaskStore::open_encrypted(&db, owner().profile_id(), &f.key).unwrap();
    assert!(reopened
        .claim_schedule_due(&owner(), true, now(), Uuid::new_v4())
        .is_err());
    assert_eq!(reopened.recover_schedules(&owner()).unwrap().paused, 1);
    assert_eq!(reopened.recover_schedules(&owner()).unwrap().paused, 0);
    let p = reopened.get_schedule(&owner(), j.id).unwrap();
    assert_eq!(
        (p.state, p.completed_steps, p.attempt_id),
        (JobState::Paused, 1, None)
    );
    assert_eq!(p.revision, r.revision + 1);
    assert!(reopened
        .claim_schedule_due(&owner(), true, now(), Uuid::new_v4())
        .unwrap()
        .is_none());
    reopened
        .schedule_command(&owner(), &control(&p, ScheduleCommand::Resume, "resume"))
        .unwrap();
    assert!(reopened
        .claim_schedule_due(&owner(), true, now(), old)
        .unwrap()
        .is_none());
    let resumed = reopened
        .claim_schedule_due(&owner(), true, now(), Uuid::new_v4())
        .unwrap()
        .unwrap();
    assert_eq!(resumed.completed_steps, 1);
}

#[test]
fn cs_schs_004_two_writers_cas_and_command_replay_preserve_history() {
    let mut f = Fixture::new(true);
    let mut second = EncryptedTaskStore::open_encrypted(
        &f.dir.path().join("task.db"),
        owner().profile_id(),
        &f.key,
    )
    .unwrap();
    second.recover_schedules(&owner()).unwrap();
    let (_, j) = f.create("create", 2);
    let pause = control(&j, ScheduleCommand::Pause, "pause");
    let p = f.store.schedule_command(&owner(), &pause).unwrap();
    assert!(matches!(
        second.schedule_command(&owner(), &control(&j, ScheduleCommand::Cancel, "cancel")),
        Err(AgentError::RevisionConflict)
    ));
    assert_eq!(second.schedule_command(&owner(), &pause).unwrap(), p);
    assert_eq!(
        second
            .schedule_history(&owner(), j.id, None, 64)
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn cs_schs_005_concurrent_claims_commit_only_one_attempt() {
    use std::sync::{Arc, Barrier};
    let mut f = Fixture::new(true);
    let mut second = EncryptedTaskStore::open_encrypted(
        &f.dir.path().join("task.db"),
        owner().profile_id(),
        &f.key,
    )
    .unwrap();
    second.recover_schedules(&owner()).unwrap();
    f.create("one", 2);
    f.create("two", 2);
    let raw = f.raw();
    let barrier = Arc::new(Barrier::new(3));
    let handles: Vec<_> = [f.store, second]
        .into_iter()
        .map(|mut store| {
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                store
                    .claim_schedule_due(&owner(), true, now(), Uuid::new_v4())
                    .unwrap()
            })
        })
        .collect();
    barrier.wait();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(results.iter().filter(|r| r.is_some()).count(), 1);
    assert_eq!(count(&raw, "agent_schedule_attempt"), 1);
}

#[test]
fn cs_schs_006_worker_dedupe_cancel_ack_and_late_reply_fencing() {
    let mut f = Fixture::new(true);
    f.create("create", 2);
    let r = f
        .store
        .claim_schedule_due(&owner(), true, now(), Uuid::new_v4())
        .unwrap()
        .unwrap();
    let cmd = worker(&r, WorkerUpdate::Checkpoint { completed_steps: 1 }, "step");
    let r = f.store.commit_schedule_worker(&owner(), &cmd).unwrap();
    assert_eq!(f.store.commit_schedule_worker(&owner(), &cmd).unwrap(), r);
    let mut conflict = cmd.clone();
    conflict.update = WorkerUpdate::Checkpoint { completed_steps: 2 };
    assert!(matches!(
        f.store.commit_schedule_worker(&owner(), &conflict),
        Err(AgentError::IdempotencyConflict)
    ));
    let c = f
        .store
        .schedule_command(&owner(), &control(&r, ScheduleCommand::Cancel, "cancel"))
        .unwrap();
    assert_eq!(c.state, JobState::CancelRequested);
    assert!(f
        .store
        .commit_schedule_worker(&owner(), &worker(&r, WorkerUpdate::Complete, "late"))
        .is_err());
    let c = f
        .store
        .commit_schedule_worker(&owner(), &worker(&c, WorkerUpdate::AcknowledgeStop, "stop"))
        .unwrap();
    assert_eq!(c.state, JobState::Cancelled);
    assert_eq!(f.store.get_schedule(&owner(), c.id).unwrap(), c);
}

#[test]
fn cs_schs_007_completion_failure_rolls_back_result_history_checkpoint_and_dedupe() {
    let mut f = Fixture::new(true);
    f.create("create", 1);
    let r = f
        .store
        .claim_schedule_due(&owner(), true, now(), Uuid::new_v4())
        .unwrap()
        .unwrap();
    let r = f
        .store
        .commit_schedule_worker(
            &owner(),
            &worker(&r, WorkerUpdate::Checkpoint { completed_steps: 1 }, "step"),
        )
        .unwrap();
    let raw = f.raw();
    raw.execute_batch("CREATE TRIGGER fail_complete BEFORE INSERT ON agent_schedule_event WHEN NEW.kind='complete' BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    let cmd = worker(&r, WorkerUpdate::Complete, "complete");
    assert!(f.store.commit_schedule_worker(&owner(), &cmd).is_err());
    assert_eq!(f.store.get_schedule(&owner(), r.id).unwrap(), r);
    assert_eq!(count(&raw, "agent_schedule_result"), 0);
    raw.execute_batch("DROP TRIGGER fail_complete;").unwrap();
    let c = f.store.commit_schedule_worker(&owner(), &cmd).unwrap();
    assert_eq!(c.state, JobState::Completed);
    assert!(c.result_ref.is_some());
    assert_eq!(f.store.commit_schedule_worker(&owner(), &cmd).unwrap(), c);
    assert_eq!(count(&raw, "agent_schedule_result"), 1);
}

#[test]
fn cs_schs_008_corrupt_checkpoint_quarantines_only_one_job() {
    let mut f = Fixture::new(true);
    let (_, bad) = f.create("bad", 2);
    let (_, good) = f.create("good", 2);
    f.raw()
        .execute(
            "UPDATE agent_schedule_checkpoint SET payload_json='broken' WHERE job_id=?1",
            params![bad.id.to_string()],
        )
        .unwrap();
    let summary = f.store.recover_schedules(&owner()).unwrap();
    assert_eq!((summary.paused, summary.quarantined), (1, 1));
    assert!(f.store.get_schedule(&owner(), bad.id).is_err());
    let p = f.store.get_schedule(&owner(), good.id).unwrap();
    assert_eq!(p.state, JobState::Paused);
    f.store
        .schedule_command(&owner(), &control(&p, ScheduleCommand::Resume, "resume"))
        .unwrap();
    assert_eq!(
        f.store
            .claim_schedule_due(&owner(), true, now(), Uuid::new_v4())
            .unwrap()
            .unwrap()
            .id,
        good.id
    );
}

#[test]
fn cs_schs_009_failed_migration_rolls_back_all_partial_tables_and_keeps_tasks() {
    let mut f = Fixture::new(false);
    let task = f.store.create(&owner(), "old", None, "old").unwrap();
    let raw = f.raw();
    raw.execute_batch("CREATE TABLE agent_schedule_attempt (unexpected TEXT);")
        .unwrap();
    assert!(f.store.enable_scheduler(&owner()).is_err());
    assert!(raw.prepare("SELECT * FROM agent_schedule_work").is_err());
    assert_eq!(
        raw.query_row("SELECT minor FROM agent_task_schema_version", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(f.store.history(&owner(), task.task_id).unwrap().len(), 1);
    raw.execute_batch("DROP TABLE agent_schedule_attempt;")
        .unwrap();
    f.store.enable_scheduler(&owner()).unwrap();
}

#[test]
fn cs_schs_010_hash_unknown_version_parent_invalidation_and_owner_fail_closed() {
    let mut f = Fixture::new(true);
    let (input, j) = f.create("create", 2);
    let other = HostCaller::new("other").unwrap();
    assert!(matches!(
        f.store.get_schedule(&other, j.id),
        Err(AgentError::NotFound)
    ));
    assert!(matches!(
        f.store
            .claim_schedule_due(&other, true, now(), Uuid::new_v4()),
        Err(AgentError::NotFound)
    ));
    assert!(
        f.store
            .transition(
                &owner(),
                input.task_id,
                AgentCommand::Cancel,
                0,
                "parent-cancel",
            )
            .is_err(),
        "bound parent controls cannot bypass Scheduler"
    );
    // Tamper only the owned encrypted fixture to retain the original parent
    // invalidation regression now that legitimate generic writes are denied.
    let mut parent = f.store.get(&owner(), input.task_id).unwrap();
    parent.status = ocp_agent_runtime::TaskStatus::Cancelled;
    parent.revision += 1;
    let payload = serde_json::to_string(&parent).unwrap();
    let raw = f.raw();
    raw.execute(
        "UPDATE agent_task SET status='cancelled',revision=?1,snapshot_json=?2 WHERE task_id=?3",
        params![parent.revision, payload, input.task_id.to_string()],
    )
    .unwrap();
    raw.execute(
        "UPDATE agent_task_checkpoint SET revision=?1,payload_json=?2 WHERE task_id=?3",
        params![parent.revision, payload, input.task_id.to_string()],
    )
    .unwrap();
    assert!(f
        .store
        .claim_schedule_due(&owner(), true, now(), Uuid::new_v4())
        .unwrap()
        .is_none());
    assert!(f.store.get_schedule(&owner(), j.id).is_err());
    let raw = f.raw();
    raw.execute_batch("UPDATE agent_schedule_schema SET schema_hash='invalid';")
        .unwrap();
    assert!(f.store.recover_schedules(&owner()).is_err());
    assert!(EncryptedTaskStore::open_encrypted(
        &f.dir.path().join("task.db"),
        owner().profile_id(),
        &f.key
    )
    .is_err());
    raw.execute_batch("UPDATE agent_task_schema_version SET minor=99;")
        .unwrap();
    assert!(EncryptedTaskStore::open_encrypted(
        &f.dir.path().join("task.db"),
        owner().profile_id(),
        &f.key
    )
    .is_err());
}

#[test]
fn cs_schs_011_db_and_wal_do_not_contain_plaintext_job_schema_or_private_profile() {
    let mut f = Fixture::new(true);
    f.create("create", 2);
    for entry in std::fs::read_dir(f.dir.path()).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        for marker in [
            "s4-private-fixture-profile",
            "ocp.agent-schedule/1",
            "private fixture goal",
        ] {
            assert!(!bytes.windows(marker.len()).any(|b| b == marker.as_bytes()));
        }
    }
}

#[test]
fn cs_schs_012_capacity_and_bounded_history_are_enforced() {
    let mut f = Fixture::new(true);
    let mut first = None;
    for i in 0..32 {
        let (_, j) = f.create(&format!("job-{i}"), 1);
        if i == 0 {
            first = Some(j);
        }
    }
    let t = f.store.create(&owner(), "last", None, "last").unwrap();
    let input = CreateScheduleInput {
        schema: "ocp.agent-schedule-create/1".into(),
        task_id: t.task_id,
        due_at: now(),
        idempotency_key: "last".into(),
    };
    assert!(f.store.create_schedule(&owner(), &input, 1).is_err());
    assert_eq!(count(&f.raw(), "agent_schedule_work"), 32);
    let first = first.unwrap();
    f.store
        .schedule_command(
            &owner(),
            &control(&first, ScheduleCommand::Cancel, "cancel"),
        )
        .unwrap();
    f.store.create_schedule(&owner(), &input, 1).unwrap();
    assert!(f
        .store
        .schedule_history(&owner(), first.id, None, 65)
        .is_err());
    assert!(f
        .store
        .schedule_history(&owner(), first.id, None, 0)
        .is_err());
    let page = f
        .store
        .schedule_history(&owner(), first.id, None, 1)
        .unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(
        f.store
            .schedule_history(&owner(), first.id, Some(page[0].revision), 64)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn cs_schs_013_snapshot_task_identity_must_match_indexed_binding() {
    let mut f = Fixture::new(true);
    let (_, j) = f.create("one", 2);
    let t = f
        .store
        .create(&owner(), "different task", None, "other")
        .unwrap();
    f.raw()
        .execute(
            "UPDATE agent_schedule SET task_id=?1 WHERE job_id=?2",
            params![t.task_id.to_string(), j.id.to_string()],
        )
        .unwrap();
    assert!(matches!(
        f.store.get_schedule(&owner(), j.id),
        Err(AgentError::CheckpointCorrupt)
    ));
}

#[test]
fn cs_schs_014_active_snapshot_attempt_must_be_the_current_registered_claim() {
    let mut f = Fixture::new(true);
    f.create("one", 2);
    let mut r = f
        .store
        .claim_schedule_due(&owner(), true, now(), Uuid::new_v4())
        .unwrap()
        .unwrap();
    r.attempt_id = Some(Uuid::new_v4());
    let payload = serde_json::to_string(&r).unwrap();
    let raw = f.raw();
    raw.execute(
        "UPDATE agent_schedule SET snapshot_json=?1 WHERE job_id=?2",
        params![payload, r.id.to_string()],
    )
    .unwrap();
    raw.execute(
        "UPDATE agent_schedule_checkpoint SET payload_json=?1 WHERE job_id=?2",
        params![payload, r.id.to_string()],
    )
    .unwrap();
    assert!(matches!(
        f.store.get_schedule(&owner(), r.id),
        Err(AgentError::CheckpointCorrupt)
    ));
    // A corrupt active slot must not be silently freed for another worker.
    assert!(f
        .store
        .claim_schedule_due(&owner(), true, now(), Uuid::new_v4())
        .is_err());
    assert_eq!(f.store.recover_schedules(&owner()).unwrap().quarantined, 1);
}

#[test]
fn cs_schs_015_recovery_of_pending_cancel_is_unresolved_and_early_disabled_ticks_inert() {
    let mut f = Fixture::new(true);
    let (_, j) = f.create("one", 2);
    assert!(f
        .store
        .claim_schedule_due(&owner(), false, now() + Duration::days(1), Uuid::new_v4())
        .unwrap()
        .is_none());
    assert!(f
        .store
        .claim_schedule_due(&owner(), true, now() - Duration::seconds(1), Uuid::new_v4())
        .unwrap()
        .is_none());
    assert_eq!(count(&f.raw(), "agent_schedule_attempt"), 0);
    let r = f
        .store
        .claim_schedule_due(&owner(), true, now(), Uuid::new_v4())
        .unwrap()
        .unwrap();
    assert!(f
        .store
        .claim_schedule_due(&owner(), true, now(), r.attempt_id.unwrap())
        .unwrap()
        .is_none());
    f.store
        .schedule_command(&owner(), &control(&r, ScheduleCommand::Cancel, "cancel"))
        .unwrap();
    assert_eq!(f.store.recover_schedules(&owner()).unwrap().quarantined, 1);
    assert_eq!(
        f.store.get_schedule(&owner(), j.id).unwrap().state,
        JobState::Quarantined
    );
}

#[test]
fn cs_schs_016_owner_check_precedes_schema_and_invalid_keys_do_not_persist() {
    let mut f = Fixture::new(false);
    let other = HostCaller::new("other").unwrap();
    assert!(matches!(
        f.store
            .claim_schedule_due(&other, true, now(), Uuid::new_v4()),
        Err(AgentError::NotFound)
    ));
    f.store.enable_scheduler(&owner()).unwrap();
    f.store.recover_schedules(&owner()).unwrap();
    let (mut input, j) = f.create("one", 1);
    input.idempotency_key = "injected\n".into();
    assert!(f.store.create_schedule(&owner(), &input, 1).is_err());
    let mut cmd = control(&j, ScheduleCommand::Cancel, "valid");
    cmd.idempotency_key = "ก".repeat(43);
    assert!(f.store.schedule_command(&owner(), &cmd).is_err());
    assert_eq!(count(&f.raw(), "agent_schedule_dedupe"), 1);
}

#[test]
fn cs_schs_017_fixture_task_cascade_leaves_no_scheduler_orphans() {
    let mut f = Fixture::new(true);
    let (input, _) = f.create("one", 1);
    let r = f
        .store
        .claim_schedule_due(&owner(), true, now(), Uuid::new_v4())
        .unwrap()
        .unwrap();
    let r = f
        .store
        .commit_schedule_worker(
            &owner(),
            &worker(&r, WorkerUpdate::Checkpoint { completed_steps: 1 }, "step"),
        )
        .unwrap();
    f.store
        .commit_schedule_worker(&owner(), &worker(&r, WorkerUpdate::Complete, "complete"))
        .unwrap();
    let raw = f.raw();
    raw.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
    // Only this test's Task in a fresh temp database; not a production purge API.
    raw.execute(
        "DELETE FROM agent_task WHERE task_id=?1",
        params![input.task_id.to_string()],
    )
    .unwrap();
    for table in [
        "agent_schedule",
        "agent_schedule_work",
        "agent_schedule_checkpoint",
        "agent_schedule_event",
        "agent_schedule_attempt",
        "agent_schedule_result",
        "agent_schedule_dedupe",
    ] {
        assert_eq!(count(&raw, table), 0);
    }
}

#[test]
fn cs_schs_018_old_registered_attempt_cannot_validate_new_completed_result() {
    let mut f = Fixture::new(true);
    f.create("one", 1);
    let old = Uuid::new_v4();
    let r = f
        .store
        .claim_schedule_due(&owner(), true, now(), old)
        .unwrap()
        .unwrap();
    let r = f
        .store
        .commit_schedule_worker(
            &owner(),
            &worker(&r, WorkerUpdate::Checkpoint { completed_steps: 1 }, "step"),
        )
        .unwrap();
    let p = f
        .store
        .schedule_command(&owner(), &control(&r, ScheduleCommand::Pause, "pause"))
        .unwrap();
    let p = f
        .store
        .commit_schedule_worker(&owner(), &worker(&p, WorkerUpdate::AcknowledgeStop, "stop"))
        .unwrap();
    f.store
        .schedule_command(&owner(), &control(&p, ScheduleCommand::Resume, "resume"))
        .unwrap();
    let r = f
        .store
        .claim_schedule_due(&owner(), true, now(), Uuid::new_v4())
        .unwrap()
        .unwrap();
    let c = f
        .store
        .commit_schedule_worker(&owner(), &worker(&r, WorkerUpdate::Complete, "complete"))
        .unwrap();
    f.raw()
        .execute(
            "UPDATE agent_schedule_result SET attempt_id=?1 WHERE job_id=?2",
            params![old.to_string(), c.id.to_string()],
        )
        .unwrap();
    assert!(matches!(
        f.store.get_schedule(&owner(), c.id),
        Err(AgentError::CheckpointCorrupt)
    ));
}

#[test]
fn cs_schs_019_next_wake_is_owner_checked_and_does_not_claim() {
    let mut f = Fixture::new(true);
    assert!(f.store.next_schedule_wake(&owner()).unwrap().is_none());
    let (_, j) = f.create("due", 2);
    assert_eq!(
        f.store.next_schedule_wake(&owner()).unwrap(),
        Some(j.due_at)
    );
    assert_eq!(f.store.get_schedule(&owner(), j.id).unwrap(), j);
    assert!(f
        .store
        .next_schedule_wake(&HostCaller::new("other").unwrap())
        .is_err());
    f.store
        .claim_schedule_due(&owner(), true, now(), Uuid::new_v4())
        .unwrap()
        .unwrap();
    assert!(f.store.next_schedule_wake(&owner()).unwrap().is_none());
}
