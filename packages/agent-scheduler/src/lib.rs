//! ADR-0067 pure scheduler state; no threads, I/O, providers or effects.
//! HostCaller/TaskBinding are trusted host inputs, NOT authentication.
//! Kernel must verify its live lease; storage must atomically enforce CAS,
//! dedupe, queue/claim concurrency and persist before dispatch or UI success.
#![forbid(unsafe_code)]

use chrono::{DateTime, Utc};
use ocp_agent_runtime::{AgentTask, HostCaller, TaskStatus, TASK_SCHEMA};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fmt};
use uuid::Uuid;

pub const JOB_SCHEMA: &str = "ocp.agent-schedule/1";
pub const MAX_JOBS: usize = 32;
pub const MAX_STEPS: u32 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulerError {
    InvalidInput,
    NotFound,
    RevisionConflict,
    InvalidTransition,
    StaleAttempt,
    Capacity,
    Corrupt,
}
impl fmt::Display for SchedulerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "scheduler rejected operation: {self:?}")
    }
}
impl std::error::Error for SchedulerError {}
type Result<T> = std::result::Result<T, SchedulerError>;

fn key_valid(key: &str) -> bool {
    !key.trim().is_empty() && key.len() <= 128 && !key.chars().any(char::is_control)
}
fn task_id_valid(id: Uuid) -> bool {
    !id.is_nil() && id.get_version_num() == 7 && id.get_variant() == uuid::Variant::RFC4122
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateScheduleInput {
    pub schema: String,
    pub task_id: Uuid,
    pub due_at: DateTime<Utc>,
    pub idempotency_key: String,
}
impl CreateScheduleInput {
    pub fn validate(&self) -> Result<()> {
        if self.schema != "ocp.agent-schedule-create/1"
            || !task_id_valid(self.task_id)
            || !key_valid(&self.idempotency_key)
        {
            return Err(SchedulerError::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScheduleCommand {
    Pause,
    Resume,
    Cancel,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScheduleCommandInput {
    pub job_id: Uuid,
    pub command: ScheduleCommand,
    pub expected_revision: u64,
    pub idempotency_key: String,
}
impl ScheduleCommandInput {
    pub fn validate(&self) -> Result<()> {
        if !task_id_valid(self.job_id) || !key_valid(&self.idempotency_key) {
            return Err(SchedulerError::InvalidInput);
        }
        Ok(())
    }
}

/// Not serializable: host must first read an authorized queued Task and
/// register the execution spec/input reference. No capabilities are granted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskBinding {
    profile: String,
    task_id: Uuid,
    task_revision: u64,
    work_ref: Uuid,
    total_steps: u32,
}
impl TaskBinding {
    pub fn for_task(
        caller: &HostCaller,
        task: &AgentTask,
        work_ref: Uuid,
        total_steps: u32,
    ) -> Result<Self> {
        if task.owner_profile_id != caller.profile_id() {
            return Err(SchedulerError::NotFound);
        }
        if task.schema != TASK_SCHEMA
            || !task_id_valid(task.task_id)
            || task.status != TaskStatus::Queued
            || work_ref.is_nil()
            || !(1..=MAX_STEPS).contains(&total_steps)
        {
            return Err(SchedulerError::InvalidInput);
        }
        Ok(Self {
            profile: caller.profile_id().into(),
            task_id: task.task_id,
            task_revision: task.revision,
            work_ref,
            total_steps,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum JobState {
    Scheduled,
    Running,
    PauseRequested,
    CancelRequested,
    Paused,
    Completed,
    Cancelled,
    Quarantined,
}
impl JobState {
    pub fn active(self) -> bool {
        matches!(
            self,
            Self::Running | Self::PauseRequested | Self::CancelRequested
        )
    }
    pub fn terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled)
    }
}

/// Persistence snapshot, not an untrusted command or permission token.
/// Deserializers must call validate; every transition/selector also validates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Job {
    pub schema: String,
    pub id: Uuid,
    pub task_id: Uuid,
    pub task_revision: u64,
    pub owner_profile_id: String,
    pub work_ref: Uuid,
    pub due_at: DateTime<Utc>,
    pub state: JobState,
    pub revision: u64,
    pub completed_steps: u32,
    pub total_steps: u32,
    pub attempt_id: Option<Uuid>,
    pub result_ref: Option<Uuid>,
}
impl Job {
    pub fn create(
        caller: &HostCaller,
        input: &CreateScheduleInput,
        binding: &TaskBinding,
        id: Uuid,
    ) -> Result<Self> {
        input.validate()?;
        if binding.profile != caller.profile_id() || binding.task_id != input.task_id {
            return Err(SchedulerError::NotFound);
        }
        if !task_id_valid(id) {
            return Err(SchedulerError::InvalidInput);
        }
        Ok(Self {
            schema: JOB_SCHEMA.into(),
            id,
            task_id: input.task_id,
            task_revision: binding.task_revision,
            owner_profile_id: caller.profile_id().into(),
            work_ref: binding.work_ref,
            due_at: input.due_at,
            state: JobState::Scheduled,
            revision: 0,
            completed_steps: 0,
            total_steps: binding.total_steps,
            attempt_id: None,
            result_ref: None,
        })
    }
    pub fn validate(&self) -> Result<()> {
        if self.schema != JOB_SCHEMA
            || !task_id_valid(self.id)
            || !task_id_valid(self.task_id)
            || self.owner_profile_id.len() > 160
            || !key_valid_owner(&self.owner_profile_id)
            || self.work_ref.is_nil()
            || !(1..=MAX_STEPS).contains(&self.total_steps)
            || self.completed_steps > self.total_steps
            || self.state.active() != self.attempt_id.is_some()
            || self.attempt_id.is_some_and(|id| id.is_nil())
            || (self.state == JobState::Completed) != self.result_ref.is_some()
            || self.result_ref.is_some_and(|id| id.is_nil())
            || (self.state == JobState::Completed && self.completed_steps != self.total_steps)
        {
            return Err(SchedulerError::Corrupt);
        }
        Ok(())
    }
    fn authorize(&self, caller: &HostCaller, revision: u64) -> Result<()> {
        if self.owner_profile_id != caller.profile_id() {
            return Err(SchedulerError::NotFound);
        }
        self.validate()?;
        if self.revision != revision {
            return Err(SchedulerError::RevisionConflict);
        }
        Ok(())
    }
    fn changed(&self, state: JobState) -> Result<Self> {
        let mut next = self.clone();
        next.revision = self
            .revision
            .checked_add(1)
            .ok_or(SchedulerError::RevisionConflict)?;
        next.state = state;
        if !state.active() {
            next.attempt_id = None;
        }
        Ok(next)
    }
    fn fence(&self, attempt: Uuid) -> Result<()> {
        if self.attempt_id != Some(attempt) || attempt.is_nil() {
            return Err(SchedulerError::StaleAttempt);
        }
        Ok(())
    }
    pub fn command(&self, caller: &HostCaller, input: &ScheduleCommandInput) -> Result<Self> {
        self.authorize(caller, input.expected_revision)?;
        input.validate()?;
        if input.job_id != self.id {
            return Err(SchedulerError::NotFound);
        }
        use JobState::*;
        let state = match (self.state, input.command) {
            (Scheduled, ScheduleCommand::Pause) => Paused,
            (Running, ScheduleCommand::Pause) => PauseRequested,
            (Scheduled | Paused, ScheduleCommand::Cancel) => Cancelled,
            (Running | PauseRequested, ScheduleCommand::Cancel) => CancelRequested,
            (Paused, ScheduleCommand::Resume) => Scheduled,
            _ => return Err(SchedulerError::InvalidTransition),
        };
        self.changed(state)
    }
    pub fn claim(
        &self,
        caller: &HostCaller,
        revision: u64,
        now: DateTime<Utc>,
        attempt: Uuid,
    ) -> Result<Self> {
        self.authorize(caller, revision)?;
        if self.state != JobState::Scheduled || now < self.due_at {
            return Err(SchedulerError::InvalidTransition);
        }
        if attempt.is_nil() {
            return Err(SchedulerError::InvalidInput);
        }
        let mut next = self.changed(JobState::Running)?;
        next.attempt_id = Some(attempt);
        Ok(next)
    }
    pub fn checkpoint(
        &self,
        caller: &HostCaller,
        revision: u64,
        attempt: Uuid,
        steps: u32,
    ) -> Result<Self> {
        self.authorize(caller, revision)?;
        if self.state != JobState::Running {
            return Err(SchedulerError::InvalidTransition);
        }
        self.fence(attempt)?;
        if steps != self.completed_steps + 1 || steps > self.total_steps {
            return Err(SchedulerError::InvalidInput);
        }
        let mut next = self.changed(self.state)?;
        next.completed_steps = steps;
        Ok(next)
    }
    pub fn acknowledge_stop(
        &self,
        caller: &HostCaller,
        revision: u64,
        attempt: Uuid,
    ) -> Result<Self> {
        self.authorize(caller, revision)?;
        let state = match self.state {
            JobState::PauseRequested => JobState::Paused,
            JobState::CancelRequested => JobState::Cancelled,
            _ => return Err(SchedulerError::InvalidTransition),
        };
        self.fence(attempt)?;
        self.changed(state)
    }
    /// Host-only: resultRef must refer to a validated trusted worker result
    /// persisted in the same transaction. An arbitrary UUID is NOT a receipt.
    pub fn complete(
        &self,
        caller: &HostCaller,
        revision: u64,
        attempt: Uuid,
        result_ref: Uuid,
    ) -> Result<Self> {
        self.authorize(caller, revision)?;
        if self.state != JobState::Running || self.completed_steps != self.total_steps {
            return Err(SchedulerError::InvalidTransition);
        }
        self.fence(attempt)?;
        if result_ref.is_nil() {
            return Err(SchedulerError::InvalidInput);
        }
        let mut next = self.changed(JobState::Completed)?;
        next.result_ref = Some(result_ref);
        Ok(next)
    }
    /// Only after previous worker ownership is contained by the host. Storage
    /// CASes this new snapshot; this function starts no work or timer.
    pub fn recover(&self, caller: &HostCaller) -> Result<Self> {
        self.authorize(caller, self.revision)?;
        match self.state {
            JobState::Scheduled | JobState::Running | JobState::PauseRequested => {
                self.changed(JobState::Paused)
            }
            JobState::CancelRequested => self.changed(JobState::Quarantined),
            _ => Ok(self.clone()),
        }
    }
}

fn key_valid_owner(owner: &str) -> bool {
    !owner.trim().is_empty() && !owner.chars().any(char::is_control)
}

fn candidate<'a>(caller: &HostCaller, jobs: &'a [Job], enabled: bool) -> Result<Option<&'a Job>> {
    if !enabled {
        return Ok(None);
    }
    let mut tasks = HashSet::new();
    let mut ids = HashSet::new();
    let mut active = 0;
    let mut pending = 0;
    for job in jobs {
        job.authorize(caller, job.revision)?;
        if !ids.insert(job.id) {
            return Err(SchedulerError::Corrupt);
        }
        if !job.state.terminal() {
            pending += 1;
            if !tasks.insert(job.task_id) {
                return Err(SchedulerError::Corrupt);
            }
        }
        active += usize::from(job.state.active());
    }
    if pending > MAX_JOBS {
        return Err(SchedulerError::Capacity);
    }
    if active > 1 {
        return Err(SchedulerError::Corrupt);
    }
    if active == 1 {
        return Ok(None);
    }
    Ok(jobs
        .iter()
        .filter(|j| j.state == JobState::Scheduled)
        .min_by_key(|j| (j.due_at, j.id)))
}
pub fn next_wake(
    caller: &HostCaller,
    jobs: &[Job],
    enabled: bool,
) -> Result<Option<DateTime<Utc>>> {
    Ok(candidate(caller, jobs, enabled)?.map(|job| job.due_at))
}
pub fn next_due(
    caller: &HostCaller,
    jobs: &[Job],
    enabled: bool,
    now: DateTime<Utc>,
) -> Result<Option<Uuid>> {
    Ok(candidate(caller, jobs, enabled)?
        .filter(|job| job.due_at <= now)
        .map(|job| job.id))
}
