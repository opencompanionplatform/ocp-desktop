//! ADR-0067 atomic parent Task coupling; called only inside schedule transactions.
use super::*;

const SQL: &str = include_str!("task_lifecycle.sql");
fn hash() -> String {
    storage::migration_digest(SQL)
}
fn minor(c: &Connection) -> Result<i64, AgentError> {
    c.query_row(
        "SELECT minor FROM agent_task_schema_version WHERE id=1",
        [],
        |r| r.get(0),
    )
    .map_err(super::storage)
}
pub(super) fn migrate(c: &Connection) -> Result<(), AgentError> {
    if minor(c)? == 3 {
        return verify(c);
    }
    let count: i64 = c
        .query_row("SELECT count(*) FROM agent_schedule", [], |r| r.get(0))
        .map_err(super::storage)?;
    if count != 0 {
        return Err(AgentError::InvalidTransition);
    }
    c.execute_batch(SQL).map_err(super::storage)?;
    c.execute(
        "INSERT INTO agent_schedule_task_schema(id,version,schema_hash) VALUES(1,1,?1)",
        params![hash()],
    )
    .map_err(super::storage)?;
    c.execute(
        "UPDATE agent_task_schema_version SET minor=3 WHERE id=1 AND major=1 AND minor=2",
        [],
    )
    .map_err(super::storage)?;
    verify(c)
}
pub(super) fn verify(c: &Connection) -> Result<(), AgentError> {
    let marker: (i64, String) = c
        .query_row(
            "SELECT version,schema_hash FROM agent_schedule_task_schema WHERE id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(super::storage)?;
    if minor(c)? != 3 || marker != (1, hash()) {
        return Err(AgentError::CheckpointCorrupt);
    }
    Ok(())
}
pub(super) fn require_enabled(c: &Connection) -> Result<(), AgentError> {
    verify(c)
}

fn expected(j: &Job) -> TaskStatus {
    match j.state {
        JobState::Scheduled => TaskStatus::Queued,
        JobState::Running | JobState::PauseRequested | JobState::CancelRequested => {
            TaskStatus::Running
        }
        JobState::Paused | JobState::Quarantined => TaskStatus::Paused,
        JobState::Completed => TaskStatus::Completed,
        JobState::Cancelled => TaskStatus::Cancelled,
    }
}
fn status(s: TaskStatus) -> &'static str {
    match s {
        TaskStatus::Queued => "queued",
        TaskStatus::Planning => "planning",
        TaskStatus::Running => "running",
        TaskStatus::Paused => "paused",
        TaskStatus::Completed => "completed",
        TaskStatus::Cancelled => "cancelled",
        _ => "invalid-scheduler-parent",
    }
}
pub(super) fn validate(c: &Connection, j: &Job, task: &AgentTask) -> Result<(), AgentError> {
    let anchor: Option<i64> = c
        .query_row(
            "SELECT task_revision FROM agent_schedule_task WHERE job_id=?1",
            params![j.id.to_string()],
            |r| r.get(0),
        )
        .optional()
        .map_err(super::storage)?;
    let indexed: String = c
        .query_row(
            "SELECT status FROM agent_task WHERE task_id=?1 AND owner_profile_id=?2",
            params![j.task_id.to_string(), j.owner_profile_id],
            |r| r.get(0),
        )
        .map_err(super::storage)?;
    if anchor != Some(rev(task.revision)?)
        || task.revision < j.task_revision
        || task.status != expected(j)
        || indexed != status(task.status)
    {
        return Err(AgentError::CheckpointCorrupt);
    }
    Ok(())
}

pub(crate) fn is_bound(c: &Connection, id: Uuid) -> Result<bool, AgentError> {
    if minor(c)? < 3 {
        return Ok(false);
    }
    storage::verify_schema(c)?;
    // Use schedule membership, not the anchor itself: deleting/corrupting an
    // anchor must never reopen a generic mutation bypass for an active worker.
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_schedule WHERE task_id=?1)",
        params![id.to_string()],
        |r| r.get(0),
    )
    .map_err(super::storage)
}
pub(crate) fn deny_bound(c: &Connection, id: Uuid) -> Result<(), AgentError> {
    if is_bound(c, id)? {
        return Err(AgentError::InvalidTransition);
    }
    Ok(())
}

fn change(
    c: &Connection,
    j: &Job,
    old: &AgentTask,
    target: TaskStatus,
    kind: &str,
) -> Result<AgentTask, AgentError> {
    if old.status.terminal() {
        return Err(AgentError::InvalidTransition);
    }
    let mut next = old.clone();
    next.status = target;
    next.revision = old
        .revision
        .checked_add(1)
        .ok_or(AgentError::RevisionConflict)?;
    next.updated_at = Utc::now();
    let affected = c.execute("UPDATE agent_task SET status=?1,revision=?2,snapshot_json=?3 WHERE task_id=?4 AND owner_profile_id=?5 AND revision=?6", params![status(target),rev(next.revision)?,encode(&next)?,j.task_id.to_string(),j.owner_profile_id,rev(old.revision)?]).map_err(super::storage)?;
    if affected != 1 {
        return Err(AgentError::RevisionConflict);
    }
    EncryptedTaskStore::commit_history(
        c,
        &next,
        &TaskHistoryEvent {
            task_id: j.task_id,
            seq: next.revision,
            from_status: Some(old.status),
            to_status: target,
            command: format!("schedule-{kind}"),
            occurred_at: next.updated_at,
        },
    )?;
    let affected = c
        .execute(
            "UPDATE agent_schedule_task SET task_revision=?1 WHERE job_id=?2 AND task_revision=?3",
            params![rev(next.revision)?, j.id.to_string(), rev(old.revision)?],
        )
        .map_err(super::storage)?;
    if affected != 1 {
        return Err(AgentError::RevisionConflict);
    }
    Ok(next)
}

pub(super) fn reconcile(c: &Connection, j: &Job, kind: &str) -> Result<(), AgentError> {
    let task = EncryptedTaskStore::get_from(c, &j.owner_profile_id, j.task_id)?;
    if kind == "create" {
        if task.revision != j.task_revision || task.status != TaskStatus::Queued {
            return Err(AgentError::InvalidTransition);
        }
        c.execute(
            "INSERT INTO agent_schedule_task(job_id,task_revision) VALUES(?1,?2)",
            params![j.id.to_string(), rev(task.revision)?],
        )
        .map_err(super::storage)?;
        return validate(c, j, &task);
    }
    let anchor: i64 = c
        .query_row(
            "SELECT task_revision FROM agent_schedule_task WHERE job_id=?1",
            params![j.id.to_string()],
            |r| r.get(0),
        )
        .map_err(super::storage)?;
    if anchor != rev(task.revision)? {
        return Err(AgentError::RevisionConflict);
    }
    if matches!(
        j.state,
        JobState::PauseRequested | JobState::CancelRequested
    ) {
        return validate(c, j, &task); // Pending stop is not a safe-stop receipt.
    }
    let next = if kind == "claim" {
        if task.status != TaskStatus::Queued {
            return Err(AgentError::InvalidTransition);
        }
        let plan = change(c, j, &task, TaskStatus::Planning, "plan")?;
        change(c, j, &plan, TaskStatus::Running, "run")?
    } else {
        let target = expected(j);
        let allowed = match kind {
            "checkpoint" | "complete" | "acknowledge-stop" => task.status == TaskStatus::Running,
            "resume" => task.status == TaskStatus::Paused && target == TaskStatus::Queued,
            "pause" => task.status == TaskStatus::Queued && target == TaskStatus::Paused,
            "cancel" => {
                matches!(task.status, TaskStatus::Queued | TaskStatus::Paused)
                    && target == TaskStatus::Cancelled
            }
            "recovery" => {
                matches!(task.status, TaskStatus::Queued | TaskStatus::Running)
                    && target == TaskStatus::Paused
            }
            _ => false,
        };
        if !allowed {
            return Err(AgentError::InvalidTransition);
        }
        change(c, j, &task, target, kind)?
    };
    validate(c, j, &next)
}
