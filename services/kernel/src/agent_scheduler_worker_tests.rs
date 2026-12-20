use super::*;
use ocp_agent_runtime::{InMemoryTaskStore, TaskRepository};
use ocp_agent_scheduler::{
    CreateScheduleInput, ScheduleCommand, ScheduleCommandInput, TaskBinding,
};
use std::time::Duration;

const OWNER: &str = "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10";
const SID: &str = "S-1-5-21-800";

fn fixture(steps: u32) -> (Arc<VerifiedTaskLease>, Uuid, HostCaller, Job) {
    let epoch = Uuid::new_v4();
    let lease =
        VerifiedTaskLease::after_cloud_verification(OWNER, SID, epoch, Duration::from_secs(30))
            .unwrap();
    let caller = HostCaller::new(&format!("ocp-cloud-{OWNER}")).unwrap();
    let mut tasks = InMemoryTaskStore::new();
    let task = tasks
        .create(&caller, "reference fixture", None, "task")
        .unwrap();
    let now = chrono::Utc::now();
    let binding = TaskBinding::for_task(&caller, &task, Uuid::new_v4(), steps).unwrap();
    let job = Job::create(
        &caller,
        &CreateScheduleInput {
            schema: "ocp.agent-schedule-create/1".into(),
            task_id: task.task_id,
            due_at: now,
            idempotency_key: "schedule".into(),
        },
        &binding,
        Uuid::now_v7(),
    )
    .unwrap();
    let claimed = job.claim(&caller, 0, now, Uuid::new_v4()).unwrap();
    (lease, epoch, caller, claimed)
}
fn worker(lease: &Arc<VerifiedTaskLease>, epoch: Uuid, job: &Job) -> ReferenceWorker {
    ReferenceWorker::from_committed_claim(Arc::clone(lease), OWNER, SID, epoch, job).unwrap()
}
fn apply(caller: &HostCaller, job: &Job, commit: &WorkerCommit) -> Result<Job, AgentError> {
    let next = match commit.update {
        WorkerUpdate::Checkpoint { completed_steps } => job.checkpoint(
            caller,
            commit.expected_revision,
            commit.attempt_id,
            completed_steps,
        ),
        WorkerUpdate::AcknowledgeStop => {
            job.acknowledge_stop(caller, commit.expected_revision, commit.attempt_id)
        }
        WorkerUpdate::Complete => panic!("primitive must never manufacture completion"),
    };
    next.map_err(|_| AgentError::InvalidTransition)
}

#[test]
fn constructor_is_inert_and_rejects_wrong_principal_or_inactive_claim() {
    let (lease, epoch, _, claimed) = fixture(3);
    for (owner, sid, generation) in [
        (OWNER, "S-1-5-21-other", epoch),
        (OWNER, SID, Uuid::new_v4()),
        ("0a229015-6a5d-7f31-8d5f-b3904c3b6b10", SID, epoch),
    ] {
        assert!(ReferenceWorker::from_committed_claim(
            Arc::clone(&lease),
            owner,
            sid,
            generation,
            &claimed
        )
        .is_err());
    }
    let mut other = claimed.clone();
    other.owner_profile_id = "other".into();
    assert!(
        ReferenceWorker::from_committed_claim(Arc::clone(&lease), OWNER, SID, epoch, &other)
            .is_err()
    );
    let inactive = claimed
        .recover(&HostCaller::new(&claimed.owner_profile_id).unwrap())
        .unwrap();
    assert!(ReferenceWorker::from_committed_claim(
        Arc::clone(&lease),
        OWNER,
        SID,
        epoch,
        &inactive
    )
    .is_err());
    assert_eq!(lease.active_count(), 0);
    let w = worker(&lease, epoch, &claimed);
    assert_eq!(claimed.completed_steps, 0);
    assert_eq!(lease.active_count(), 1);
    drop(w);
    assert_eq!(lease.active_count(), 0);
}

#[test]
fn explicit_steps_commit_once_each_and_readiness_is_not_completion() {
    let (lease, epoch, caller, mut current) = fixture(3);
    let mut w = worker(&lease, epoch, &current);
    for step in 1..=3 {
        let mut commits = 0;
        let boundary = w
            .advance(&current, |commit| {
                commits += 1;
                apply(&caller, &current, commit)
            })
            .unwrap();
        assert_eq!(commits, 1);
        let WorkerBoundary::Checkpoint(next) = boundary else {
            panic!("expected checkpoint")
        };
        assert_eq!(next.completed_steps, step);
        assert_eq!(next.state, JobState::Running);
        current = next;
    }
    assert!(matches!(
        w.advance(&current, |_| panic!("no fourth commit")),
        Ok(WorkerBoundary::ReadyForCompletion(_))
    ));
    assert!(current.result_ref.is_none());
    assert_eq!(
        lease.active_count(),
        1,
        "finisher must still retain authority"
    );
}

#[test]
fn pause_and_cancel_ack_only_last_committed_boundary() {
    for command in [ScheduleCommand::Pause, ScheduleCommand::Cancel] {
        let (lease, epoch, caller, current) = fixture(3);
        let mut w = worker(&lease, epoch, &current);
        let stopped = current
            .command(
                &caller,
                &ScheduleCommandInput {
                    job_id: current.id,
                    command,
                    expected_revision: current.revision,
                    idempotency_key: "stop".into(),
                },
            )
            .unwrap();
        let next = w
            .advance(&stopped, |commit| {
                assert!(matches!(commit.update, WorkerUpdate::AcknowledgeStop));
                apply(&caller, &stopped, commit)
            })
            .unwrap();
        let WorkerBoundary::SafeStop(next) = next else {
            panic!("expected safe stop")
        };
        assert_eq!(next.completed_steps, 0);
        assert_eq!(
            next.state,
            if command == ScheduleCommand::Pause {
                JobState::Paused
            } else {
                JobState::Cancelled
            }
        );
        assert_eq!(lease.active_count(), 0);
        assert!(w.advance(&next, |_| panic!("retired worker")).is_err());
    }
}

#[test]
fn stale_or_rebound_current_snapshot_never_reaches_persistence() {
    for kind in 0..6 {
        let (lease, epoch, _, current) = fixture(3);
        let mut w = worker(&lease, epoch, &current);
        let mut changed = current.clone();
        match kind {
            0 => changed.attempt_id = Some(Uuid::new_v4()),
            1 => changed.work_ref = Uuid::new_v4(),
            2 => changed.task_revision += 1,
            3 => changed.completed_steps += 1,
            4 => changed.revision += 1,
            _ => changed.total_steps += 1,
        }
        assert!(w.advance(&changed, |_| panic!("invalid snapshot")).is_err());
        assert_eq!(lease.active_count(), 0);
    }
}

#[test]
fn persistence_failure_or_forged_reply_retires_without_retry() {
    for forged in [false, true] {
        let (lease, epoch, _, current) = fixture(2);
        let mut w = worker(&lease, epoch, &current);
        assert!(w
            .advance(&current, |_| if forged {
                Ok(current.clone())
            } else {
                Err(AgentError::Backend("fixture failure".into()))
            })
            .is_err());
        assert_eq!(lease.active_count(), 0);
        assert!(w
            .advance(&current, |_| panic!("uncertain outcome cannot retry"))
            .is_err());
    }
}

#[test]
fn mid_step_revoke_prevents_checkpoint_and_releases_drain() {
    let (lease, epoch, _, current) = fixture(2);
    let mut w = worker(&lease, epoch, &current);
    let revoker = Arc::clone(&lease);
    w.after_step = Some(Box::new(move || revoker.revoke_now()));
    assert!(w
        .advance(&current, |_| panic!("revoked before persistence"))
        .is_err());
    assert_eq!(lease.active_count(), 0);
    lease.revoke_and_drain(Duration::from_millis(100)).unwrap();
    assert!(
        ReferenceWorker::from_committed_claim(Arc::clone(&lease), OWNER, SID, epoch, &current)
            .is_err()
    );
}

#[test]
fn logout_cannot_ack_while_live_worker_permit_remains() {
    let (lease, epoch, _, current) = fixture(2);
    let mut w = worker(&lease, epoch, &current);
    assert!(lease.revoke_and_drain(Duration::from_millis(1)).is_err());
    assert_eq!(lease.active_count(), 1);
    assert!(w.advance(&current, |_| panic!("logout worker")).is_err());
    lease.revoke_and_drain(Duration::from_millis(100)).unwrap();
}

#[test]
fn expired_lease_rejects_worker_advance() {
    let (_, epoch, _, current) = fixture(2);
    let lease =
        VerifiedTaskLease::after_cloud_verification(OWNER, SID, epoch, Duration::from_millis(100))
            .unwrap();
    let mut w = worker(&lease, epoch, &current);
    std::thread::sleep(Duration::from_millis(110));
    assert!(w.advance(&current, |_| panic!("expired lease")).is_err());
    assert_eq!(lease.active_count(), 0);
}

#[test]
fn revoke_during_commit_cannot_ack_or_report_progress_on_old_lease() {
    let (lease, epoch, caller, current) = fixture(2);
    let mut w = worker(&lease, epoch, &current);
    let result = w.advance(&current, |commit| {
        assert!(lease.revoke_and_drain(Duration::from_millis(1)).is_err());
        apply(&caller, &current, commit) // May have committed before drain ACK.
    });
    assert!(result.is_err());
    assert_eq!(lease.active_count(), 0);
    lease.revoke_and_drain(Duration::from_millis(100)).unwrap();
}

#[test]
fn real_encrypted_checkpoint_and_safe_stop_reopen_without_auto_execution() {
    use ocp_agent_task_store::{EncryptedTaskStore, InMemoryTaskKeyStore};
    let (lease, epoch, caller, _) = fixture(3);
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("worker.db");
    let mut keys = InMemoryTaskKeyStore::new();
    let mut store = EncryptedTaskStore::open_profile(&db, caller.profile_id(), &mut keys).unwrap();
    store.enable_scheduler(&caller).unwrap();
    store.recover_schedules(&caller).unwrap();
    let task = store
        .create(&caller, "reference encrypted fixture", None, "create")
        .unwrap();
    let now = chrono::Utc::now();
    let job = store
        .create_schedule(
            &caller,
            &CreateScheduleInput {
                schema: "ocp.agent-schedule-create/1".into(),
                task_id: task.task_id,
                due_at: now,
                idempotency_key: "schedule".into(),
            },
            3,
        )
        .unwrap();
    let claimed = store
        .claim_schedule_due(&caller, true, now, Uuid::new_v4())
        .unwrap()
        .unwrap();
    let mut w = worker(&lease, epoch, &claimed);
    let WorkerBoundary::Checkpoint(next) = w
        .advance(&claimed, |commit| {
            store.commit_schedule_worker(&caller, commit)
        })
        .unwrap()
    else {
        panic!("checkpoint")
    };
    assert_eq!(store.get_schedule(&caller, job.id).unwrap(), next);
    let digest = w.last_step_digest.unwrap();
    assert_ne!(digest, [0; 32]);
    let stopped = store
        .schedule_command(
            &caller,
            &ScheduleCommandInput {
                job_id: job.id,
                command: ScheduleCommand::Pause,
                expected_revision: next.revision,
                idempotency_key: "pause".into(),
            },
        )
        .unwrap();
    assert!(matches!(
        w.advance(&stopped, |commit| store
            .commit_schedule_worker(&caller, commit)),
        Ok(WorkerBoundary::SafeStop(_))
    ));
    assert_eq!(
        w.last_step_digest,
        Some(digest),
        "stop executes no new step"
    );
    assert_eq!(lease.active_count(), 0);
    drop(store);
    let mut reopened =
        EncryptedTaskStore::open_profile(&db, caller.profile_id(), &mut keys).unwrap();
    let persisted = reopened.get_schedule(&caller, job.id).unwrap();
    assert_eq!(persisted.state, JobState::Paused);
    assert_eq!(persisted.completed_steps, 1);
    assert!(
        reopened
            .claim_schedule_due(&caller, true, now, Uuid::new_v4())
            .is_err(),
        "fresh connection remains inert pending recovery"
    );
    assert_eq!(
        reopened.get(&caller, task.task_id).unwrap().status,
        ocp_agent_runtime::TaskStatus::Paused,
        "safe stop now atomically pauses the parent; never fake completed"
    );
}

#[test]
fn finisher_requires_all_steps_current_lease_and_exact_persisted_receipt() {
    for invalid in 0..3 {
        let (lease, epoch, caller, mut j) = fixture(1);
        if invalid != 0 {
            j = j
                .checkpoint(&caller, j.revision, j.attempt_id.unwrap(), 1)
                .unwrap();
        }
        let mut w = worker(&lease, epoch, &j);
        if invalid == 1 {
            lease.revoke_now();
        }
        assert!(w
            .finish(&j, |_| if invalid == 2 {
                Ok(j.clone())
            } else {
                panic!("invalid finish must not commit")
            })
            .is_err());
        assert_eq!(lease.active_count(), 0);
    }
    let (lease, epoch, caller, mut j) = fixture(1);
    j = j
        .checkpoint(&caller, j.revision, j.attempt_id.unwrap(), 1)
        .unwrap();
    let mut w = worker(&lease, epoch, &j);
    let done = w
        .finish(&j, |commit| {
            assert!(matches!(commit.update, WorkerUpdate::Complete));
            Ok(
                j.complete(&caller, j.revision, commit.attempt_id, Uuid::new_v4())
                    .unwrap(),
            )
        })
        .unwrap();
    assert_eq!(done.state, JobState::Completed);
    assert_eq!(lease.active_count(), 0);
    assert!(w.finish(&j, |_| panic!("retired finisher")).is_err());
}

#[test]
fn reference_worker_finishes_parent_and_result_atomically_in_encrypted_store() {
    use ocp_agent_task_store::{EncryptedTaskStore, InMemoryTaskKeyStore};
    let (lease, epoch, caller, _) = fixture(1);
    let dir = tempfile::tempdir().unwrap();
    let mut keys = InMemoryTaskKeyStore::new();
    let mut store = EncryptedTaskStore::open_profile(
        &dir.path().join("finish.db"),
        caller.profile_id(),
        &mut keys,
    )
    .unwrap();
    store.enable_scheduler(&caller).unwrap();
    store.recover_schedules(&caller).unwrap();
    let task = store
        .create(&caller, "reference work", None, "task")
        .unwrap();
    let now = chrono::Utc::now();
    store
        .create_schedule(
            &caller,
            &CreateScheduleInput {
                schema: "ocp.agent-schedule-create/1".into(),
                task_id: task.task_id,
                due_at: now,
                idempotency_key: "schedule".into(),
            },
            1,
        )
        .unwrap();
    let j = store
        .claim_schedule_due(&caller, true, now, Uuid::new_v4())
        .unwrap()
        .unwrap();
    let mut w = worker(&lease, epoch, &j);
    let WorkerBoundary::Checkpoint(step) = w
        .advance(&j, |commit| store.commit_schedule_worker(&caller, commit))
        .unwrap()
    else {
        panic!("checkpoint")
    };
    let done = w
        .finish(&step, |commit| {
            store.commit_schedule_worker(&caller, commit)
        })
        .unwrap();
    assert_eq!(store.get_schedule(&caller, done.id).unwrap(), done);
    assert_eq!(
        store.get(&caller, task.task_id).unwrap().status,
        ocp_agent_runtime::TaskStatus::Completed
    );
    assert!(done.result_ref.is_some());
    assert_eq!(lease.active_count(), 0);
}

#[test]
fn revocation_racing_finish_commit_denies_old_receipt_and_drains_permit() {
    let (lease, epoch, caller, mut j) = fixture(1);
    j = j
        .checkpoint(&caller, j.revision, j.attempt_id.unwrap(), 1)
        .unwrap();
    let mut w = worker(&lease, epoch, &j);
    assert!(w
        .finish(&j, |commit| {
            assert!(lease.revoke_and_drain(Duration::from_millis(1)).is_err());
            Ok(
                j.complete(&caller, j.revision, commit.attempt_id, Uuid::new_v4())
                    .unwrap(),
            )
        })
        .is_err());
    assert_eq!(lease.active_count(), 0);
    lease.revoke_and_drain(Duration::from_millis(100)).unwrap();
}
