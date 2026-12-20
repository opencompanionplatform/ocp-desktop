//! OCP Agent Platform S1.1A — inert, deterministic Task State Machine.
//!
//! This initial package has **no model, tool executor, filesystem access,
//! scheduler, background worker or Capability Broker bypass**. InMemoryTaskStore
//! is a reference and test-only implementation; it is NOT durable or encrypted.
//! The production TaskStore must conform to this boundary before deployment.
//!
//! IMPORTANT: HostCaller is a trusted-host *input contract*, not an
//! authentication implementation. Callers MUST authenticate at the host IPC
//! boundary before constructing it. Do not build HostCaller from Skill or
//! model-authored JSON.
#![forbid(unsafe_code)]

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use uuid::Uuid;

pub const TASK_SCHEMA: &str = "ocp.agent-task/1";
const MAX_GOAL_BYTES: usize = 8192;
const MAX_KEY_BYTES: usize = 128;
const MAX_OWNER_BYTES: usize = 160;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentError {
    NotFound,
    RevisionConflict,
    IdempotencyConflict,
    InvalidTransition,
    CheckpointCorrupt,
    Backend(String),
    InvalidInput(String),
}
impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => write!(f, "task unavailable"),
            Self::RevisionConflict => write!(f, "task revision conflict"),
            Self::IdempotencyConflict => write!(f, "idempotency key reused for different command"),
            Self::InvalidTransition => write!(f, "task transition not permitted"),
            Self::CheckpointCorrupt => write!(f, "task checkpoint corrupt or incompatible"),
            Self::Backend(message) => write!(f, "task persistence unavailable: {message}"),
            Self::InvalidInput(message) => write!(f, "invalid task command: {message}"),
        }
    }
}
impl std::error::Error for AgentError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCaller {
    profile_id: String,
}
impl HostCaller {
    /// Must only be called after host IPC/session authentication succeeds.
    pub fn new(profile_id: &str) -> Result<Self, AgentError> {
        Ok(Self {
            profile_id: bounded_nonblank(profile_id, MAX_OWNER_BYTES, "profileId")?,
        })
    }
    pub fn profile_id(&self) -> &str {
        &self.profile_id
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TaskStatus {
    Queued,
    Planning,
    Running,
    WaitingTool,
    WaitingModel,
    WaitingApproval,
    Paused,
    Completed,
    Failed,
    Cancelled,
}
impl TaskStatus {
    #[must_use]
    pub fn terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentCommand {
    Run,
    Pause,
    Resume,
    Cancel,
}
impl AgentCommand {
    pub fn as_key(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Cancel => "cancel",
        }
    }

    pub fn target(self, current: TaskStatus) -> Result<TaskStatus, AgentError> {
        if current.terminal() {
            return Err(AgentError::InvalidTransition);
        }
        match (self, current) {
            (Self::Run, TaskStatus::Queued) => Ok(TaskStatus::Planning),
            (Self::Resume, TaskStatus::Paused) => Ok(TaskStatus::Queued),
            (Self::Pause, TaskStatus::Paused) => Err(AgentError::InvalidTransition),
            (Self::Pause, _) => Ok(TaskStatus::Paused),
            (Self::Cancel, _) => Ok(TaskStatus::Cancelled),
            _ => Err(AgentError::InvalidTransition),
        }
    }
}

/// Untrusted *wire body* for Task creation. Ownership is deliberately absent:
/// Kernel must derive HostCaller from an authenticated/authorized session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateTaskInput {
    pub goal: String,
    #[serde(default)]
    pub presentation_character_id: Option<String>,
    pub idempotency_key: String,
}

/// Untrusted command payload: no caller/profile/permissions allowed.
/// The Kernel must attach a trusted, session-scoped caller separately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskCommandInput {
    pub task_id: Uuid,
    pub command: AgentCommand,
    pub expected_revision: u64,
    pub idempotency_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentTask {
    pub schema: String,
    pub task_id: Uuid,
    pub owner_profile_id: String,
    pub presentation_character_id: Option<String>,
    pub goal: String,
    pub status: TaskStatus,
    pub revision: u64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskHistoryEvent {
    pub task_id: Uuid,
    pub seq: u64,
    pub from_status: Option<TaskStatus>,
    pub to_status: TaskStatus,
    pub command: String,
    pub occurred_at: DateTime<Utc>,
}

/// Repository contract for atomic mutation + append-history + idempotency.
/// InMemoryTaskStore is an *inert reference only*. A production implementation
/// must be transactional and encrypted as mandated by ADR-0062.
pub trait TaskRepository {
    fn create(
        &mut self,
        caller: &HostCaller,
        goal: &str,
        character: Option<&str>,
        key: &str,
    ) -> Result<AgentTask, AgentError>;
    fn transition(
        &mut self,
        caller: &HostCaller,
        id: Uuid,
        command: AgentCommand,
        expected_revision: u64,
        key: &str,
    ) -> Result<AgentTask, AgentError>;
    fn get(&self, caller: &HostCaller, id: Uuid) -> Result<AgentTask, AgentError>;
    fn history(&self, caller: &HostCaller, id: Uuid) -> Result<Vec<TaskHistoryEvent>, AgentError>;
}

impl<T: TaskRepository + ?Sized> TaskRepository for &mut T {
    fn create(
        &mut self,
        caller: &HostCaller,
        goal: &str,
        character: Option<&str>,
        key: &str,
    ) -> Result<AgentTask, AgentError> {
        (**self).create(caller, goal, character, key)
    }
    fn transition(
        &mut self,
        caller: &HostCaller,
        id: Uuid,
        command: AgentCommand,
        expected_revision: u64,
        key: &str,
    ) -> Result<AgentTask, AgentError> {
        (**self).transition(caller, id, command, expected_revision, key)
    }
    fn get(&self, caller: &HostCaller, id: Uuid) -> Result<AgentTask, AgentError> {
        (**self).get(caller, id)
    }
    fn history(&self, caller: &HostCaller, id: Uuid) -> Result<Vec<TaskHistoryEvent>, AgentError> {
        (**self).history(caller, id)
    }
}

#[derive(Debug)]
pub struct OcpAgentEngine<S: TaskRepository> {
    store: S,
}
impl<S: TaskRepository> OcpAgentEngine<S> {
    pub fn new(store: S) -> Self {
        Self { store }
    }
    pub fn create_task(
        &mut self,
        caller: &HostCaller,
        goal: &str,
        presentation_character_id: Option<&str>,
        idempotency_key: &str,
    ) -> Result<AgentTask, AgentError> {
        self.store
            .create(caller, goal, presentation_character_id, idempotency_key)
    }
    pub fn command(
        &mut self,
        caller: &HostCaller,
        id: Uuid,
        command: AgentCommand,
        expected_revision: u64,
        idempotency_key: &str,
    ) -> Result<AgentTask, AgentError> {
        self.store
            .transition(caller, id, command, expected_revision, idempotency_key)
    }
    pub fn get_state(&self, caller: &HostCaller, id: Uuid) -> Result<AgentTask, AgentError> {
        self.store.get(caller, id)
    }
    pub fn get_history(
        &self,
        caller: &HostCaller,
        id: Uuid,
    ) -> Result<Vec<TaskHistoryEvent>, AgentError> {
        self.store.history(caller, id)
    }
    pub fn into_store(self) -> S {
        self.store
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct DedupeKey {
    profile: String,
    kind: String,
    key: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
enum RequestFingerprint {
    Create {
        goal: String,
        character: Option<String>,
    },
    Command {
        id: Uuid,
        revision: u64,
    },
}
#[derive(Debug, Clone)]
struct Committed {
    request: RequestFingerprint,
    response: AgentTask,
}
#[derive(Debug, Clone)]
struct StoredTask {
    snapshot: AgentTask,
    history: Vec<TaskHistoryEvent>,
}

/// In-process *reference* repository. Do not use for user production Task data:
/// this has no disk recovery, SQLCipher encryption, durable WAL or keystore.
#[derive(Debug, Default)]
pub struct InMemoryTaskStore {
    tasks: HashMap<Uuid, StoredTask>,
    dedupe: HashMap<DedupeKey, Committed>,
}
impl InMemoryTaskStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
    fn scoped_key(caller: &HostCaller, kind: &str, key: &str) -> Result<DedupeKey, AgentError> {
        Ok(DedupeKey {
            profile: caller.profile_id.clone(),
            kind: kind.to_owned(),
            key: bounded_nonblank(key, MAX_KEY_BYTES, "idempotencyKey")?,
        })
    }
    fn replay(
        &self,
        key: &DedupeKey,
        request: &RequestFingerprint,
    ) -> Option<Result<AgentTask, AgentError>> {
        self.dedupe.get(key).map(|committed| {
            if &committed.request == request {
                Ok(committed.response.clone())
            } else {
                Err(AgentError::IdempotencyConflict)
            }
        })
    }
    fn owned(&self, caller: &HostCaller, id: Uuid) -> Result<&StoredTask, AgentError> {
        match self.tasks.get(&id) {
            Some(stored) if stored.snapshot.owner_profile_id == caller.profile_id => Ok(stored),
            _ => Err(AgentError::NotFound),
        }
    }
}
impl TaskRepository for InMemoryTaskStore {
    fn create(
        &mut self,
        caller: &HostCaller,
        goal: &str,
        character: Option<&str>,
        key: &str,
    ) -> Result<AgentTask, AgentError> {
        let goal = bounded_nonblank(goal, MAX_GOAL_BYTES, "goal")?;
        let character = character
            .map(|value| bounded_nonblank(value, MAX_OWNER_BYTES, "presentationCharacterId"))
            .transpose()?;
        let key = Self::scoped_key(caller, "create", key)?;
        let request = RequestFingerprint::Create {
            goal: goal.clone(),
            character: character.clone(),
        };
        if let Some(result) = self.replay(&key, &request) {
            return result;
        }
        let now = Utc::now();
        let task = AgentTask {
            schema: TASK_SCHEMA.to_owned(),
            task_id: Uuid::now_v7(),
            owner_profile_id: caller.profile_id.clone(),
            presentation_character_id: character,
            goal,
            status: TaskStatus::Queued,
            revision: 0,
            created_at: now,
            updated_at: now,
        };
        let event = TaskHistoryEvent {
            task_id: task.task_id,
            seq: 0,
            from_status: None,
            to_status: TaskStatus::Queued,
            command: "create".to_owned(),
            occurred_at: now,
        };
        // Commit all reference state only after validation. SQLCipher store
        // must use one DB transaction for these logical writes.
        self.tasks.insert(
            task.task_id,
            StoredTask {
                snapshot: task.clone(),
                history: vec![event],
            },
        );
        self.dedupe.insert(
            key,
            Committed {
                request,
                response: task.clone(),
            },
        );
        Ok(task)
    }
    fn transition(
        &mut self,
        caller: &HostCaller,
        id: Uuid,
        command: AgentCommand,
        expected_revision: u64,
        key: &str,
    ) -> Result<AgentTask, AgentError> {
        let stored = self.owned(caller, id)?;
        let dedupe_key = Self::scoped_key(caller, command.as_key(), key)?;
        let request = RequestFingerprint::Command {
            id,
            revision: expected_revision,
        };
        if let Some(result) = self.replay(&dedupe_key, &request) {
            return result;
        }
        if stored.snapshot.revision != expected_revision {
            return Err(AgentError::RevisionConflict);
        }
        let next_status = command.target(stored.snapshot.status)?;
        let old_status = stored.snapshot.status;
        let mut next = stored.snapshot.clone();
        next.revision = next
            .revision
            .checked_add(1)
            .ok_or_else(|| AgentError::InvalidInput("revision overflow".to_owned()))?;
        next.status = next_status;
        next.updated_at = Utc::now();
        let event = TaskHistoryEvent {
            task_id: id,
            seq: next.revision,
            from_status: Some(old_status),
            to_status: next_status,
            command: command.as_key().to_owned(),
            occurred_at: next.updated_at,
        };
        // No tool is invoked and no user-visible event is emitted by this
        // operation; only the stored Task state and history are updated.
        let target = self.tasks.get_mut(&id).expect("owned task exists");
        target.snapshot = next.clone();
        target.history.push(event);
        self.dedupe.insert(
            dedupe_key,
            Committed {
                request,
                response: next.clone(),
            },
        );
        Ok(next)
    }
    fn get(&self, caller: &HostCaller, id: Uuid) -> Result<AgentTask, AgentError> {
        Ok(self.owned(caller, id)?.snapshot.clone())
    }
    fn history(&self, caller: &HostCaller, id: Uuid) -> Result<Vec<TaskHistoryEvent>, AgentError> {
        Ok(self.owned(caller, id)?.history.clone())
    }
}

fn bounded_nonblank(value: &str, limit: usize, name: &str) -> Result<String, AgentError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > limit || trimmed.chars().any(char::is_control) {
        return Err(AgentError::InvalidInput(format!(
            "invalid or oversized {name}"
        )));
    }
    Ok(trimmed.to_owned())
}
