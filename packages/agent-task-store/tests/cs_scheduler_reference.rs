#![cfg(feature = "scheduler-experimental")]
//! CS-SCHR: ADR-0067 reference/list addendum; SEC-022/033/040/041, X5.
use chrono::{TimeZone, Utc};
use ocp_agent_runtime::{AgentError, HostCaller, TaskRepository, TaskStatus};
use ocp_agent_scheduler::{Job, JobState, ScheduleCommand, ScheduleCommandInput};
use ocp_agent_task_store::{EncryptedTaskStore, TaskKey, WorkerCommit, WorkerUpdate};
use rusqlite::Connection;
use std::sync::{Arc, Barrier};
use uuid::Uuid;

const TABLES: &[&str] = &[
    "agent_task",
    "agent_task_event",
    "agent_task_checkpoint",
    "agent_schedule_work",
    "agent_schedule",
    "agent_schedule_checkpoint",
    "agent_schedule_event",
    "agent_schedule_task",
    "agent_schedule_dedupe",
];
struct Fixture {
    store: EncryptedTaskStore,
    raw: Connection,
    caller: HostCaller,
    dir: tempfile::TempDir,
    key: TaskKey,
}
fn due() -> chrono::DateTime<Utc> {
    Utc.timestamp_opt(1_800_000_000, 0).unwrap()
}
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let key = TaskKey::from_hex(&"ab".repeat(32)).unwrap();
        let caller = HostCaller::new("reference-store-fixture").unwrap();
        let mut store = EncryptedTaskStore::open_encrypted(
            &dir.path().join("task.db"),
            caller.profile_id(),
            &key,
        )
        .unwrap();
        store.enable_scheduler(&caller).unwrap();
        store.recover_schedules(&caller).unwrap();
        let raw = Connection::open(dir.path().join("task.db")).unwrap();
        raw.execute_batch(&format!("PRAGMA key=\"x'{}'\";", "ab".repeat(32)))
            .unwrap();
        Self {
            store,
            raw,
            caller,
            dir,
            key,
        }
    }
    fn create(&mut self, key: &str) -> Job {
        self.store
            .create_reference_schedule(&self.caller, due(), key)
            .unwrap()
    }
    fn counts(&self) -> Vec<i64> {
        TABLES
            .iter()
            .map(|table| {
                self.raw
                    .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                    .unwrap()
            })
            .collect()
    }
    fn reopen(&self) -> EncryptedTaskStore {
        EncryptedTaskStore::open_encrypted(
            &self.dir.path().join("task.db"),
            self.caller.profile_id(),
            &self.key,
        )
        .unwrap()
    }
}

#[test]
fn cs_schr_001_fixed_parent_job_history_checkpoint_and_anchor_commit_together() {
    let mut f = Fixture::new();
    let j = f.create("fixed");
    assert_eq!(
        (j.state, j.revision, j.completed_steps, j.total_steps),
        (JobState::Scheduled, 0, 0, 120)
    );
    assert_eq!(j.due_at, due());
    assert!(j.attempt_id.is_none() && j.result_ref.is_none());
    let t = f.store.get(&f.caller, j.task_id).unwrap();
    assert_eq!((t.status, t.revision), (TaskStatus::Queued, 0));
    assert_eq!(t.goal, "OCP Scheduler deterministic reference validation");
    assert!(t.presentation_character_id.is_none());
    assert_eq!(f.store.history(&f.caller, j.task_id).unwrap().len(), 1);
    assert_eq!(f.counts(), vec![1; TABLES.len()]);
    assert_eq!(f.store.get_schedule(&f.caller, j.id).unwrap(), j);
}

#[test]
fn cs_schr_002_replay_original_receipt_conflict_and_independent_task_key_scope() {
    let mut f = Fixture::new();
    let ordinary = f
        .store
        .create(&f.caller, "ordinary private goal", None, "same")
        .unwrap();
    let j = f.create("same");
    assert_ne!(ordinary.task_id, j.task_id);
    let paused = f
        .store
        .schedule_command(
            &f.caller,
            &ScheduleCommandInput {
                job_id: j.id,
                command: ScheduleCommand::Pause,
                expected_revision: 0,
                idempotency_key: "pause".into(),
            },
        )
        .unwrap();
    let before = f.counts();
    assert_eq!(f.create("same"), j);
    assert_eq!(f.store.get_schedule(&f.caller, j.id).unwrap(), paused);
    assert!(matches!(
        f.store
            .create_reference_schedule(&f.caller, due() + chrono::Duration::seconds(1), "same"),
        Err(AgentError::IdempotencyConflict)
    ));
    assert_eq!(f.counts(), before);
}

#[test]
fn cs_schr_003_each_write_group_failure_rolls_back_no_orphan_or_dedupe() {
    for table in TABLES {
        let mut f = Fixture::new();
        f.raw.execute_batch(&format!("CREATE TRIGGER fixture_fail BEFORE INSERT ON {table} BEGIN SELECT RAISE(ABORT,'fixture'); END;")).unwrap();
        assert!(
            f.store
                .create_reference_schedule(&f.caller, due(), "rollback")
                .is_err(),
            "failure not injected: {table}"
        );
        assert_eq!(f.counts(), vec![0; TABLES.len()], "orphan after {table}");
        f.raw.execute_batch("DROP TRIGGER fixture_fail;").unwrap();
        f.create("rollback");
        assert_eq!(f.counts(), vec![1; TABLES.len()]);
    }
}

#[test]
fn cs_schr_004_full_queue_denial_has_no_parent_and_terminal_frees_capacity() {
    let mut f = Fixture::new();
    let first = f.create("first");
    for n in 1..32 {
        f.create(&format!("job-{n}"));
    }
    let before = f.counts();
    assert!(f
        .store
        .create_reference_schedule(&f.caller, due(), "overflow")
        .is_err());
    assert_eq!(f.counts(), before);
    assert_eq!(f.create("first"), first, "dedupe before capacity");
    f.store
        .schedule_command(
            &f.caller,
            &ScheduleCommandInput {
                job_id: first.id,
                command: ScheduleCommand::Cancel,
                expected_revision: 0,
                idempotency_key: "cancel".into(),
            },
        )
        .unwrap();
    f.create("overflow");
    let page = f.store.list_schedules(&f.caller, None, 32).unwrap();
    assert_eq!(page.jobs.len(), 32);
    assert_eq!(page.next_cursor, page.jobs.last().map(|j| j.id));
    assert!(page
        .jobs
        .iter()
        .any(|j| j.id == first.id && j.state == JobState::Cancelled));
    let tail = f
        .store
        .list_schedules(&f.caller, page.next_cursor, 32)
        .unwrap();
    assert_eq!(tail.jobs.len(), 1);
    assert!(tail.next_cursor.is_none());
}

#[test]
fn cs_schr_005_concurrent_same_key_creates_one_combined_receipt() {
    let f = Fixture::new();
    let barrier = Arc::new(Barrier::new(3));
    let mut threads = Vec::new();
    for _ in 0..2 {
        let mut store = f.reopen();
        store.recover_schedules(&f.caller).unwrap();
        let caller = HostCaller::new(f.caller.profile_id()).unwrap();
        let barrier = barrier.clone();
        threads.push(std::thread::spawn(move || {
            barrier.wait();
            store
                .create_reference_schedule(&caller, due(), "concurrent")
                .unwrap()
        }));
    }
    barrier.wait();
    let a = threads.remove(0).join().unwrap();
    let b = threads.remove(0).join().unwrap();
    assert_eq!(a, b);
    assert_eq!(f.counts(), vec![1; TABLES.len()]);
}

#[test]
fn cs_schr_006_reopen_list_is_inert_and_replay_cannot_resume_recovered_work() {
    let mut f = Fixture::new();
    let j = f.create("restart");
    f.store = f.reopen();
    let before = f.counts();
    assert_eq!(
        f.store.list_schedules(&f.caller, None, 32).unwrap().jobs,
        vec![j.clone()]
    );
    assert_eq!(f.counts(), before);
    assert!(f
        .store
        .create_reference_schedule(&f.caller, due(), "restart")
        .is_err());
    f.store.recover_schedules(&f.caller).unwrap();
    assert_eq!(f.create("restart"), j);
    let page = f.store.list_schedules(&f.caller, None, 32).unwrap();
    assert_eq!(
        (page.jobs[0].state, page.jobs[0].completed_steps),
        (JobState::Paused, 0)
    );
    assert_eq!(
        f.store.get(&f.caller, j.task_id).unwrap().status,
        TaskStatus::Paused
    );
}

#[test]
fn cs_schr_007_pages_have_no_duplicates_missing_cursor_lookup_or_read_mutation() {
    let mut f = Fixture::new();
    assert!(f
        .store
        .list_schedules(&f.caller, None, 2)
        .unwrap()
        .jobs
        .is_empty());
    let mut ids: Vec<_> = (0..7).map(|n| f.create(&format!("page-{n}")).id).collect();
    ids.sort();
    let before = f.counts();
    let mut cursor = None;
    let mut seen = Vec::new();
    loop {
        let page = f.store.list_schedules(&f.caller, cursor, 2).unwrap();
        assert!(page.jobs.len() <= 2);
        seen.extend(page.jobs.iter().map(|j| j.id));
        if page.next_cursor.is_none() {
            break;
        }
        assert_eq!(page.next_cursor, page.jobs.last().map(|j| j.id));
        cursor = page.next_cursor;
    }
    assert_eq!(seen, ids);
    assert_eq!(f.counts(), before);
    let absent = Uuid::parse_str("00000000-0000-7000-8000-000000000001").unwrap();
    assert_eq!(
        f.store
            .list_schedules(&f.caller, Some(absent), 32)
            .unwrap()
            .jobs
            .len(),
        7
    );
    assert!(f
        .store
        .list_schedules(&f.caller, Some(*ids.last().unwrap()), 2)
        .unwrap()
        .jobs
        .is_empty());
}

#[test]
fn cs_schr_008_owner_key_cursor_and_limit_fail_closed_without_writes() {
    let mut f = Fixture::new();
    let other = HostCaller::new("other-fixture").unwrap();
    assert!(matches!(
        f.store.create_reference_schedule(&other, due(), "denied"),
        Err(AgentError::NotFound)
    ));
    assert!(matches!(
        f.store.list_schedules(&other, None, 32),
        Err(AgentError::NotFound)
    ));
    for key in ["", " ", "a\n", &"x".repeat(129)] {
        assert!(f
            .store
            .create_reference_schedule(&f.caller, due(), key)
            .is_err());
    }
    for limit in [0, 33, u32::MAX] {
        assert!(f.store.list_schedules(&f.caller, None, limit).is_err());
    }
    for cursor in [
        Uuid::nil(),
        Uuid::new_v4(),
        Uuid::parse_str("00000000-0000-7000-0000-000000000001").unwrap(),
    ] {
        assert!(f.store.list_schedules(&f.caller, Some(cursor), 32).is_err());
    }
    assert_eq!(f.counts(), vec![0; TABLES.len()]);
}

#[test]
fn cs_schr_009_corrupt_selected_or_lookahead_fails_whole_page_without_repair() {
    for corrupt_lookahead in [false, true] {
        let mut f = Fixture::new();
        let mut jobs = [f.create("one"), f.create("two")];
        jobs.sort_by_key(|j| j.id);
        let id = jobs[usize::from(corrupt_lookahead)].id;
        f.raw
            .execute(
                "UPDATE agent_schedule_checkpoint SET payload_json='{}' WHERE job_id=?1",
                [id.to_string()],
            )
            .unwrap();
        let before = f.counts();
        assert!(f.store.list_schedules(&f.caller, None, 1).is_err());
        assert_eq!(f.counts(), before);
        let state: String = f
            .raw
            .query_row(
                "SELECT state FROM agent_schedule WHERE job_id=?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(state, "scheduled", "list never quarantines/repairs");
    }
}

#[test]
fn cs_schr_010_list_filters_foreign_row_and_exact_page_has_no_cursor() {
    let mut f = Fixture::new();
    let a = f.create("own");
    let b = f.create("foreign");
    let exact = f.store.list_schedules(&f.caller, None, 2).unwrap();
    assert_eq!(exact.jobs.len(), 2);
    assert!(exact.next_cursor.is_none());
    f.raw
        .execute(
            "UPDATE agent_schedule SET owner_profile_id='foreign-fixture' WHERE job_id=?1",
            [b.id.to_string()],
        )
        .unwrap();
    let page = f.store.list_schedules(&f.caller, None, 32).unwrap();
    assert_eq!(page.jobs, vec![a]);
    assert!(page.next_cursor.is_none());
}

#[test]
fn cs_schr_011_corrupt_parent_checkpoint_is_not_a_valid_page() {
    let mut f = Fixture::new();
    let j = f.create("parent");
    f.raw
        .execute(
            "UPDATE agent_task_checkpoint SET payload_json='{}' WHERE task_id=?1",
            [j.task_id.to_string()],
        )
        .unwrap();
    assert!(matches!(
        f.store.list_schedules(&f.caller, None, 32),
        Err(AgentError::CheckpointCorrupt)
    ));
}

#[test]
fn cs_schr_012_completed_reference_is_discoverable_but_missing_result_denies_page() {
    let mut f = Fixture::new();
    let original = f.create("completed");
    let mut j = f
        .store
        .claim_schedule_due(&f.caller, true, due(), Uuid::new_v4())
        .unwrap()
        .unwrap();
    // Trusted Store-only commit fixtures, NOT actual worker computation.
    for step in 1..=120 {
        j = f
            .store
            .commit_schedule_worker(
                &f.caller,
                &WorkerCommit {
                    job_id: j.id,
                    expected_revision: j.revision,
                    attempt_id: j.attempt_id.unwrap(),
                    update: WorkerUpdate::Checkpoint {
                        completed_steps: step,
                    },
                    idempotency_key: format!("step-{step}"),
                },
            )
            .unwrap();
    }
    j = f
        .store
        .commit_schedule_worker(
            &f.caller,
            &WorkerCommit {
                job_id: j.id,
                expected_revision: j.revision,
                attempt_id: j.attempt_id.unwrap(),
                update: WorkerUpdate::Complete,
                idempotency_key: "complete".into(),
            },
        )
        .unwrap();
    assert_eq!(j.state, JobState::Completed);
    assert_eq!(f.create("completed"), original);
    assert_eq!(
        f.store.list_schedules(&f.caller, None, 32).unwrap().jobs,
        vec![j.clone()]
    );
    assert!(f.store.get_result(&f.caller, j.task_id).unwrap().is_none());
    f.raw
        .execute(
            "DELETE FROM agent_schedule_result WHERE job_id=?1",
            [j.id.to_string()],
        )
        .unwrap();
    assert!(matches!(
        f.store.list_schedules(&f.caller, None, 32),
        Err(AgentError::CheckpointCorrupt)
    ));
}
