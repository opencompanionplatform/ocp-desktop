#![cfg(feature = "scheduler-experimental")]
//! CS-SCH-TASK: ADR-0067/0062 atomic lifecycle, SEC-022/033/040.
use chrono::Utc;
use ocp_agent_runtime::{AgentCommand, AgentError, HostCaller, TaskRepository, TaskStatus};
use ocp_agent_scheduler::{
    CreateScheduleInput, Job, JobState, ScheduleCommand, ScheduleCommandInput,
};
use ocp_agent_task_store::{EncryptedTaskStore, TaskKey, WorkerCommit, WorkerUpdate};
use rusqlite::{params, Connection};
use uuid::Uuid;

struct Fixture {
    store: EncryptedTaskStore,
    raw: Connection,
    dir: tempfile::TempDir,
    key: TaskKey,
    caller: HostCaller,
}
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let key = TaskKey::from_hex(&"ab".repeat(32)).unwrap();
        let caller = HostCaller::new("coupled-fixture").unwrap();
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
            dir,
            key,
            caller,
        }
    }
    fn create(&mut self, key: &str, steps: u32) -> Job {
        let task = self
            .store
            .create(
                &self.caller,
                &format!("bounded reference work source sha256={}", "00".repeat(32)),
                None,
                key,
            )
            .unwrap();
        self.store
            .create_schedule(
                &self.caller,
                &CreateScheduleInput {
                    schema: "ocp.agent-schedule-create/1".into(),
                    task_id: task.task_id,
                    due_at: Utc::now(),
                    idempotency_key: key.into(),
                },
                steps,
            )
            .unwrap()
    }
    fn claim(&mut self) -> Job {
        self.store
            .claim_schedule_due(&self.caller, true, Utc::now(), Uuid::new_v4())
            .unwrap()
            .unwrap()
    }
    fn worker(&mut self, j: &Job, update: WorkerUpdate, key: &str) -> Result<Job, AgentError> {
        self.store.commit_schedule_worker(
            &self.caller,
            &WorkerCommit {
                job_id: j.id,
                expected_revision: j.revision,
                attempt_id: j.attempt_id.unwrap(),
                update,
                idempotency_key: key.into(),
            },
        )
    }
    fn command(&mut self, j: &Job, command: ScheduleCommand, key: &str) -> Job {
        self.store
            .schedule_command(
                &self.caller,
                &ScheduleCommandInput {
                    job_id: j.id,
                    expected_revision: j.revision,
                    command,
                    idempotency_key: key.into(),
                },
            )
            .unwrap()
    }
    fn parent(&self, j: &Job) -> ocp_agent_runtime::AgentTask {
        self.store.get(&self.caller, j.task_id).unwrap()
    }
}

#[test]
fn cs_scht_001_claim_progress_and_complete_have_atomic_parent_history() {
    let mut f = Fixture::new();
    let j = f.create("create", 1);
    assert_eq!(f.parent(&j).status, TaskStatus::Queued);
    let running = f.claim();
    assert_eq!(
        (f.parent(&j).status, f.parent(&j).revision),
        (TaskStatus::Running, 2)
    );
    let step = f
        .worker(
            &running,
            WorkerUpdate::Checkpoint { completed_steps: 1 },
            "step",
        )
        .unwrap();
    assert_eq!(f.parent(&j).revision, 3);
    let done = f.worker(&step, WorkerUpdate::Complete, "complete").unwrap();
    assert_eq!(
        (f.parent(&j).status, f.parent(&j).revision),
        (TaskStatus::Completed, 4)
    );
    assert_eq!(
        f.worker(&step, WorkerUpdate::Complete, "complete").unwrap(),
        done
    );
    assert_eq!(f.store.history(&f.caller, j.task_id).unwrap().len(), 5);
    assert!(done.result_ref.is_some());
    assert!(
        f.store.get_result(&f.caller, j.task_id).unwrap().is_none(),
        "not a fabricated Skill result"
    );
    assert_eq!(f.store.get_schedule(&f.caller, j.id).unwrap(), done);
    f.store = EncryptedTaskStore::open_encrypted(
        &f.dir.path().join("task.db"),
        f.caller.profile_id(),
        &f.key,
    )
    .unwrap();
    assert_eq!(f.store.get_schedule(&f.caller, j.id).unwrap(), done);
    assert_eq!(f.parent(&j).status, TaskStatus::Completed);
}

#[test]
fn cs_scht_002_pending_stop_is_not_parent_stop_until_worker_ack() {
    for command in [ScheduleCommand::Pause, ScheduleCommand::Cancel] {
        let mut f = Fixture::new();
        f.create("create", 3);
        let r = f.claim();
        let pending = f.command(&r, command, "stop");
        assert_eq!(
            (f.parent(&r).status, f.parent(&r).revision),
            (TaskStatus::Running, 2)
        );
        let stopped = f
            .worker(&pending, WorkerUpdate::AcknowledgeStop, "ack")
            .unwrap();
        assert_eq!(
            f.parent(&stopped).status,
            if command == ScheduleCommand::Pause {
                TaskStatus::Paused
            } else {
                TaskStatus::Cancelled
            }
        );
        assert_eq!(f.parent(&stopped).revision, 3);
        assert!(f.worker(&r, WorkerUpdate::Complete, "late").is_err());
    }
}

#[test]
fn cs_scht_003_generic_task_mutation_and_recovery_cannot_split_binding() {
    let mut f = Fixture::new();
    let j = f.create("create", 2);
    assert!(f
        .store
        .transition(&f.caller, j.task_id, AgentCommand::Run, 0, "bypass")
        .is_err());
    let r = f.claim();
    assert!(f
        .store
        .transition(
            &f.caller,
            j.task_id,
            AgentCommand::Cancel,
            f.parent(&j).revision,
            "bypass-cancel"
        )
        .is_err());
    assert_eq!(f.store.recover_interrupted().unwrap(), 0);
    assert_eq!(f.store.get_schedule(&f.caller, r.id).unwrap(), r);
}

#[test]
fn cs_scht_004_restart_pauses_parent_and_new_attempt_fences_old_reply() {
    let mut f = Fixture::new();
    f.create("create", 3);
    let r = f.claim();
    let step = f
        .worker(&r, WorkerUpdate::Checkpoint { completed_steps: 1 }, "step")
        .unwrap();
    f.store = EncryptedTaskStore::open_encrypted(
        &f.dir.path().join("task.db"),
        f.caller.profile_id(),
        &f.key,
    )
    .unwrap();
    assert_eq!(
        f.store.get_schedule(&f.caller, step.id).unwrap(),
        step,
        "open does not mutate"
    );
    assert_eq!(f.store.recover_schedules(&f.caller).unwrap().paused, 1);
    let paused = f.store.get_schedule(&f.caller, step.id).unwrap();
    assert_eq!(
        (f.parent(&paused).status, paused.completed_steps),
        (TaskStatus::Paused, 1)
    );
    let ready = f.command(&paused, ScheduleCommand::Resume, "resume");
    assert_eq!(f.parent(&ready).status, TaskStatus::Queued);
    let new = f.claim();
    assert_ne!(new.attempt_id, step.attempt_id);
    assert!(f
        .worker(
            &step,
            WorkerUpdate::Checkpoint { completed_steps: 2 },
            "old"
        )
        .is_err());
    assert_eq!(
        f.worker(&new, WorkerUpdate::Checkpoint { completed_steps: 2 }, "new")
            .unwrap()
            .completed_steps,
        2
    );
}

#[test]
fn cs_scht_005_failed_parent_audit_rolls_back_claim_and_result() {
    let mut f = Fixture::new();
    let j = f.create("create", 1);
    f.raw.execute_batch("CREATE TRIGGER fail_task BEFORE INSERT ON agent_task_event WHEN NEW.seq>0 BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    assert!(f
        .store
        .claim_schedule_due(&f.caller, true, Utc::now(), Uuid::new_v4())
        .is_err());
    assert_eq!(f.store.get_schedule(&f.caller, j.id).unwrap(), j);
    assert_eq!(f.parent(&j).revision, 0);
    assert_eq!(
        f.raw
            .query_row("SELECT count(*) FROM agent_schedule_attempt", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    f.raw.execute_batch("DROP TRIGGER fail_task;").unwrap();
    let r = f.claim();
    let s = f
        .worker(&r, WorkerUpdate::Checkpoint { completed_steps: 1 }, "step")
        .unwrap();
    let before = f.parent(&s);
    f.raw.execute_batch("CREATE TRIGGER fail_done BEFORE INSERT ON agent_task_event WHEN NEW.seq=4 BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    assert!(f.worker(&s, WorkerUpdate::Complete, "done").is_err());
    assert_eq!(f.parent(&s), before);
    assert_eq!(f.store.get_schedule(&f.caller, s.id).unwrap(), s);
    assert_eq!(
        f.raw
            .query_row("SELECT count(*) FROM agent_schedule_result", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    f.raw.execute_batch("DROP TRIGGER fail_done;").unwrap();
    assert_eq!(
        f.worker(&s, WorkerUpdate::Complete, "done").unwrap().state,
        JobState::Completed
    );
}

#[test]
fn cs_scht_006_corrupt_anchor_isolated_and_owner_cannot_bypass() {
    let mut f = Fixture::new();
    let bad = f.create("bad", 2);
    let good = f.create("good", 2);
    f.raw
        .execute(
            "UPDATE agent_schedule_task SET task_revision=99 WHERE job_id=?1",
            params![bad.id.to_string()],
        )
        .unwrap();
    assert!(f.store.get_schedule(&f.caller, bad.id).is_err());
    let summary = f.store.recover_schedules(&f.caller).unwrap();
    assert_eq!((summary.paused, summary.quarantined), (1, 1));
    let paused = f.store.get_schedule(&f.caller, good.id).unwrap();
    assert_eq!(f.parent(&paused).status, TaskStatus::Paused);
    assert!(f
        .store
        .get_schedule(&HostCaller::new("other").unwrap(), good.id)
        .is_err());
}

#[test]
fn cs_scht_007_new_schema_and_unknown_hash_fail_closed() {
    let mut f = Fixture::new();
    assert_eq!(
        f.raw
            .query_row("SELECT minor FROM agent_task_schema_version", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        3
    );
    f.raw
        .execute_batch("UPDATE agent_schedule_task_schema SET schema_hash='bad';")
        .unwrap();
    assert!(f.store.recover_schedules(&f.caller).is_err());
}

fn legacy_v2(f: &Fixture) {
    // Owned disposable fixture simulates the unchanged S4.2 migration/schema.
    f.raw.execute_batch("DROP TABLE agent_schedule_task; DROP TABLE agent_schedule_task_schema; UPDATE agent_task_schema_version SET minor=2;").unwrap();
}

#[test]
fn cs_scht_008_empty_legacy_upgrade_explicit_and_preserves_old_tasks() {
    let mut f = Fixture::new();
    let task = f
        .store
        .create(&f.caller, "existing ordinary task", None, "ordinary")
        .unwrap();
    legacy_v2(&f);
    f.store = EncryptedTaskStore::open_encrypted(
        &f.dir.path().join("task.db"),
        f.caller.profile_id(),
        &f.key,
    )
    .unwrap();
    assert_eq!(
        f.raw
            .query_row("SELECT minor FROM agent_task_schema_version", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert!(f.raw.prepare("SELECT * FROM agent_schedule_task").is_err());
    assert!(f.store.recover_schedules(&f.caller).is_err());
    f.store.enable_scheduler(&f.caller).unwrap();
    assert_eq!(
        f.raw
            .query_row("SELECT minor FROM agent_task_schema_version", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        3
    );
    assert_eq!(f.store.get(&f.caller, task.task_id).unwrap(), task);
}

#[test]
fn cs_scht_009_nonempty_legacy_upgrade_refuses_without_deleting_or_adopting() {
    let mut f = Fixture::new();
    let j = f.create("legacy", 2);
    legacy_v2(&f);
    f.store = EncryptedTaskStore::open_encrypted(
        &f.dir.path().join("task.db"),
        f.caller.profile_id(),
        &f.key,
    )
    .unwrap();
    assert!(f.store.enable_scheduler(&f.caller).is_err());
    assert!(f
        .store
        .claim_schedule_due(&f.caller, true, Utc::now(), Uuid::new_v4())
        .is_err());
    assert_eq!(
        f.raw
            .query_row("SELECT minor FROM agent_task_schema_version", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert_eq!(
        f.raw
            .query_row("SELECT count(*) FROM agent_schedule", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(f.parent(&j).status, TaskStatus::Queued);
    assert!(f.raw.prepare("SELECT * FROM agent_schedule_task").is_err());
}

#[test]
fn cs_scht_010_failed_upgrade_rolls_back_partial_ddl_and_version() {
    let mut f = Fixture::new();
    legacy_v2(&f);
    f.raw
        .execute_batch("CREATE TABLE agent_schedule_task_schema(unexpected TEXT);")
        .unwrap();
    assert!(f.store.enable_scheduler(&f.caller).is_err());
    assert!(f.raw.prepare("SELECT * FROM agent_schedule_task").is_err());
    assert_eq!(
        f.raw
            .query_row("SELECT minor FROM agent_task_schema_version", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        2
    );
    f.raw
        .execute_batch("DROP TABLE agent_schedule_task_schema;")
        .unwrap();
    f.store.enable_scheduler(&f.caller).unwrap();
}

#[test]
fn cs_scht_011_skill_completion_cannot_bypass_bound_running_task() {
    let mut f = Fixture::new();
    let j = f.create("create", 2);
    f.claim();
    let result = ocp_agent_task_store::AgentTaskResult {
        schema: "ocp.agent-result/1".into(),
        skill_id: "meeting-notes".into(),
        skill_version: "1.0.0".into(),
        source_sha256: "00".repeat(32),
        output: serde_json::json!({"fixture":true}),
    };
    assert!(matches!(
        f.store
            .complete_with_result(&f.caller, j.task_id, 2, "illegal-result", &result),
        Err(AgentError::InvalidTransition)
    ));
    assert_eq!(
        (f.parent(&j).status, f.parent(&j).revision),
        (TaskStatus::Running, 2)
    );
    assert!(f.store.get_result(&f.caller, j.task_id).unwrap().is_none());
}

#[test]
fn cs_scht_012_uncertain_cancel_quarantines_job_and_pauses_parent_and_future_work() {
    let mut f = Fixture::new();
    f.create("running", 2);
    let r = f.claim();
    let future_task = f
        .store
        .create(&f.caller, "future reference work", None, "future")
        .unwrap();
    let future = f
        .store
        .create_schedule(
            &f.caller,
            &CreateScheduleInput {
                schema: "ocp.agent-schedule-create/1".into(),
                task_id: future_task.task_id,
                due_at: Utc::now() + chrono::Duration::hours(1),
                idempotency_key: "future".into(),
            },
            2,
        )
        .unwrap();
    f.command(&r, ScheduleCommand::Cancel, "cancel");
    let summary = f.store.recover_schedules(&f.caller).unwrap();
    assert_eq!((summary.paused, summary.quarantined), (1, 1));
    let quarantined = f.store.get_schedule(&f.caller, r.id).unwrap();
    assert_eq!(quarantined.state, JobState::Quarantined);
    assert_eq!(f.parent(&r).status, TaskStatus::Paused);
    assert_eq!(f.parent(&future).status, TaskStatus::Paused);
    assert!(f.worker(&r, WorkerUpdate::Complete, "late").is_err());
}

#[test]
fn cs_scht_013_missing_anchor_or_index_status_cannot_reopen_task_bypass() {
    for missing in [false, true] {
        let mut f = Fixture::new();
        let j = f.create("create", 2);
        f.claim();
        if missing {
            f.raw
                .execute(
                    "DELETE FROM agent_schedule_task WHERE job_id=?1",
                    params![j.id.to_string()],
                )
                .unwrap();
        } else {
            f.raw
                .execute(
                    "UPDATE agent_task SET status='queued' WHERE task_id=?1",
                    params![j.task_id.to_string()],
                )
                .unwrap();
        }
        assert!(f.store.get_schedule(&f.caller, j.id).is_err());
        assert!(f
            .store
            .transition(&f.caller, j.task_id, AgentCommand::Cancel, 2, "bypass")
            .is_err());
    }
}

#[test]
fn cs_scht_014_late_dedupe_failure_rolls_back_parent_checkpoint_and_both_histories() {
    let mut f = Fixture::new();
    f.create("create", 2);
    let r = f.claim();
    let before = f.parent(&r);
    f.raw.execute_batch("CREATE TRIGGER fail_receipt BEFORE INSERT ON agent_schedule_dedupe WHEN NEW.kind='checkpoint' BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    assert!(f
        .worker(&r, WorkerUpdate::Checkpoint { completed_steps: 1 }, "step")
        .is_err());
    assert_eq!(f.parent(&r), before);
    assert_eq!(f.store.get_schedule(&f.caller, r.id).unwrap(), r);
    assert_eq!(f.store.history(&f.caller, r.task_id).unwrap().len(), 3);
    f.raw.execute_batch("DROP TRIGGER fail_receipt;").unwrap();
    assert_eq!(
        f.worker(&r, WorkerUpdate::Checkpoint { completed_steps: 1 }, "step")
            .unwrap()
            .completed_steps,
        1
    );
}
