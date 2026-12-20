//! CS-SCH: ADR-0067 / AGENT_SCHEDULER_API; NFR-003, SEC-033/040/041.
//! HostCaller here is a fixture, not evidence of live host authentication.
use chrono::{DateTime, Duration, TimeZone, Utc};
use ocp_agent_runtime::{HostCaller, InMemoryTaskStore, OcpAgentEngine};
use ocp_agent_scheduler::{
    next_due, next_wake, CreateScheduleInput, Job, JobState, ScheduleCommand, ScheduleCommandInput,
    SchedulerError, TaskBinding,
};
use uuid::Uuid;

fn now() -> DateTime<Utc> {
    Utc.timestamp_opt(1_800_000_000, 0).unwrap()
}
fn owner() -> HostCaller {
    HostCaller::new("fixture-a").unwrap()
}
fn job(steps: u32) -> Job {
    let caller = owner();
    let mut engine = OcpAgentEngine::new(InMemoryTaskStore::new());
    let task = engine
        .create_task(&caller, "not copied into job", None, "create")
        .unwrap();
    let binding = TaskBinding::for_task(&caller, &task, Uuid::new_v4(), steps).unwrap();
    let input = CreateScheduleInput {
        schema: "ocp.agent-schedule-create/1".into(),
        task_id: task.task_id,
        due_at: now(),
        idempotency_key: "schedule".into(),
    };
    Job::create(&caller, &input, &binding, Uuid::now_v7()).unwrap()
}
fn control(j: &Job, command: ScheduleCommand) -> ScheduleCommandInput {
    ScheduleCommandInput {
        job_id: j.id,
        command,
        expected_revision: j.revision,
        idempotency_key: "control".into(),
    }
}
fn running(steps: u32) -> Job {
    let j = job(steps);
    j.claim(&owner(), j.revision, now(), Uuid::new_v4())
        .unwrap()
}

#[test]
fn cs_sch_001_creation_is_inert_and_selection_requires_enable_and_due_time() {
    let j = job(3);
    assert_eq!(
        (j.state, j.revision, j.completed_steps, j.attempt_id),
        (JobState::Scheduled, 0, 0, None)
    );
    assert_eq!(
        next_due(&owner(), std::slice::from_ref(&j), false, now()).unwrap(),
        None
    );
    assert_eq!(
        next_due(
            &owner(),
            std::slice::from_ref(&j),
            true,
            now() - Duration::seconds(1)
        )
        .unwrap(),
        None
    );
    assert_eq!(
        next_due(&owner(), std::slice::from_ref(&j), true, now()).unwrap(),
        Some(j.id)
    );
    assert_eq!(next_wake(&owner(), &[j], true).unwrap(), Some(now()));
}

#[test]
fn cs_sch_002_clock_jumps_and_repeated_ticks_do_not_reclaim_running_job() {
    let j = job(3);
    assert_eq!(
        next_due(
            &owner(),
            std::slice::from_ref(&j),
            true,
            now() - Duration::days(1)
        )
        .unwrap(),
        None
    );
    let r = j
        .claim(&owner(), 0, now() + Duration::days(1), Uuid::new_v4())
        .unwrap();
    assert_eq!(
        next_due(
            &owner(),
            std::slice::from_ref(&r),
            true,
            now() + Duration::days(10)
        )
        .unwrap(),
        None
    );
    assert_eq!(
        r.claim(&owner(), r.revision, now(), Uuid::new_v4()),
        Err(SchedulerError::InvalidTransition)
    );
}

#[test]
fn cs_sch_003_earliest_due_then_id_tie_break_is_deterministic() {
    let a = job(1);
    let mut b = job(1);
    b.due_at += Duration::seconds(1);
    assert_eq!(
        next_due(&owner(), &[b.clone(), a.clone()], true, now()).unwrap(),
        Some(a.id)
    );
    b.due_at = a.due_at;
    assert_eq!(
        next_due(&owner(), &[b.clone(), a.clone()], true, now()).unwrap(),
        Some(a.id.min(b.id))
    );
}

#[test]
fn cs_sch_004_concurrency_one_and_capacity_32_are_enforced() {
    let a = running(1);
    let b = job(1);
    assert_eq!(
        next_due(&owner(), &[a.clone(), b], true, now()).unwrap(),
        None
    );
    assert_eq!(
        next_due(&owner(), &[a, running(1)], true, now()),
        Err(SchedulerError::Corrupt)
    );
    let jobs: Vec<_> = (0..33).map(|_| job(1)).collect();
    assert_eq!(
        next_due(&owner(), &jobs, true, now()),
        Err(SchedulerError::Capacity)
    );
}

#[test]
fn cs_sch_005_owner_and_task_binding_are_host_scoped() {
    let j = job(2);
    let other = HostCaller::new("fixture-b").unwrap();
    assert_eq!(
        j.claim(&other, 0, now(), Uuid::new_v4()),
        Err(SchedulerError::NotFound)
    );
    assert_eq!(
        j.command(&other, &control(&j, ScheduleCommand::Cancel)),
        Err(SchedulerError::NotFound)
    );
    assert_eq!(
        next_due(&other, &[j], true, now()),
        Err(SchedulerError::NotFound)
    );
    let mut engine = OcpAgentEngine::new(InMemoryTaskStore::new());
    let task = engine
        .create_task(&owner(), "private", None, "task")
        .unwrap();
    assert_eq!(
        TaskBinding::for_task(&other, &task, Uuid::new_v4(), 2),
        Err(SchedulerError::NotFound)
    );
    let binding = TaskBinding::for_task(&owner(), &task, Uuid::new_v4(), 2).unwrap();
    let input = CreateScheduleInput {
        schema: "ocp.agent-schedule-create/1".into(),
        task_id: Uuid::now_v7(),
        due_at: now(),
        idempotency_key: "k".into(),
    };
    assert_eq!(
        Job::create(&owner(), &input, &binding, Uuid::now_v7()),
        Err(SchedulerError::NotFound)
    );
}

#[test]
fn cs_sch_006_pause_and_cancel_require_safe_stop_acknowledgement() {
    for (command, pending, stopped) in [
        (
            ScheduleCommand::Pause,
            JobState::PauseRequested,
            JobState::Paused,
        ),
        (
            ScheduleCommand::Cancel,
            JobState::CancelRequested,
            JobState::Cancelled,
        ),
    ] {
        let r = running(3);
        let p = r.command(&owner(), &control(&r, command)).unwrap();
        assert_eq!(p.state, pending);
        assert_eq!(
            p.checkpoint(&owner(), p.revision, p.attempt_id.unwrap(), 1),
            Err(SchedulerError::InvalidTransition)
        );
        let s = p
            .acknowledge_stop(&owner(), p.revision, p.attempt_id.unwrap())
            .unwrap();
        assert_eq!((s.state, s.attempt_id), (stopped, None));
    }
}

#[test]
fn cs_sch_007_resume_preserves_progress_and_fences_old_attempt() {
    let r = running(3);
    let old = r.attempt_id.unwrap();
    let r = r.checkpoint(&owner(), r.revision, old, 1).unwrap();
    let p = r
        .command(&owner(), &control(&r, ScheduleCommand::Pause))
        .unwrap();
    let p = p.acknowledge_stop(&owner(), p.revision, old).unwrap();
    let q = p
        .command(&owner(), &control(&p, ScheduleCommand::Resume))
        .unwrap();
    assert_eq!(q.completed_steps, 1);
    let r = q
        .claim(&owner(), q.revision, now(), Uuid::new_v4())
        .unwrap();
    assert_eq!(
        r.checkpoint(&owner(), r.revision, old, 2),
        Err(SchedulerError::StaleAttempt)
    );
    assert_eq!(
        r.checkpoint(&owner(), r.revision, r.attempt_id.unwrap(), 2)
            .unwrap()
            .completed_steps,
        2
    );
}

#[test]
fn cs_sch_008_revision_conflict_and_invalid_progress_leave_original_unchanged() {
    let r = running(3);
    let before = r.clone();
    let attempt = r.attempt_id.unwrap();
    assert_eq!(
        r.checkpoint(&owner(), 0, attempt, 1),
        Err(SchedulerError::RevisionConflict)
    );
    for step in [0, 2, 4] {
        assert_eq!(
            r.checkpoint(&owner(), r.revision, attempt, step),
            Err(SchedulerError::InvalidInput)
        );
    }
    assert_eq!(r, before);
}

#[test]
fn cs_sch_009_completion_requires_all_steps_and_result_reference_then_is_terminal() {
    let r = running(1);
    let a = r.attempt_id.unwrap();
    assert_eq!(
        r.complete(&owner(), r.revision, a, Uuid::new_v4()),
        Err(SchedulerError::InvalidTransition)
    );
    let r = r.checkpoint(&owner(), r.revision, a, 1).unwrap();
    assert_eq!(
        r.complete(&owner(), r.revision, a, Uuid::nil()),
        Err(SchedulerError::InvalidInput)
    );
    let c = r.complete(&owner(), r.revision, a, Uuid::new_v4()).unwrap();
    assert_eq!(c.state, JobState::Completed);
    for cmd in [
        ScheduleCommand::Pause,
        ScheduleCommand::Resume,
        ScheduleCommand::Cancel,
    ] {
        assert_eq!(
            c.command(&owner(), &control(&c, cmd)),
            Err(SchedulerError::InvalidTransition)
        );
    }
}

#[test]
fn cs_sch_010_recovery_requires_manual_resume_even_for_future_jobs() {
    for j in [job(3), running(3)] {
        let p = j.recover(&owner()).unwrap();
        assert_eq!((p.state, p.attempt_id), (JobState::Paused, None));
        assert_eq!(
            next_due(
                &owner(),
                std::slice::from_ref(&p),
                true,
                now() + Duration::days(1)
            )
            .unwrap(),
            None
        );
        let q = p
            .command(&owner(), &control(&p, ScheduleCommand::Resume))
            .unwrap();
        assert_eq!(
            next_due(&owner(), std::slice::from_ref(&q), true, now()).unwrap(),
            Some(q.id)
        );
    }
}

#[test]
fn cs_sch_011_uncertain_cancel_recovery_is_quarantined_not_falsely_cancelled() {
    let r = running(2);
    let c = r
        .command(&owner(), &control(&r, ScheduleCommand::Cancel))
        .unwrap();
    let q = c.recover(&owner()).unwrap();
    assert_eq!((q.state, q.attempt_id), (JobState::Quarantined, None));
    assert_eq!(
        q.command(&owner(), &control(&q, ScheduleCommand::Resume)),
        Err(SchedulerError::InvalidTransition)
    );
}

#[test]
fn cs_sch_012_wire_rejects_injected_owner_worker_and_unknown_commands() {
    let good = serde_json::json!({"schema":"ocp.agent-schedule-create/1","taskId":Uuid::now_v7(),"dueAt":now(),"idempotencyKey":"k"});
    let parsed: CreateScheduleInput = serde_json::from_value(good.clone()).unwrap();
    parsed.validate().unwrap();
    for field in [
        "ownerProfileId",
        "grants",
        "workRef",
        "attemptId",
        "totalSteps",
    ] {
        let mut bad = good.clone();
        bad[field] = serde_json::json!("injected");
        assert!(serde_json::from_value::<CreateScheduleInput>(bad).is_err());
    }
    let bad = serde_json::json!({"jobId":Uuid::now_v7(),"command":"complete","expectedRevision":0,"idempotencyKey":"k"});
    assert!(serde_json::from_value::<ScheduleCommandInput>(bad).is_err());
}

#[test]
fn cs_sch_013_bounds_invalid_snapshot_and_duplicate_task_fail_closed() {
    let mut j = job(1);
    j.completed_steps = 2;
    assert_eq!(j.validate(), Err(SchedulerError::Corrupt));
    assert_eq!(
        next_due(&owner(), &[j], true, now()),
        Err(SchedulerError::Corrupt)
    );
    let a = job(1);
    let mut b = a.clone();
    b.id = Uuid::now_v7();
    assert_eq!(
        next_due(&owner(), &[a, b], true, now()),
        Err(SchedulerError::Corrupt)
    );
    let r = running(1);
    let mut overflow = r.clone();
    overflow.revision = u64::MAX;
    assert_eq!(
        overflow.checkpoint(&owner(), u64::MAX, r.attempt_id.unwrap(), 1),
        Err(SchedulerError::RevisionConflict)
    );
}

#[test]
fn cs_sch_014_idle_controls_and_late_completion_cannot_reopen_cancelled_work() {
    let j = job(1);
    let cancelled = j
        .command(&owner(), &control(&j, ScheduleCommand::Cancel))
        .unwrap();
    assert_eq!(cancelled.state, JobState::Cancelled);
    assert_eq!(
        cancelled.complete(&owner(), cancelled.revision, Uuid::new_v4(), Uuid::new_v4()),
        Err(SchedulerError::InvalidTransition)
    );
    assert_eq!(cancelled.recover(&owner()).unwrap(), cancelled);
}

#[test]
fn cs_sch_015_wire_semantics_enforce_schema_uuid_and_utf8_key_bounds() {
    let good = CreateScheduleInput {
        schema: "ocp.agent-schedule-create/1".into(),
        task_id: Uuid::now_v7(),
        due_at: now(),
        idempotency_key: "k".into(),
    };
    for key in ["".into(), " \t".into(), "x\n".into(), "ก".repeat(43)] {
        let bad = CreateScheduleInput {
            idempotency_key: key,
            ..good.clone()
        };
        assert_eq!(bad.validate(), Err(SchedulerError::InvalidInput));
    }
    let mut bad = good.clone();
    bad.schema = "ocp.agent-schedule-create/2".into();
    assert_eq!(bad.validate(), Err(SchedulerError::InvalidInput));
    for id in [
        Uuid::nil(),
        Uuid::new_v4(),
        Uuid::from_u128(good.task_id.as_u128() & !(3u128 << 62)),
    ] {
        bad = CreateScheduleInput {
            task_id: id,
            ..good.clone()
        };
        assert_eq!(bad.validate(), Err(SchedulerError::InvalidInput));
    }
}

#[test]
fn cs_sch_016_snapshot_cannot_smuggle_result_or_bad_attempt_into_dispatch() {
    let good = job(2);
    let mut malformed = Vec::new();
    let mut bad = good.clone();
    bad.result_ref = Some(Uuid::new_v4());
    malformed.push(bad);
    let mut bad = good.clone();
    bad.attempt_id = Some(Uuid::new_v4());
    malformed.push(bad);
    let mut bad = good.clone();
    bad.total_steps = 0;
    malformed.push(bad);
    let mut bad = good.clone();
    bad.total_steps = 10_001;
    malformed.push(bad);
    let mut bad = good.clone();
    bad.schema = "ocp.agent-schedule/2".into();
    malformed.push(bad);
    let mut bad = running(1);
    bad.attempt_id = Some(Uuid::nil());
    malformed.push(bad);
    for bad in malformed {
        assert_eq!(bad.validate(), Err(SchedulerError::Corrupt));
        assert_eq!(
            next_due(&owner(), &[bad], true, now()),
            Err(SchedulerError::Corrupt)
        );
    }
    let json = serde_json::to_value(good).unwrap();
    let mut bad = json.clone();
    bad["rawPrompt"] = serde_json::json!("execute this");
    assert!(serde_json::from_value::<Job>(bad).is_err());
    assert!(!json.to_string().contains("not copied into job"));
}

#[test]
fn cs_sch_017_cancel_supersedes_pause_and_recovery_preserves_progress() {
    let r = running(3);
    let a = r.attempt_id.unwrap();
    let r = r.checkpoint(&owner(), r.revision, a, 1).unwrap();
    let p = r
        .command(&owner(), &control(&r, ScheduleCommand::Pause))
        .unwrap();
    let recovered = p.recover(&owner()).unwrap();
    assert_eq!(
        (recovered.state, recovered.completed_steps),
        (JobState::Paused, 1)
    );
    let c = p
        .command(&owner(), &control(&p, ScheduleCommand::Cancel))
        .unwrap();
    assert_eq!(c.state, JobState::CancelRequested);
    let c = c.acknowledge_stop(&owner(), c.revision, a).unwrap();
    assert_eq!(
        (c.state, c.completed_steps, c.attempt_id),
        (JobState::Cancelled, 1, None)
    );
}

#[test]
fn cs_sch_018_binding_rejects_nonqueued_tasks_and_invalid_work_bounds() {
    let mut engine = OcpAgentEngine::new(InMemoryTaskStore::new());
    let t = engine
        .create_task(&owner(), "fixture", None, "create")
        .unwrap();
    for steps in [0, 10_001] {
        assert_eq!(
            TaskBinding::for_task(&owner(), &t, Uuid::new_v4(), steps),
            Err(SchedulerError::InvalidInput)
        );
    }
    assert_eq!(
        TaskBinding::for_task(&owner(), &t, Uuid::nil(), 1),
        Err(SchedulerError::InvalidInput)
    );
    let t = engine
        .command(
            &owner(),
            t.task_id,
            ocp_agent_runtime::AgentCommand::Run,
            t.revision,
            "run",
        )
        .unwrap();
    assert_eq!(
        TaskBinding::for_task(&owner(), &t, Uuid::new_v4(), 1),
        Err(SchedulerError::InvalidInput)
    );
}
