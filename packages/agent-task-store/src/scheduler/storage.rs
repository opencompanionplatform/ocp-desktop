//! SQL helpers inside the existing encrypted Task Store; no execution.
use super::*;
use sha2::{Digest, Sha256};

pub(super) const SQL: &str = include_str!("schema.sql");
pub(super) fn schema_hash() -> String {
    migration_digest(SQL)
}
pub(super) fn migration_digest(sql: &str) -> String {
    // Git may check the same migration out with CRLF on Windows. Hash the
    // canonical LF bytes, not workstation line-ending configuration.
    format!("{:x}", Sha256::digest(sql.replace("\r\n", "\n").as_bytes()))
}
pub(crate) fn verify_schema(c: &Connection) -> Result<(), AgentError> {
    let (major, minor): (i64, i64) = c
        .query_row(
            "SELECT major,minor FROM agent_task_schema_version WHERE id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(storage)?;
    let (version, hash): (i64, String) = c
        .query_row(
            "SELECT version,schema_hash FROM agent_schedule_schema WHERE id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(storage)?;
    if major != 1 || !(2..=3).contains(&minor) || version != 1 || hash != schema_hash() {
        return Err(AgentError::CheckpointCorrupt);
    }
    if minor == 3 {
        task_lifecycle::verify(c)?;
    }
    Ok(())
}
pub(super) fn domain(e: SchedulerError) -> AgentError {
    match e {
        SchedulerError::NotFound => AgentError::NotFound,
        SchedulerError::RevisionConflict => AgentError::RevisionConflict,
        SchedulerError::Corrupt => AgentError::CheckpointCorrupt,
        SchedulerError::InvalidTransition | SchedulerError::StaleAttempt => {
            AgentError::InvalidTransition
        }
        _ => AgentError::InvalidInput(format!("scheduler: {e:?}")),
    }
}
pub(super) fn rev(n: u64) -> Result<i64, AgentError> {
    i64::try_from(n).map_err(|_| AgentError::RevisionConflict)
}
pub(super) fn key_valid(key: &str) -> Result<(), AgentError> {
    if key.trim().is_empty() || key.len() > 128 || key.chars().any(char::is_control) {
        return Err(AgentError::InvalidInput("invalid scheduler key".into()));
    }
    Ok(())
}
pub(super) fn state(s: JobState) -> &'static str {
    match s {
        JobState::Scheduled => "scheduled",
        JobState::Running => "running",
        JobState::PauseRequested => "pause-requested",
        JobState::CancelRequested => "cancel-requested",
        JobState::Paused => "paused",
        JobState::Completed => "completed",
        JobState::Cancelled => "cancelled",
        JobState::Quarantined => "quarantined",
    }
}
pub(super) fn result_payload(j: &Job) -> String {
    serde_json::json!({"schema":"ocp.agent-reference-result/1","workRef":j.work_ref,"completedSteps":j.completed_steps}).to_string()
}
pub(super) fn load(c: &Connection, caller: &HostCaller, id: Uuid) -> Result<Job, AgentError> {
    let row:Option<(String,i64,String,Option<String>,String)>=c.query_row(
        "SELECT state,revision,CASE WHEN length(snapshot_json)<=4096 THEN snapshot_json ELSE '' END,quarantine_reason,task_id FROM agent_schedule WHERE job_id=?1 AND owner_profile_id=?2",
        params![id.to_string(),caller.profile_id()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional().map_err(storage)?;
    let (row_state, row_rev, payload, quarantine, row_task) = row.ok_or(AgentError::NotFound)?;
    if quarantine.is_some() || payload.len() > 4096 {
        return Err(AgentError::CheckpointCorrupt);
    }
    let j: Job = decode(&payload)?;
    j.validate().map_err(domain)?;
    if j.id != id
        || j.task_id.to_string() != row_task
        || j.owner_profile_id != caller.profile_id()
        || rev(j.revision)? != row_rev
        || state(j.state) != row_state
    {
        return Err(AgentError::CheckpointCorrupt);
    }
    let registered:Option<(String,i64)>=c.query_row("SELECT attempt_id,claimed_revision FROM agent_schedule_attempt WHERE job_id=?1 ORDER BY claimed_revision DESC LIMIT 1",params![id.to_string()],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(storage)?;
    if registered
        .as_ref()
        .is_some_and(|(_, claimed)| *claimed <= 0 || *claimed > row_rev)
    {
        return Err(AgentError::CheckpointCorrupt);
    }
    if let Some(attempt) = j.attempt_id {
        if registered.as_ref().map(|(stored, _)| stored.as_str())
            != Some(attempt.to_string().as_str())
        {
            return Err(AgentError::CheckpointCorrupt);
        }
    }
    let cp:Option<(i64,i64,String)>=c.query_row("SELECT version,revision,CASE WHEN length(payload_json)<=4096 THEN payload_json ELSE '' END FROM agent_schedule_checkpoint WHERE job_id=?1",params![id.to_string()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(storage)?;
    if cp != Some((1, row_rev, payload)) {
        return Err(AgentError::CheckpointCorrupt);
    }
    let work:Option<(String,i64,String,String,i64)>=c.query_row("SELECT task_id,task_revision,owner_profile_id,kind,total_steps FROM agent_schedule_work WHERE work_ref=?1",params![j.work_ref.to_string()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional().map_err(storage)?;
    if work
        != Some((
            j.task_id.to_string(),
            rev(j.task_revision)?,
            caller.profile_id().into(),
            "deterministic-checkpoint-v1".into(),
            i64::from(j.total_steps),
        ))
    {
        return Err(AgentError::CheckpointCorrupt);
    }
    let task = EncryptedTaskStore::get_from(c, caller.profile_id(), j.task_id)?;
    task_lifecycle::validate(c, &j, &task)?;
    let result: Option<(String, String, String)> = c
        .query_row(
            "SELECT result_ref,attempt_id,payload_json FROM agent_schedule_result WHERE job_id=?1",
            params![id.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(storage)?;
    match (j.result_ref, result) {
        (None, None) => {}
        (Some(reference), Some((stored, attempt, payload)))
            if stored == reference.to_string() && payload == result_payload(&j) =>
        {
            if registered.as_ref().map(|(stored, _)| stored.as_str()) != Some(attempt.as_str()) {
                return Err(AgentError::CheckpointCorrupt);
            }
        }
        _ => return Err(AgentError::CheckpointCorrupt),
    }
    Ok(j)
}
pub(super) fn persist(
    c: &Connection,
    j: &Job,
    expected: Option<u64>,
    kind: &str,
) -> Result<(), AgentError> {
    j.validate().map_err(domain)?;
    let payload = encode(j)?;
    if payload.len() > 4096 {
        return Err(AgentError::InvalidInput(
            "oversized scheduler snapshot".into(),
        ));
    }
    if let Some(expected) = expected {
        let updated=c.execute("UPDATE agent_schedule SET state=?1,revision=?2,snapshot_json=?3 WHERE job_id=?4 AND owner_profile_id=?5 AND revision=?6 AND quarantine_reason IS NULL",params![state(j.state),rev(j.revision)?,payload,j.id.to_string(),j.owner_profile_id,rev(expected)?]).map_err(storage)?;
        if updated != 1 {
            return Err(AgentError::RevisionConflict);
        }
    } else {
        c.execute("INSERT INTO agent_schedule(job_id,task_id,owner_profile_id,state,revision,snapshot_json) VALUES(?1,?2,?3,?4,?5,?6)",params![j.id.to_string(),j.task_id.to_string(),j.owner_profile_id,state(j.state),rev(j.revision)?,payload]).map_err(storage)?;
    }
    c.execute("INSERT INTO agent_schedule_checkpoint(job_id,version,revision,payload_json) VALUES(?1,1,?2,?3) ON CONFLICT(job_id) DO UPDATE SET revision=excluded.revision,payload_json=excluded.payload_json",params![j.id.to_string(),rev(j.revision)?,payload]).map_err(storage)?;
    c.execute("INSERT INTO agent_schedule_event(job_id,revision,kind,state,completed_steps) VALUES(?1,?2,?3,?4,?5)",params![j.id.to_string(),rev(j.revision)?,kind,state(j.state),j.completed_steps]).map_err(storage)?;
    task_lifecycle::reconcile(c, j, kind)?;
    Ok(())
}
pub(super) fn replay(
    c: &Connection,
    caller: &HostCaller,
    kind: &str,
    key: &str,
    request: &str,
) -> Result<Option<Job>, AgentError> {
    let row:Option<(String,String,String)>=c.query_row("SELECT job_id,request_json,response_json FROM agent_schedule_dedupe WHERE owner_profile_id=?1 AND kind=?2 AND idempotency_key=?3",params![caller.profile_id(),kind,key],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(storage)?;
    let Some((id, stored, payload)) = row else {
        return Ok(None);
    };
    if stored != request {
        return Err(AgentError::IdempotencyConflict);
    }
    if payload.len() > 4096 {
        return Err(AgentError::CheckpointCorrupt);
    }
    let j: Job = decode(&payload)?;
    j.validate().map_err(domain)?;
    if j.owner_profile_id != caller.profile_id() || j.id.to_string() != id {
        return Err(AgentError::CheckpointCorrupt);
    }
    Ok(Some(j))
}
pub(super) fn dedupe(
    c: &Connection,
    j: &Job,
    kind: &str,
    key: &str,
    request: &str,
) -> Result<(), AgentError> {
    c.execute("INSERT INTO agent_schedule_dedupe(owner_profile_id,kind,idempotency_key,job_id,request_json,response_json) VALUES(?1,?2,?3,?4,?5,?6)",params![j.owner_profile_id,kind,key,j.id.to_string(),request,encode(j)?]).map_err(storage)?;
    Ok(())
}
pub(super) fn live(
    c: &Connection,
    caller: &HostCaller,
    contained: bool,
) -> Result<(Vec<Job>, usize), AgentError> {
    let mut statement=c.prepare("SELECT job_id,state,revision FROM agent_schedule WHERE owner_profile_id=?1 AND state NOT IN ('completed','cancelled','quarantined') ORDER BY job_id LIMIT 33").map_err(storage)?;
    let rows = statement
        .query_map(params![caller.profile_id()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    if rows.len() > MAX_JOBS {
        return Err(domain(SchedulerError::Capacity));
    }
    let mut jobs = Vec::new();
    let mut quarantined = 0;
    for (id, row_state, revision) in rows {
        let loaded = Uuid::parse_str(&id)
            .map_err(|_| AgentError::CheckpointCorrupt)
            .and_then(|id| load(c, caller, id));
        match loaded {
            Ok(j) => jobs.push(j),
            Err(
                AgentError::CheckpointCorrupt
                | AgentError::InvalidTransition
                | AgentError::NotFound,
            ) => {
                // Never free a corrupt ACTIVE claim for another worker until
                // the host has contained its previous owner (explicit recovery).
                if !contained
                    && matches!(
                        row_state.as_str(),
                        "running" | "pause-requested" | "cancel-requested"
                    )
                {
                    return Err(AgentError::CheckpointCorrupt);
                }
                let next = revision
                    .checked_add(1)
                    .ok_or(AgentError::CheckpointCorrupt)?;
                c.execute("UPDATE agent_schedule SET state='quarantined',revision=?1,quarantine_reason='corrupt-checkpoint-or-binding' WHERE job_id=?2 AND owner_profile_id=?3 AND revision=?4",params![next,id,caller.profile_id(),revision]).map_err(storage)?;
                c.execute("INSERT INTO agent_schedule_event(job_id,revision,kind,state,completed_steps) VALUES(?1,?2,'quarantine','quarantined',NULL)",params![id,next]).map_err(storage)?;
                quarantined += 1;
            }
            Err(e) => return Err(e),
        }
    }
    Ok((jobs, quarantined))
}

#[cfg(test)]
mod tests {
    #[test]
    fn migration_hash_is_stable_across_git_crlf_checkouts() {
        let lf = super::SQL.replace("\r\n", "\n");
        assert_eq!(
            super::migration_digest(&lf),
            super::migration_digest(&lf.replace('\n', "\r\n"))
        );
    }
}
