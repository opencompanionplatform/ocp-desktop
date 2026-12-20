use super::*;
use crate::agent_task_lease::VerifiedTaskLease;
use chrono::TimeZone;
use ocp_agent_scheduler::ScheduleCommand;
use ocp_agent_task_store::{EncryptedTaskStore, InMemoryTaskKeyStore, TaskKey, TaskKeyStore};
use std::sync::atomic::AtomicI64;

const OWNER: &str = "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10";
const SID: &str = "S-1-5-21-800";
struct FakeClock(AtomicI64);
impl SchedulerClock for FakeClock {
    fn utc_now(&self) -> DateTime<Utc> {
        Utc.timestamp_opt(self.0.load(Ordering::SeqCst), 0).unwrap()
    }
}
struct Fixture {
    dir: tempfile::TempDir,
    keys: InMemoryTaskKeyStore,
}
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut keys = InMemoryTaskKeyStore::new();
        let key = TaskKey::from_hex(&"ab".repeat(32)).unwrap();
        let profile = format!("ocp-cloud-{OWNER}");
        drop(
            EncryptedTaskStore::open_encrypted(&dir.path().join("task.db"), &profile, &key)
                .unwrap(),
        );
        keys.store(&profile, &key).unwrap();
        Self { dir, keys }
    }
    fn raw(&self) -> rusqlite::Connection {
        let c = rusqlite::Connection::open(self.dir.path().join("task.db")).unwrap();
        c.execute_batch(&format!("PRAGMA key=\"x'{}'\";", "ab".repeat(32)))
            .unwrap();
        c
    }
    fn open(&mut self, ttl: Duration) -> (KernelLeasedTaskDispatcher, Arc<VerifiedTaskLease>) {
        let epoch = Uuid::new_v4();
        let lease = VerifiedTaskLease::after_cloud_verification(OWNER, SID, epoch, ttl).unwrap();
        let d = KernelLeasedTaskDispatcher::open_verified(
            Arc::clone(&lease),
            OWNER,
            SID,
            epoch,
            &self.dir.path().join("task.db"),
            &mut self.keys,
        )
        .unwrap();
        (d, lease)
    }
    fn start(
        &mut self,
        steps: u32,
        due_delta: i64,
        interval: Duration,
    ) -> (
        KernelSchedulerHost,
        Arc<VerifiedTaskLease>,
        Arc<FakeClock>,
        Job,
    ) {
        let (mut d, lease) = self.open(Duration::from_secs(15));
        let task = d
            .create("reference fixture", None, &Uuid::new_v4().to_string())
            .unwrap();
        let clock = Arc::new(FakeClock(AtomicI64::new(1_800_000_000)));
        let host = KernelSchedulerHost::activate_with(d, clock.clone(), interval).unwrap();
        let job = host
            .create(
                CreateScheduleInput {
                    schema: "ocp.agent-schedule-create/1".into(),
                    task_id: task.task_id,
                    due_at: clock.utc_now() + chrono::Duration::seconds(due_delta),
                    idempotency_key: "create".into(),
                },
                steps,
            )
            .unwrap();
        (host, lease, clock, job)
    }
}
fn wait(host: &KernelSchedulerHost, id: Uuid, predicate: impl Fn(&Job) -> bool) -> Job {
    let end = Instant::now() + Duration::from_secs(2);
    loop {
        let j = host.state(id).unwrap();
        if predicate(&j) {
            return j;
        }
        assert!(Instant::now() < end, "host state timeout: {:?}", j.state);
        thread::sleep(Duration::from_millis(3));
    }
}
fn control(host: &KernelSchedulerHost, id: Uuid, command: ScheduleCommand, key: &str) -> Job {
    for _ in 0..20 {
        let j = host.state(id).unwrap();
        match host.command(ScheduleCommandInput {
            job_id: id,
            command,
            expected_revision: j.revision,
            idempotency_key: format!("{key}-{}", j.revision),
        }) {
            Ok(j) => return j,
            Err(AgentError::RevisionConflict) => continue,
            Err(e) => panic!("control failed: {e}"),
        }
    }
    panic!("control CAS retry bound");
}

#[test]
fn cs_schh_001_dispatcher_open_is_inert_and_explicit_host_enable_only() {
    let mut f = Fixture::new();
    let (mut d, lease) = f.open(Duration::from_secs(15));
    let t = d.create("ordinary", None, "task").unwrap();
    assert_eq!(d.state(t.task_id).unwrap().revision, 0);
    assert!(!f.dir.path().join("task.db.scheduler.lock").exists());
    assert_eq!(lease.active_count(), 0);
    let mut host = KernelSchedulerHost::activate(d).unwrap();
    assert!(f.dir.path().join("task.db.scheduler.lock").exists());
    host.shutdown().unwrap();
    assert_eq!(
        f.open(Duration::from_secs(15))
            .0
            .state(t.task_id)
            .unwrap()
            .revision,
        0
    );
}

#[test]
fn cs_schh_002_future_due_and_clock_changes_dedupe_complete_once() {
    let mut f = Fixture::new();
    let (mut h, _, clock, j) = f.start(2, 10, Duration::from_millis(15));
    assert_eq!(h.state(j.id).unwrap().state, JobState::Scheduled);
    clock.0.store(1_799_999_990, Ordering::SeqCst);
    h.notify_clock_change();
    assert_eq!(h.state(j.id).unwrap().state, JobState::Scheduled);
    clock.0.store(1_800_000_011, Ordering::SeqCst);
    h.notify_clock_change();
    let done = wait(&h, j.id, |j| j.state == JobState::Completed);
    let duplicate = h
        .create(
            CreateScheduleInput {
                schema: "ocp.agent-schedule-create/1".into(),
                task_id: j.task_id,
                due_at: j.due_at,
                idempotency_key: "create".into(),
            },
            2,
        )
        .unwrap();
    assert_eq!(duplicate.id, j.id);
    assert_eq!(h.state(j.id).unwrap(), done);
    h.shutdown().unwrap();
    assert_eq!(
        f.open(Duration::from_secs(15))
            .0
            .state(j.task_id)
            .unwrap()
            .status,
        ocp_agent_runtime::TaskStatus::Completed
    );
}

#[test]
fn cs_schh_003_background_progress_pause_resume_and_cancel_safe_points() {
    let mut f = Fixture::new();
    let (mut h, _, _, j) = f.start(100, 0, Duration::from_millis(35));
    let running = wait(&h, j.id, |j| j.completed_steps >= 1);
    control(&h, j.id, ScheduleCommand::Pause, "pause");
    let paused = wait(&h, j.id, |j| j.state == JobState::Paused);
    thread::sleep(Duration::from_millis(60));
    assert_eq!(h.state(j.id).unwrap(), paused);
    control(&h, j.id, ScheduleCommand::Resume, "resume");
    let resumed = wait(&h, j.id, |j| j.state == JobState::Running);
    assert_ne!(resumed.attempt_id, running.attempt_id);
    assert!(resumed.completed_steps >= paused.completed_steps);
    control(&h, j.id, ScheduleCommand::Cancel, "cancel");
    wait(&h, j.id, |j| j.state == JobState::Cancelled);
    h.shutdown().unwrap();
    assert_eq!(
        f.open(Duration::from_secs(15))
            .0
            .state(j.task_id)
            .unwrap()
            .status,
        ocp_agent_runtime::TaskStatus::Cancelled
    );
}

#[test]
fn cs_schh_004_duplicate_owner_cannot_recover_live_jobs_and_restart_is_paused() {
    let mut f = Fixture::new();
    let (mut h, _, _, j) = f.start(2, 100, Duration::from_millis(20));
    let before = h.state(j.id).unwrap();
    let (other, _) = f.open(Duration::from_secs(15));
    assert!(KernelSchedulerHost::activate(other).is_err());
    assert_eq!(h.state(j.id).unwrap(), before);
    h.shutdown().unwrap();
    let (d, _) = f.open(Duration::from_secs(15));
    let mut restarted = KernelSchedulerHost::activate(d).unwrap();
    assert_eq!(restarted.state(j.id).unwrap().state, JobState::Paused);
    restarted.shutdown().unwrap();
}

#[test]
fn cs_schh_005_revoke_wakes_sleeping_worker_before_drain_ack_and_fences_old_host() {
    let mut f = Fixture::new();
    let (mut h, lease, _, j) = f.start(2, 0, Duration::from_secs(5));
    wait(&h, j.id, |j| j.state == JobState::Running);
    let idle_deadline = Instant::now() + Duration::from_secs(1);
    while lease.active_count() > 1 && Instant::now() < idle_deadline {
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        lease.active_count(),
        1,
        "one sleeping worker permit, no transient operation permit"
    );
    lease.revoke_and_drain(Duration::from_secs(1)).unwrap();
    assert!(h.state(j.id).is_err());
    h.shutdown().unwrap();
    let (d, _) = f.open(Duration::from_secs(15));
    let mut next = KernelSchedulerHost::activate(d).unwrap();
    let recovered = next.state(j.id).unwrap();
    assert_eq!(
        (recovered.state, recovered.completed_steps),
        (JobState::Paused, 0)
    );
    next.shutdown().unwrap();
}

#[test]
fn cs_schh_006_expiry_ends_thread_without_waiting_for_step_or_new_command() {
    let mut f = Fixture::new();
    let (mut d, lease) = f.open(Duration::from_millis(500));
    let task = d.create("expiry", None, "task").unwrap();
    let mut h =
        KernelSchedulerHost::activate_with(d, Arc::new(SystemClock), Duration::from_secs(5))
            .unwrap();
    let j = h
        .create(
            CreateScheduleInput {
                schema: "ocp.agent-schedule-create/1".into(),
                task_id: task.task_id,
                due_at: Utc::now(),
                idempotency_key: "job".into(),
            },
            2,
        )
        .unwrap();
    wait(&h, j.id, |j| j.state == JobState::Running);
    let end = Instant::now() + Duration::from_secs(2);
    while !h.join.as_ref().unwrap().is_finished() && Instant::now() < end {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(h.join.as_ref().unwrap().is_finished());
    assert_eq!(lease.active_count(), 0);
    h.shutdown().unwrap();
}

#[test]
fn cs_schh_007_exclusive_os_lock_blocks_another_process() {
    if let Some(path) = std::env::var_os("OCP_S4_FIXTURE_LOCK_PATH") {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        assert!(file.try_lock().is_err());
        return;
    }
    let mut f = Fixture::new();
    let (mut h, _, _, _) = f.start(2, 100, Duration::from_millis(20));
    let output=std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact","agent_task_dispatch::scheduler_host::tests::cs_schh_007_exclusive_os_lock_blocks_another_process"])
        .env("OCP_S4_FIXTURE_LOCK_PATH",f.dir.path().join("task.db.scheduler.lock")).output().unwrap();
    assert!(
        output.status.success(),
        "lock child fixture failed: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    h.shutdown().unwrap();
}

#[test]
fn cs_schh_008_checkpoint_failure_latches_dispatch_until_contained_restart() {
    let mut f = Fixture::new();
    let (mut h, lease, _, j) = f.start(2, 0, Duration::from_millis(100));
    wait(&h, j.id, |j| j.state == JobState::Running);
    let raw = f.raw();
    raw.execute_batch("CREATE TRIGGER fixture_fail BEFORE INSERT ON agent_schedule_event WHEN NEW.kind='checkpoint' BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    let failed_deadline = Instant::now() + Duration::from_secs(2);
    while lease.active_count() != 0 && Instant::now() < failed_deadline {
        thread::sleep(Duration::from_millis(3));
    }
    assert_eq!(
        lease.active_count(),
        0,
        "failed step must retire the worker before retry checks"
    );
    let failed_job = h.state(j.id).unwrap();
    assert_eq!(
        (failed_job.state, failed_job.completed_steps),
        (JobState::Running, 0)
    );
    raw.execute_batch("DROP TRIGGER fixture_fail;").unwrap();
    thread::sleep(Duration::from_millis(130));
    assert_eq!(
        h.state(j.id).unwrap(),
        failed_job,
        "no blind retry after transaction failure"
    );
    assert!(h
        .command(ScheduleCommandInput {
            job_id: j.id,
            command: ScheduleCommand::Pause,
            expected_revision: failed_job.revision,
            idempotency_key: "faulted".into()
        })
        .is_err());
    h.shutdown().unwrap();
    let (d, _) = f.open(Duration::from_secs(15));
    let mut next = KernelSchedulerHost::activate(d).unwrap();
    assert_eq!(next.state(j.id).unwrap().state, JobState::Paused);
    next.shutdown().unwrap();
}

struct PanicClock(AtomicBool);
impl SchedulerClock for PanicClock {
    fn utc_now(&self) -> DateTime<Utc> {
        assert!(
            !self.0.load(Ordering::Acquire),
            "synthetic host clock fault"
        );
        Utc::now()
    }
}
#[test]
fn cs_schh_009_thread_panic_never_acknowledges_clean_shutdown_and_releases_owner() {
    let mut f = Fixture::new();
    let (mut d, lease) = f.open(Duration::from_secs(15));
    let task = d.create("panic fixture", None, "task").unwrap();
    let clock = Arc::new(PanicClock(AtomicBool::new(false)));
    let mut h =
        KernelSchedulerHost::activate_with(d, clock.clone(), Duration::from_millis(20)).unwrap();
    let j = h
        .create(
            CreateScheduleInput {
                schema: "ocp.agent-schedule-create/1".into(),
                task_id: task.task_id,
                due_at: Utc::now() + chrono::Duration::hours(1),
                idempotency_key: "future".into(),
            },
            2,
        )
        .unwrap();
    clock.0.store(true, Ordering::Release);
    h.notify_clock_change();
    let end = Instant::now() + Duration::from_secs(2);
    while !h.join.as_ref().unwrap().is_finished() && Instant::now() < end {
        thread::sleep(Duration::from_millis(3));
    }
    assert!(h.join.as_ref().unwrap().is_finished());
    assert!(
        h.observe(j.id).is_err(),
        "panicked actor cannot serve a cached observation"
    );
    assert!(h.shutdown().is_err());
    assert!(
        h.shutdown().is_err(),
        "panic ACK cannot become success on retry"
    );
    assert_eq!(lease.active_count(), 0);
    let (d, _) = f.open(Duration::from_secs(15));
    let mut next = KernelSchedulerHost::activate(d).unwrap();
    assert_eq!(next.state(j.id).unwrap().state, JobState::Paused);
    next.shutdown().unwrap();
}

#[test]
fn cs_schh_010_monitor_reads_cannot_accelerate_worker_step_cadence() {
    let mut f = Fixture::new();
    let interval = Duration::from_millis(200);
    let (mut h, _, _, j) = f.start(100, 0, interval);
    let first = wait(&h, j.id, |j| j.state == JobState::Running);
    let start = Instant::now();
    for _ in 0..40 {
        h.state(j.id).unwrap();
    }
    let after = h.state(j.id).unwrap();
    let max_advance = start.elapsed().as_millis() / interval.as_millis() + 1;
    assert!(
        u128::from(after.completed_steps - first.completed_steps) <= max_advance,
        "reads must not act as timer ticks"
    );
    h.shutdown().unwrap();
}

struct GatedClock {
    blocked: std::sync::Mutex<bool>,
    cv: std::sync::Condvar,
    entered: SyncSender<()>,
}
impl SchedulerClock for GatedClock {
    fn utc_now(&self) -> DateTime<Utc> {
        let mut blocked = self.blocked.lock().unwrap();
        if *blocked {
            let _ = self.entered.try_send(());
        }
        while *blocked {
            blocked = self.cv.wait(blocked).unwrap();
        }
        Utc::now()
    }
}
struct ReleaseGate(Arc<GatedClock>);
impl Drop for ReleaseGate {
    fn drop(&mut self) {
        *self.0.blocked.lock().unwrap() = false;
        self.0.cv.notify_all();
    }
}
#[test]
fn cs_schh_011_mailbox_is_bounded_even_when_host_is_busy() {
    let mut f = Fixture::new();
    let (d, _) = f.open(Duration::from_secs(15));
    let (entered, rx) = mpsc::sync_channel(1);
    let clock = Arc::new(GatedClock {
        blocked: std::sync::Mutex::new(false),
        cv: std::sync::Condvar::new(),
        entered,
    });
    let mut h =
        KernelSchedulerHost::activate_with(d, clock.clone(), Duration::from_millis(20)).unwrap();
    let release = ReleaseGate(clock.clone());
    *clock.blocked.lock().unwrap() = true;
    h.notify_clock_change();
    rx.recv_timeout(Duration::from_secs(1)).unwrap();
    for _ in 0..32 {
        let (reply, _) = mpsc::sync_channel(1);
        h.commands
            .try_send(Request {
                operation: Operation::State(Uuid::nil()),
                reply,
            })
            .unwrap();
    }
    let (reply, _) = mpsc::sync_channel(1);
    assert!(matches!(
        h.commands.try_send(Request {
            operation: Operation::State(Uuid::nil()),
            reply
        }),
        Err(mpsc::TrySendError::Full(_))
    ));
    drop(release);
    h.shutdown().unwrap();
}

#[test]
fn cs_schm_001_fresh_redacted_observation_and_committed_result_only() {
    let mut f = Fixture::new();
    let (mut h, _, clock, j) = f.start(2, 100, Duration::from_millis(15));
    let observed = h.observe(j.id).unwrap();
    assert_eq!(observed.host_health, HostHealth::Ready);
    assert!(!observed.worker_active);
    assert_eq!(observed.observed_at, clock.utc_now());
    assert_eq!(observed.job.job_id, j.id);
    assert_eq!(observed.job.task_id, j.task_id);
    assert_eq!(observed.job.state, JobState::Scheduled);
    assert_eq!(observed.job.completed_steps, 0);
    assert!(!observed.job.result_available);
    let value = serde_json::to_value(&observed).unwrap();
    let keys: Vec<_> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["hostHealth", "job", "observedAt", "workerActive"]);
    let keys: Vec<_> = value["job"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "completedSteps",
            "dueAt",
            "jobId",
            "resultAvailable",
            "revision",
            "state",
            "taskId",
            "totalSteps"
        ]
    );
    let json = serde_json::to_string(&value).unwrap();
    assert!(json.len() < 1024);
    for secret in [
        OWNER,
        SID,
        "reference fixture",
        &j.work_ref.to_string(),
        "ownerProfileId",
        "attemptId",
        "resultRef",
    ] {
        assert!(!json.contains(secret), "leaked internal data");
    }
    clock.0.fetch_add(101, Ordering::SeqCst);
    h.notify_clock_change();
    let complete = wait(&h, j.id, |j| j.state == JobState::Completed);
    let observed = h.observe(j.id).unwrap();
    assert_eq!(observed.job.revision, complete.revision);
    assert_eq!(observed.job.completed_steps, 2);
    assert_eq!(observed.job.state, JobState::Completed);
    assert!(observed.job.result_available);
    assert!(!observed.worker_active);
    assert_eq!(observed.observed_at, clock.utc_now());
    h.shutdown().unwrap();
}

#[test]
fn cs_schm_002_faulted_host_does_not_claim_stored_running_is_executing() {
    let mut f = Fixture::new();
    let (mut h, _, _, j) = f.start(2, 0, Duration::from_millis(200));
    wait(&h, j.id, |j| j.state == JobState::Running);
    let active = h.observe(j.id).unwrap();
    assert_eq!(active.host_health, HostHealth::Ready);
    assert!(active.worker_active);
    let raw = f.raw();
    raw.execute_batch("CREATE TRIGGER fixture_fail BEFORE INSERT ON agent_schedule_event WHEN NEW.kind='checkpoint' BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    let end = Instant::now() + Duration::from_secs(2);
    loop {
        let observed = h.observe(j.id).unwrap();
        if observed.host_health == HostHealth::Faulted {
            assert_eq!(observed.job.state, JobState::Running);
            assert_eq!(observed.job.completed_steps, 0);
            assert!(!observed.worker_active);
            assert!(!observed.job.result_available);
            let page = h.observe_page(None, 32).unwrap();
            assert_eq!(page.host_health, HostHealth::Faulted);
            assert!(page.jobs.iter().all(|entry| !entry.worker_active));
            assert!(h.create_reference(Utc::now(), "faulted-create").is_err());
            break;
        }
        assert!(Instant::now() < end, "fault observation timeout");
        thread::sleep(Duration::from_millis(5));
    }
    raw.execute_batch("DROP TRIGGER fixture_fail;").unwrap();
    h.shutdown().unwrap();
}

#[test]
fn cs_schm_003_missing_foreign_and_stopped_host_never_return_cached_observation() {
    let mut f = Fixture::new();
    let mut other = Fixture::new();
    let (mut h, _, _, j) = f.start(2, 100, Duration::from_millis(20));
    let (mut foreign, _, _, foreign_job) = other.start(2, 100, Duration::from_millis(20));
    h.observe(j.id).unwrap();
    assert!(h.observe(foreign_job.id).is_err());
    assert!(h.observe(Uuid::nil()).is_err());
    h.shutdown().unwrap();
    assert!(h.observe(j.id).is_err());
    foreign.shutdown().unwrap();
}

#[test]
fn cs_schm_004_revoked_buffered_reply_is_not_delivered() {
    let mut f = Fixture::new();
    let (mut h, lease, _, j) = f.start(2, 100, Duration::from_millis(20));
    let observed = h.observe(j.id).unwrap();
    let permit = lease.fixture_enter().unwrap();
    let (tx, rx) = mpsc::sync_channel(1);
    tx.send(Ok(Response::Observation(observed))).unwrap();
    lease.revoke_now();
    assert!(receive_reply(rx, permit).is_err());
    assert!(h.observe(j.id).is_err());
    h.shutdown().unwrap();
    assert_eq!(lease.active_count(), 0);
}

#[test]
fn cs_schm_005_observations_cannot_accelerate_reference_steps() {
    let mut f = Fixture::new();
    let interval = Duration::from_millis(200);
    let (mut h, _, _, j) = f.start(100, 0, interval);
    let first = wait(&h, j.id, |j| j.state == JobState::Running);
    let start = Instant::now();
    for _ in 0..40 {
        h.observe(j.id).unwrap();
        h.observe_page(None, 32).unwrap();
    }
    let after = h.observe(j.id).unwrap();
    let max_advance = start.elapsed().as_millis() / interval.as_millis() + 1;
    assert!(u128::from(after.job.completed_steps - first.completed_steps) <= max_advance);
    h.shutdown().unwrap();
}

#[test]
fn cs_schm_006_wrong_owner_sid_or_epoch_handle_cannot_observe() {
    let mut f = Fixture::new();
    let (mut h, _, _, j) = f.start(2, 100, Duration::from_millis(20));
    let owner = h.cloud_user.clone();
    h.cloud_user = Uuid::new_v4().to_string();
    assert!(matches!(h.observe(j.id), Err(AgentError::NotFound)));
    assert!(matches!(
        h.observe_page(None, 32),
        Err(AgentError::NotFound)
    ));
    h.cloud_user = owner;
    let sid = h.sid.clone();
    h.sid = "S-1-5-21-801".into();
    assert!(matches!(h.observe(j.id), Err(AgentError::NotFound)));
    assert!(matches!(
        h.observe_page(None, 32),
        Err(AgentError::NotFound)
    ));
    h.sid = sid;
    let epoch = h.epoch;
    h.epoch = Uuid::new_v4();
    assert!(matches!(h.observe(j.id), Err(AgentError::NotFound)));
    assert!(matches!(
        h.observe_page(None, 32),
        Err(AgentError::NotFound)
    ));
    h.epoch = epoch;
    assert!(h.observe(j.id).is_ok());
    h.shutdown().unwrap();
}

#[test]
fn cs_schm_007_expired_actor_never_serves_a_previous_observation() {
    let mut f = Fixture::new();
    let (mut d, _) = f.open(Duration::from_millis(500));
    let task = d.create("expiry", None, "task").unwrap();
    let mut h = KernelSchedulerHost::activate(d).unwrap();
    let j = h
        .create(
            CreateScheduleInput {
                schema: "ocp.agent-schedule-create/1".into(),
                task_id: task.task_id,
                due_at: Utc::now() + chrono::Duration::hours(1),
                idempotency_key: "future".into(),
            },
            2,
        )
        .unwrap();
    h.observe(j.id).unwrap();
    let end = Instant::now() + Duration::from_secs(2);
    while !h.join.as_ref().unwrap().is_finished() && Instant::now() < end {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(h.join.as_ref().unwrap().is_finished());
    assert!(h.observe(j.id).is_err());
    assert!(h.observe_page(None, 32).is_err());
    h.shutdown().unwrap();
}

#[test]
fn cs_schm_008_corrupt_job_and_result_never_project_cached_success() {
    let mut f = Fixture::new();
    let (mut h, _, _, j) = f.start(1, 0, Duration::from_millis(15));
    wait(&h, j.id, |j| j.state == JobState::Completed);
    assert!(h.observe(j.id).unwrap().job.result_available);
    let raw = f.raw();
    raw.execute(
        "UPDATE agent_schedule_result SET payload_json='{}' WHERE job_id=?1",
        [j.id.to_string()],
    )
    .unwrap();
    assert!(h.observe(j.id).is_err());
    raw.execute(
        "UPDATE agent_schedule SET snapshot_json='{}' WHERE job_id=?1",
        [j.id.to_string()],
    )
    .unwrap();
    assert!(h.observe(j.id).is_err());
    h.shutdown().unwrap();
}

#[test]
fn cs_schm_009_foreign_stored_owner_is_denied_before_projection() {
    let mut f = Fixture::new();
    let (mut h, _, _, j) = f.start(2, 100, Duration::from_millis(20));
    h.observe(j.id).unwrap();
    let raw = f.raw();
    raw.execute(
        "UPDATE agent_schedule SET owner_profile_id='foreign-fixture' WHERE job_id=?1",
        [j.id.to_string()],
    )
    .unwrap();
    assert!(matches!(h.observe(j.id), Err(AgentError::NotFound)));
    raw.execute(
        "UPDATE agent_schedule SET owner_profile_id=?1 WHERE job_id=?2",
        [&format!("ocp-cloud-{OWNER}"), &j.id.to_string()],
    )
    .unwrap();
    assert!(h.observe(j.id).is_ok());
    h.shutdown().unwrap();
}

#[test]
fn cs_schm_010_host_fixed_create_pages_redact_and_replay_is_not_live_state() {
    let mut f = Fixture::new();
    let (mut h, _, clock, ordinary) = f.start(2, 100, Duration::from_millis(20));
    let j = h
        .create_reference(clock.utc_now() + chrono::Duration::seconds(200), "fixed")
        .unwrap();
    assert_eq!(j.total_steps, 120);
    control(&h, j.id, ScheduleCommand::Pause, "pause-fixed");
    assert_eq!(h.create_reference(j.due_at, "fixed").unwrap(), j);
    let page = h.observe_page(None, 32).unwrap();
    assert_eq!(page.host_health, HostHealth::Ready);
    assert_eq!(page.observed_at, clock.utc_now());
    assert_eq!(page.jobs.len(), 2);
    assert!(page.next_cursor.is_none());
    assert!(page.jobs.iter().any(|entry| entry.job.job_id == j.id
        && entry.job.state == JobState::Paused
        && !entry.worker_active));
    assert!(page
        .jobs
        .iter()
        .any(|entry| entry.job.job_id == ordinary.id));
    let value = serde_json::to_value(&page).unwrap();
    let keys: Vec<_> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["hostHealth", "jobs", "nextCursor", "observedAt"]);
    let keys: Vec<_> = value["jobs"][0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["job", "workerActive"]);
    let json = serde_json::to_string(&page).unwrap();
    for secret in [
        OWNER,
        SID,
        "ownerProfileId",
        "attemptId",
        "workRef",
        "resultRef",
        "deterministic reference validation",
    ] {
        assert!(!json.contains(secret));
    }
    let first = h.observe_page(None, 1).unwrap();
    assert_eq!(first.jobs.len(), 1);
    assert_eq!(first.next_cursor, Some(first.jobs[0].job.job_id));
    let tail = h.observe_page(first.next_cursor, 1).unwrap();
    assert_eq!(tail.jobs.len(), 1);
    assert_ne!(tail.jobs[0].job.job_id, first.jobs[0].job.job_id);
    assert!(tail.next_cursor.is_none());
    h.shutdown().unwrap();
    assert!(h.observe_page(None, 32).is_err());
}

#[test]
fn cs_schm_011_page_and_fixed_create_bounds_do_not_mutate_queue() {
    let mut f = Fixture::new();
    let (mut h, lease, clock, j) = f.start(2, 100, Duration::from_millis(20));
    for limit in [0, 33, u32::MAX] {
        assert!(h.observe_page(None, limit).is_err());
    }
    assert!(h.observe_page(Some(Uuid::new_v4()), 1).is_err());
    for key in ["", "a\n", &"x".repeat(129)] {
        assert!(h.create_reference(clock.utc_now(), key).is_err());
    }
    let before = h.observe_page(None, 32).unwrap();
    assert_eq!(before.jobs.len(), 1);
    assert_eq!(before.jobs[0].job.revision, 0);
    let raw = f.raw();
    raw.execute(
        "UPDATE agent_schedule_checkpoint SET payload_json='{}' WHERE job_id=?1",
        [j.id.to_string()],
    )
    .unwrap();
    assert!(h.observe_page(None, 32).is_err());
    lease.revoke_now();
    assert!(h.observe_page(None, 32).is_err());
    assert!(h.create_reference(clock.utc_now(), "revoked").is_err());
    h.shutdown().unwrap();
}

#[test]
fn cs_schm_012_fixed_120_step_job_really_completes_on_existing_host_worker() {
    let mut f = Fixture::new();
    let (mut h, _, clock, future) = f.start(2, 100, Duration::from_millis(1));
    let reference = h
        .create_reference(clock.utc_now(), "actual-reference")
        .unwrap();
    let complete = wait(&h, reference.id, |j| j.state == JobState::Completed);
    assert_eq!((complete.completed_steps, complete.total_steps), (120, 120));
    let page = h.observe_page(None, 32).unwrap();
    let entry = page
        .jobs
        .iter()
        .find(|entry| entry.job.job_id == reference.id)
        .unwrap();
    assert!(entry.job.result_available);
    assert!(!entry.worker_active);
    assert_eq!(entry.job.state, JobState::Completed);
    assert_eq!(h.state(future.id).unwrap().state, JobState::Scheduled);
    h.shutdown().unwrap();
    assert_eq!(
        f.open(Duration::from_secs(15))
            .0
            .state(reference.task_id)
            .unwrap()
            .status,
        ocp_agent_runtime::TaskStatus::Completed
    );
}
