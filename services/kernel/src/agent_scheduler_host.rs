//! ADR-0067 explicit-activation background host; no startup or IPC route.
#![forbid(unsafe_code)]

use super::KernelLeasedTaskDispatcher;
use crate::agent_scheduler_worker::{ReferenceWorker, WorkerBoundary};
use crate::agent_task_lease::{TaskLeasePermit, VerifiedTaskLease};
use chrono::{DateTime, Utc};
use ocp_agent_runtime::AgentError;
use ocp_agent_scheduler::{CreateScheduleInput, Job, JobState, ScheduleCommandInput};
use std::{
    fs::{File, OpenOptions},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use uuid::Uuid;

#[path = "agent_scheduler_monitor.rs"]
pub(crate) mod monitor;
#[cfg(test)]
use monitor::HostHealth;
use monitor::{SchedulerObservation, SchedulerPageObservation};

trait SchedulerClock: Send + Sync {
    fn utc_now(&self) -> DateTime<Utc>;
}
struct SystemClock;
impl SchedulerClock for SystemClock {
    fn utc_now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}
enum Operation {
    Create(CreateScheduleInput, u32),
    Command(ScheduleCommandInput),
    State(Uuid),
    Observe(Uuid),
    ReferenceCreate(DateTime<Utc>, String),
    List(Option<Uuid>, u32),
}
#[derive(Debug)]
enum Response {
    Job(Job),
    Observation(SchedulerObservation),
    Page(SchedulerPageObservation),
}
struct Request {
    operation: Operation,
    reply: SyncSender<Result<Response, AgentError>>,
}
fn unavailable() -> AgentError {
    AgentError::NotFound
}
fn failed() -> AgentError {
    AgentError::Backend("Scheduler host unavailable or outcome unresolved".into())
}

fn receive_reply(
    rx: Receiver<Result<Response, AgentError>>,
    permit: TaskLeasePermit,
) -> Result<Response, AgentError> {
    let result = rx
        .recv_timeout(Duration::from_secs(4))
        .map_err(|_| failed())?;
    // A buffered success cannot outlive current authenticated authority.
    if !permit.is_active() {
        return Err(unavailable());
    }
    result
}

/// Kernel-local handle only. No startup or wire invokes activate in this slice.
pub(crate) struct KernelSchedulerHost {
    lease: Arc<VerifiedTaskLease>,
    cloud_user: String,
    sid: String,
    epoch: Uuid,
    commands: SyncSender<Request>,
    wake: SyncSender<()>,
    stop: Arc<AtomicBool>,
    done: Receiver<Result<(), AgentError>>,
    join: Option<JoinHandle<()>>,
    finished: Option<Result<(), AgentError>>,
}
impl KernelSchedulerHost {
    pub(crate) fn activate(dispatcher: KernelLeasedTaskDispatcher) -> Result<Self, AgentError> {
        Self::activate_with(
            dispatcher,
            Arc::new(SystemClock),
            Duration::from_millis(250),
        )
    }
    fn activate_with(
        mut d: KernelLeasedTaskDispatcher,
        clock: Arc<dyn SchedulerClock>,
        interval: Duration,
    ) -> Result<Self, AgentError> {
        if interval.is_zero() || interval > Duration::from_secs(60) {
            return Err(AgentError::InvalidInput(
                "invalid Scheduler interval".into(),
            ));
        }
        let guard = d.permit()?;
        let mut path = d.db_path.clone().into_os_string();
        path.push(".scheduler.lock");
        let mut options = OpenOptions::new();
        options.create(true).truncate(false).read(true).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(0x1 | 0x2);
        } // Share read/write, NOT delete/rename while owned.
        let ownership = options.open(path).map_err(|_| failed())?;
        ownership.try_lock().map_err(|_| unavailable())?;
        // Exclusive cooperating-host ownership is proved BEFORE recovery.
        let (wake, wakes) = mpsc::sync_channel(1);
        d.lease
            .observe_scheduler(wake.clone())
            .map_err(|_| unavailable())?;
        if !guard.is_active() {
            return Err(unavailable());
        }
        d.store.enable_scheduler(&d.caller)?;
        if !guard.is_active() {
            return Err(unavailable());
        }
        d.store.recover_schedules(&d.caller)?;
        if !guard.is_active() {
            return Err(unavailable());
        }
        let (commands, requests) = mpsc::sync_channel(32);
        let (done_tx, done) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let runner_stop = Arc::clone(&stop);
        let lease = Arc::clone(&d.lease);
        let cloud_user = d.cloud_user.clone();
        let sid = d.sid.clone();
        let epoch = d.epoch;
        let runner = Runner {
            d,
            _ownership: ownership,
            worker: None,
            next_step: Instant::now(),
            interval,
            clock,
            faulted: false,
        };
        let join = thread::Builder::new()
            .name("ocp-agent-scheduler".into())
            .spawn(move || {
                let result = runner.run(requests, wakes, runner_stop);
                let _ = done_tx.send(result); // Runner/ownership already dropped.
            })
            .map_err(|_| failed())?;
        drop(guard);
        Ok(Self {
            lease,
            cloud_user,
            sid,
            epoch,
            commands,
            wake,
            stop,
            done,
            join: Some(join),
            finished: None,
        })
    }
    fn call(&self, operation: Operation) -> Result<Response, AgentError> {
        if self.stop.load(Ordering::Acquire) {
            return Err(unavailable());
        }
        let permit = self
            .lease
            .enter(&self.cloud_user, &self.sid, self.epoch)
            .map_err(|_| unavailable())?;
        let (reply, rx) = mpsc::sync_channel(1);
        self.commands
            .try_send(Request { operation, reply })
            .map_err(|_| failed())?;
        let _ = self.wake.try_send(());
        receive_reply(rx, permit)
    }
    fn job_call(&self, operation: Operation) -> Result<Job, AgentError> {
        match self.call(operation)? {
            Response::Job(job) => Ok(job),
            _ => Err(failed()),
        }
    }
    pub(crate) fn create(&self, input: CreateScheduleInput, steps: u32) -> Result<Job, AgentError> {
        input
            .validate()
            .map_err(|_| AgentError::InvalidInput("invalid schedule input".into()))?;
        if !(1..=ocp_agent_scheduler::MAX_STEPS).contains(&steps) {
            return Err(AgentError::InvalidInput("invalid host step bound".into()));
        }
        self.job_call(Operation::Create(input, steps))
    }
    pub(crate) fn command(&self, input: ScheduleCommandInput) -> Result<Job, AgentError> {
        input
            .validate()
            .map_err(|_| AgentError::InvalidInput("invalid schedule control".into()))?;
        self.job_call(Operation::Command(input))
    }
    pub(crate) fn state(&self, id: Uuid) -> Result<Job, AgentError> {
        self.job_call(Operation::State(id))
    }
    pub(crate) fn observe(&self, id: Uuid) -> Result<SchedulerObservation, AgentError> {
        match self.call(Operation::Observe(id))? {
            Response::Observation(observation) => Ok(observation),
            _ => Err(failed()),
        }
    }
    pub(crate) fn create_reference(
        &self,
        due_at: DateTime<Utc>,
        key: &str,
    ) -> Result<Job, AgentError> {
        if key.trim().is_empty() || key.len() > 128 || key.chars().any(char::is_control) {
            return Err(AgentError::InvalidInput("invalid reference key".into()));
        }
        self.job_call(Operation::ReferenceCreate(due_at, key.into()))
    }
    pub(crate) fn observe_page(
        &self,
        after: Option<Uuid>,
        limit: u32,
    ) -> Result<SchedulerPageObservation, AgentError> {
        if !(1..=32).contains(&limit)
            || after.is_some_and(|id| {
                id.is_nil()
                    || id.get_version_num() != 7
                    || id.get_variant() != uuid::Variant::RFC4122
            })
        {
            return Err(AgentError::InvalidInput("invalid Scheduler page".into()));
        }
        match self.call(Operation::List(after, limit))? {
            Response::Page(page) => Ok(page),
            _ => Err(failed()),
        }
    }
    pub(crate) fn notify_clock_change(&self) {
        let _ = self.wake.try_send(());
    }
    pub(crate) fn shutdown(&mut self) -> Result<(), AgentError> {
        if let Some(result) = &self.finished {
            return result.clone();
        }
        self.stop.store(true, Ordering::Release);
        let _ = self.wake.try_send(());
        let result = match self.done.recv_timeout(Duration::from_secs(4)) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(failed()),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(failed()),
        };
        let result = if self.join.take().is_some_and(|join| join.join().is_err()) {
            Err(failed())
        } else {
            result
        };
        self.finished = Some(result.clone());
        result
    }
}
impl Drop for KernelSchedulerHost {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.wake.try_send(());
    }
}

struct Runner {
    worker: Option<(Uuid, ReferenceWorker)>,
    d: KernelLeasedTaskDispatcher,
    next_step: Instant,
    interval: Duration,
    clock: Arc<dyn SchedulerClock>,
    faulted: bool,
    _ownership: File, // Drop last, including panic unwind: worker/DB retire first.
}
impl Runner {
    fn request(&mut self, request: Request) {
        let result = (|| {
            let guard = self.d.permit()?;
            let result = match request.operation {
                Operation::State(id) => self
                    .d
                    .store
                    .get_schedule(&self.d.caller, id)
                    .map(Response::Job),
                Operation::Observe(id) => {
                    let job = self.d.store.get_schedule(&self.d.caller, id)?;
                    Ok(Response::Observation(SchedulerObservation::from_validated(
                        &job,
                        self.clock.utc_now(),
                        self.faulted,
                        self.worker
                            .as_ref()
                            .is_some_and(|(worker_id, _)| *worker_id == id),
                    )))
                }
                Operation::List(after, limit) => {
                    let page = self.d.store.list_schedules(&self.d.caller, after, limit)?;
                    Ok(Response::Page(SchedulerPageObservation::from_validated(
                        &page,
                        self.clock.utc_now(),
                        self.faulted,
                        self.worker.as_ref().map(|(id, _)| *id),
                    )))
                }
                _ if self.faulted => Err(AgentError::InvalidTransition),
                Operation::ReferenceCreate(due_at, key) => self
                    .d
                    .store
                    .create_reference_schedule(&self.d.caller, due_at, &key)
                    .map(Response::Job),
                Operation::Create(input, steps) => self
                    .d
                    .store
                    .create_schedule(&self.d.caller, &input, steps)
                    .map(Response::Job),
                Operation::Command(input) => self
                    .d
                    .store
                    .schedule_command(&self.d.caller, &input)
                    .map(Response::Job),
            };
            if !guard.is_active() {
                return Err(unavailable());
            }
            result
        })();
        let _ = request.reply.send(result);
    }
    fn tick(&mut self) -> Result<(), AgentError> {
        let guard = self.d.permit()?;
        if let Some((id, mut worker)) = self.worker.take() {
            let current = self.d.store.get_schedule(&self.d.caller, id)?;
            let stopping = matches!(
                current.state,
                JobState::PauseRequested | JobState::CancelRequested
            );
            if !stopping && Instant::now() < self.next_step {
                self.worker = Some((id, worker));
                return Ok(());
            }
            let boundary = worker.advance(&current, |commit| {
                self.d.store.commit_schedule_worker(&self.d.caller, commit)
            })?;
            match boundary {
                WorkerBoundary::Checkpoint(_) => {
                    self.worker = Some((id, worker));
                    self.next_step = Instant::now() + self.interval;
                }
                WorkerBoundary::SafeStop(_) => {}
                WorkerBoundary::ReadyForCompletion(current) => {
                    worker.finish(&current, |commit| {
                        self.d.store.commit_schedule_worker(&self.d.caller, commit)
                    })?;
                }
            }
        } else if let Some(claim) = self.d.store.claim_schedule_due(
            &self.d.caller,
            true,
            self.clock.utc_now(),
            Uuid::new_v4(),
        )? {
            let worker = ReferenceWorker::from_committed_claim(
                Arc::clone(&self.d.lease),
                &self.d.cloud_user,
                &self.d.sid,
                self.d.epoch,
                &claim,
            )?;
            self.worker = Some((claim.id, worker));
            self.next_step = Instant::now() + self.interval;
        }
        if !guard.is_active() {
            return Err(unavailable());
        }
        Ok(())
    }
    fn delay(&mut self) -> Result<Duration, AgentError> {
        let remaining = self
            .d
            .lease
            .scheduler_deadline()
            .saturating_duration_since(Instant::now());
        if self.faulted {
            return Ok(remaining);
        }
        if self.worker.is_some() {
            return Ok(remaining.min(self.next_step.saturating_duration_since(Instant::now())));
        }
        let guard = self.d.permit()?;
        let due = self.d.store.next_schedule_wake(&self.d.caller)?;
        if !guard.is_active() {
            return Err(unavailable());
        }
        Ok(due
            .map(|due| {
                remaining.min(
                    (due - self.clock.utc_now())
                        .to_std()
                        .unwrap_or(Duration::ZERO),
                )
            })
            .unwrap_or(remaining))
    }
    fn run(
        mut self,
        requests: Receiver<Request>,
        wakes: Receiver<()>,
        stop: Arc<AtomicBool>,
    ) -> Result<(), AgentError> {
        while !stop.load(Ordering::Acquire) {
            if self.d.permit().is_err() {
                break;
            }
            for _ in 0..32 {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                match requests.try_recv() {
                    Ok(request) => self.request(request),
                    Err(_) => break,
                }
            }
            if stop.load(Ordering::Acquire) {
                break;
            }
            if !self.faulted && self.tick().is_err() {
                self.worker.take();
                self.faulted = true;
            }
            let delay = match self.delay() {
                Ok(delay) => delay,
                Err(_) => {
                    self.worker.take();
                    self.faulted = true;
                    Duration::ZERO
                }
            };
            let _ = wakes.recv_timeout(delay);
        }
        self.worker.take(); // Contained no-effect worker; no detached work.
        if let Ok(guard) = self.d.permit() {
            let result = self.d.store.recover_schedules(&self.d.caller);
            if !guard.is_active() {
                return Err(unavailable());
            }
            result?;
        }
        Ok(()) // Lost authority: contained, NOT a persisted Task-state receipt.
    }
}

#[cfg(test)]
#[path = "agent_scheduler_host_tests.rs"]
mod tests;
