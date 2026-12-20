//! ADR-0067 exact Scheduler types. Parsing is NOT authentication or consent.
//! Only the existing SEC-040 + OS + Cloud-verified private pipe may carry them.
#![forbid(unsafe_code)]
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashSet;
use uuid::Uuid;

pub const REQUEST_LIMIT: usize = crate::agent_task_wire::TASK_REQUEST_LIMIT;
pub const REPLY_LIMIT: usize = crate::agent_task_wire::TASK_RESPONSE_LIMIT;
// Approved preview policy, not fields accepted from an untrusted wire body.
pub const SCHEDULER_NATIVE_BOUND: std::time::Duration = std::time::Duration::from_secs(180);
pub const SCHEDULER_VERIFIED_BOUND: std::time::Duration = std::time::Duration::from_secs(184);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WireError;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WireRevision(pub u64);
impl Serialize for WireRevision {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0.to_string())
    }
}
impl<'de> Deserialize<'de> for WireRevision {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = String::deserialize(d)?;
        if value.is_empty()
            || value.len() > 20
            || !value.bytes().all(|b| b.is_ascii_digit())
            || (value.len() > 1 && value.starts_with('0'))
        {
            return Err(serde::de::Error::custom("invalid revision"));
        }
        value
            .parse::<u64>()
            .map(Self)
            .map_err(|_| serde::de::Error::custom("invalid revision"))
    }
}
fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    Option::<T>::deserialize(d)
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestSchema {
    #[serde(rename = "ocp.agent-scheduler-command/1")]
    V1,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReplySchema {
    #[serde(rename = "ocp.agent-scheduler-reply/1")]
    V1,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SchedulerControl {
    Pause,
    Resume,
    Cancel,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum SchedulerRequest {
    #[serde(rename = "scheduler-enable")]
    Enable { schema: RequestSchema },
    #[serde(rename = "scheduler-disable")]
    Disable { schema: RequestSchema },
    #[serde(rename = "scheduler-reference-create")]
    ReferenceCreate {
        schema: RequestSchema,
        #[serde(rename = "dueAt")]
        due_at: DateTime<Utc>,
        #[serde(rename = "idempotencyKey")]
        idempotency_key: String,
    },
    #[serde(rename = "scheduler-control")]
    Control {
        schema: RequestSchema,
        #[serde(rename = "jobId")]
        job_id: Uuid,
        command: SchedulerControl,
        #[serde(rename = "expectedRevision")]
        expected_revision: WireRevision,
        #[serde(rename = "idempotencyKey")]
        idempotency_key: String,
    },
    #[serde(rename = "scheduler-inspect")]
    Inspect {
        schema: RequestSchema,
        #[serde(rename = "jobId")]
        job_id: Uuid,
    },
    #[serde(rename = "scheduler-list")]
    List {
        schema: RequestSchema,
        #[serde(rename = "afterJobId", deserialize_with = "nullable")]
        after_job_id: Option<Uuid>,
        limit: u32,
    },
}
fn good_id(id: Uuid) -> bool {
    !id.is_nil() && id.get_version_num() == 7 && id.get_variant() == uuid::Variant::RFC4122
}
fn good_key(key: &str) -> bool {
    !key.trim().is_empty() && key.len() <= 128 && !key.chars().any(char::is_control)
}
fn checked(valid: bool) -> Result<(), WireError> {
    if valid {
        Ok(())
    } else {
        Err(WireError)
    }
}
impl SchedulerRequest {
    pub fn validate(&self) -> Result<(), WireError> {
        checked(match self {
            Self::Enable { .. } | Self::Disable { .. } => true,
            Self::ReferenceCreate {
                idempotency_key, ..
            } => good_key(idempotency_key),
            Self::Control {
                job_id,
                idempotency_key,
                ..
            } => good_id(*job_id) && good_key(idempotency_key),
            Self::Inspect { job_id, .. } => good_id(*job_id),
            Self::List {
                after_job_id,
                limit,
                ..
            } => (1..=32).contains(limit) && after_job_id.is_none_or(good_id),
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HostHealth {
    Ready,
    Faulted,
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
    fn active(self) -> bool {
        matches!(
            self,
            Self::Running | Self::PauseRequested | Self::CancelRequested
        )
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JobView {
    pub job_id: Uuid,
    pub task_id: Uuid,
    pub due_at: DateTime<Utc>,
    pub state: JobState,
    pub revision: WireRevision,
    pub completed_steps: u32,
    pub total_steps: u32,
    pub result_available: bool,
}
impl JobView {
    fn valid(&self) -> bool {
        good_id(self.job_id)
            && good_id(self.task_id)
            && (1..=10_000).contains(&self.total_steps)
            && self.completed_steps <= self.total_steps
            && (self.state == JobState::Completed) == self.result_available
            && (self.state != JobState::Completed || self.completed_steps == self.total_steps)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Observation {
    pub observed_at: DateTime<Utc>,
    pub host_health: HostHealth,
    pub worker_active: bool,
    pub job: JobView,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PageEntry {
    pub worker_active: bool,
    pub job: JobView,
}
fn valid_entry(job: &JobView, active: bool, health: HostHealth) -> bool {
    job.valid() && (!active || (health == HostHealth::Ready && job.state.active()))
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommitReceipt {
    pub job_id: Uuid,
    pub revision: WireRevision,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum SchedulerReply {
    Session {
        schema: ReplySchema,
        enabled: bool,
    },
    Commit {
        schema: ReplySchema,
        receipt: CommitReceipt,
    },
    Observation {
        schema: ReplySchema,
        observation: Observation,
    },
    Page {
        schema: ReplySchema,
        #[serde(rename = "observedAt")]
        observed_at: DateTime<Utc>,
        #[serde(rename = "hostHealth")]
        host_health: HostHealth,
        jobs: Vec<PageEntry>,
        #[serde(rename = "nextCursor", deserialize_with = "nullable")]
        next_cursor: Option<Uuid>,
    },
}
impl SchedulerReply {
    pub fn validate(&self) -> Result<(), WireError> {
        checked(match self {
            Self::Session { .. } => true,
            Self::Commit { receipt, .. } => good_id(receipt.job_id),
            Self::Observation { observation: o, .. } => {
                valid_entry(&o.job, o.worker_active, o.host_health)
            }
            Self::Page {
                host_health,
                jobs,
                next_cursor,
                ..
            } => {
                let mut tasks = HashSet::new();
                jobs.len() <= 32
                    && jobs.iter().all(|e| {
                        valid_entry(&e.job, e.worker_active, *host_health)
                            && tasks.insert(e.job.task_id)
                    })
                    && jobs
                        .windows(2)
                        .all(|pair| pair[0].job.job_id < pair[1].job.job_id)
                    && jobs.iter().filter(|e| e.worker_active).count() <= 1
                    && next_cursor.is_none_or(|id| {
                        good_id(id) && jobs.last().is_some_and(|e| e.job.job_id == id)
                    })
            }
        })
    }
}
pub fn parse_request(bytes: &[u8]) -> Result<SchedulerRequest, WireError> {
    if bytes.is_empty() || bytes.len() > REQUEST_LIMIT {
        return Err(WireError);
    }
    let request: SchedulerRequest = serde_json::from_slice(bytes).map_err(|_| WireError)?;
    request.validate()?;
    Ok(request)
}
pub fn parse_reply(bytes: &[u8]) -> Result<SchedulerReply, WireError> {
    if bytes.is_empty() || bytes.len() > REPLY_LIMIT {
        return Err(WireError);
    }
    let reply: SchedulerReply = serde_json::from_slice(bytes).map_err(|_| WireError)?;
    reply.validate()?;
    Ok(reply)
}
pub fn encode_reply(reply: &SchedulerReply) -> Result<Vec<u8>, WireError> {
    reply.validate()?;
    let bytes = serde_json::to_vec(reply).map_err(|_| WireError)?;
    if bytes.len() > REPLY_LIMIT {
        return Err(WireError);
    }
    Ok(bytes)
}

/// Well-formed responses must match the current outstanding request too.
/// This does not replace trusted session-generation/correlation fencing.
pub fn validate_reply_for(
    request: &SchedulerRequest,
    reply: &SchedulerReply,
) -> Result<(), WireError> {
    request.validate()?;
    reply.validate()?;
    checked(match (request, reply) {
        (SchedulerRequest::Enable { .. }, SchedulerReply::Session { enabled: true, .. })
        | (SchedulerRequest::Disable { .. }, SchedulerReply::Session { enabled: false, .. }) => {
            true
        }
        (SchedulerRequest::ReferenceCreate { .. }, SchedulerReply::Commit { .. }) => true,
        (SchedulerRequest::Control { job_id, .. }, SchedulerReply::Commit { receipt, .. }) => {
            *job_id == receipt.job_id
        }
        (
            SchedulerRequest::Inspect { job_id, .. },
            SchedulerReply::Observation { observation, .. },
        ) => *job_id == observation.job.job_id,
        (
            SchedulerRequest::List {
                after_job_id,
                limit,
                ..
            },
            SchedulerReply::Page {
                jobs, next_cursor, ..
            },
        ) => {
            jobs.len() <= *limit as usize
                && (next_cursor.is_none() || jobs.len() == *limit as usize)
                && after_job_id.is_none_or(|after| jobs.iter().all(|e| e.job.job_id > after))
        }
        _ => false,
    })
}
