//! Explicit, feature-gated SQLCipher Scheduler operations (ADR-0067).
//! Host must hold/recheck the live Task lease and verify worker containment.
use super::*;
use chrono::DateTime;
use ocp_agent_scheduler::{
    next_due, CreateScheduleInput, Job, JobState, ScheduleCommandInput, SchedulerError,
    TaskBinding, MAX_JOBS,
};
use rusqlite::Transaction;
mod reference;
pub use reference::SchedulePage;
mod storage;
pub(crate) mod task_lifecycle;
pub(crate) use storage::verify_schema;
use storage::*;

#[derive(Debug, Clone, Serialize)]
pub enum WorkerUpdate {
    Checkpoint { completed_steps: u32 },
    AcknowledgeStop,
    Complete,
}
/// Trusted host-only operation. Deliberately NOT Deserialize/public wire.
#[derive(Debug, Clone, Serialize)]
pub struct WorkerCommit {
    pub job_id: Uuid,
    pub expected_revision: u64,
    pub attempt_id: Uuid,
    pub update: WorkerUpdate,
    pub idempotency_key: String,
}
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RecoverySummary {
    pub paused: usize,
    pub quarantined: usize,
}
#[derive(Debug, Clone, Serialize)]
pub struct ScheduleEvent {
    pub revision: u64,
    pub kind: String,
    pub state: String,
    pub completed_steps: Option<u32>,
}

impl EncryptedTaskStore {
    pub fn enable_scheduler(&mut self, caller: &HostCaller) -> Result<(), AgentError> {
        self.ensure_owner(caller)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(super::storage)?;
        let (major, minor): (i64, i64) = tx
            .query_row(
                "SELECT major,minor FROM agent_task_schema_version WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(super::storage)?;
        if major != 1 {
            return Err(AgentError::CheckpointCorrupt);
        }
        if minor == 2 || minor == 3 {
            verify_schema(&tx)?;
            task_lifecycle::migrate(&tx)?;
            tx.commit().map_err(super::storage)?;
            return Ok(());
        }
        if minor != 1 {
            return Err(AgentError::CheckpointCorrupt);
        }
        tx.execute_batch(SQL).map_err(super::storage)?;
        tx.execute(
            "INSERT INTO agent_schedule_schema(id,version,schema_hash) VALUES(1,1,?1)",
            params![schema_hash()],
        )
        .map_err(super::storage)?;
        tx.execute(
            "UPDATE agent_task_schema_version SET minor=2 WHERE id=1 AND major=1 AND minor=1",
            [],
        )
        .map_err(super::storage)?;
        task_lifecycle::migrate(&tx)?;
        tx.commit().map_err(super::storage)?;
        Ok(())
    }
    fn schedule_tx(
        &mut self,
        caller: &HostCaller,
        recovered: bool,
    ) -> Result<Transaction<'_>, AgentError> {
        self.ensure_owner(caller)?;
        if recovered && !self.scheduler_recovered {
            return Err(AgentError::InvalidTransition);
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(super::storage)?;
        verify_schema(&tx)?;
        task_lifecycle::require_enabled(&tx)?;
        Ok(tx)
    }
    pub fn create_schedule(
        &mut self,
        caller: &HostCaller,
        input: &CreateScheduleInput,
        total_steps: u32,
    ) -> Result<Job, AgentError> {
        self.ensure_owner(caller)?;
        input.validate().map_err(domain)?;
        let request = encode(&(input, total_steps))?;
        let tx = self.schedule_tx(caller, true)?;
        if let Some(j) = replay(&tx, caller, "create", &input.idempotency_key, &request)? {
            return Ok(j);
        }
        let count:i64=tx.query_row("SELECT count(*) FROM agent_schedule WHERE owner_profile_id=?1 AND state NOT IN ('completed','cancelled')",params![caller.profile_id()],|r|r.get(0)).map_err(super::storage)?;
        if count >= MAX_JOBS as i64 {
            return Err(domain(SchedulerError::Capacity));
        }
        let task = Self::get_from(&tx, caller.profile_id(), input.task_id)?;
        let reference = Uuid::new_v4();
        let binding =
            TaskBinding::for_task(caller, &task, reference, total_steps).map_err(domain)?;
        let job = Job::create(caller, input, &binding, Uuid::now_v7()).map_err(domain)?;
        tx.execute("INSERT INTO agent_schedule_work(work_ref,task_id,task_revision,owner_profile_id,kind,total_steps) VALUES(?1,?2,?3,?4,'deterministic-checkpoint-v1',?5)",params![reference.to_string(),task.task_id.to_string(),rev(task.revision)?,caller.profile_id(),total_steps]).map_err(super::storage)?;
        persist(&tx, &job, None, "create")?;
        dedupe(&tx, &job, "create", &input.idempotency_key, &request)?;
        tx.commit().map_err(super::storage)?;
        Ok(job)
    }
    pub fn get_schedule(&mut self, caller: &HostCaller, id: Uuid) -> Result<Job, AgentError> {
        let tx = self.schedule_tx(caller, false)?;
        let j = load(&tx, caller, id)?;
        tx.commit().map_err(super::storage)?;
        Ok(j)
    }
    /// Trusted host timer only. Validates the bounded queue, never claims or
    /// executes work. Corrupt inactive records may be isolated as on claim.
    pub fn next_schedule_wake(
        &mut self,
        caller: &HostCaller,
    ) -> Result<Option<DateTime<Utc>>, AgentError> {
        let tx = self.schedule_tx(caller, true)?;
        let (jobs, _) = live(&tx, caller, false)?;
        let next = ocp_agent_scheduler::next_wake(caller, &jobs, true).map_err(domain)?;
        tx.commit().map_err(super::storage)?;
        Ok(next)
    }
    pub fn schedule_history(
        &mut self,
        caller: &HostCaller,
        id: Uuid,
        after: Option<u64>,
        limit: u32,
    ) -> Result<Vec<ScheduleEvent>, AgentError> {
        self.ensure_owner(caller)?;
        if !(1..=64).contains(&limit) {
            return Err(AgentError::InvalidInput(
                "invalid scheduler history limit".into(),
            ));
        }
        let cursor = after.map(rev).transpose()?.unwrap_or(-1);
        let tx = self.schedule_tx(caller, false)?;
        load(&tx, caller, id)?;
        let result = {
            let mut statement=tx.prepare("SELECT revision,kind,state,completed_steps FROM agent_schedule_event WHERE job_id=?1 AND revision>?2 ORDER BY revision LIMIT ?3").map_err(super::storage)?;
            let rows = statement
                .query_map(params![id.to_string(), cursor, limit], |r| {
                    Ok(ScheduleEvent {
                        revision: r.get(0)?,
                        kind: r.get(1)?,
                        state: r.get(2)?,
                        completed_steps: r.get(3)?,
                    })
                })
                .map_err(super::storage)?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(super::storage)?
        };
        tx.commit().map_err(super::storage)?;
        Ok(result)
    }
    fn mutate_schedule(
        &mut self,
        caller: &HostCaller,
        id: Uuid,
        kind: &str,
        key: &str,
        request: &str,
        apply: impl FnOnce(&Connection, &Job) -> Result<Job, AgentError>,
    ) -> Result<Job, AgentError> {
        self.ensure_owner(caller)?;
        key_valid(key)?;
        let tx = self.schedule_tx(caller, true)?;
        if let Some(j) = replay(&tx, caller, kind, key, request)? {
            return Ok(j);
        }
        let old = load(&tx, caller, id)?;
        let next = apply(&tx, &old)?;
        persist(&tx, &next, Some(old.revision), kind)?;
        dedupe(&tx, &next, kind, key, request)?;
        tx.commit().map_err(super::storage)?;
        Ok(next)
    }
    pub fn schedule_command(
        &mut self,
        caller: &HostCaller,
        input: &ScheduleCommandInput,
    ) -> Result<Job, AgentError> {
        self.ensure_owner(caller)?;
        input.validate().map_err(domain)?;
        let kind = match input.command {
            ocp_agent_scheduler::ScheduleCommand::Pause => "pause",
            ocp_agent_scheduler::ScheduleCommand::Resume => "resume",
            ocp_agent_scheduler::ScheduleCommand::Cancel => "cancel",
        };
        self.mutate_schedule(
            caller,
            input.job_id,
            kind,
            &input.idempotency_key,
            &encode(input)?,
            |_, j| j.command(caller, input).map_err(domain),
        )
    }
    pub fn commit_schedule_worker(
        &mut self,
        caller: &HostCaller,
        input: &WorkerCommit,
    ) -> Result<Job, AgentError> {
        let kind = match input.update {
            WorkerUpdate::Checkpoint { .. } => "checkpoint",
            WorkerUpdate::AcknowledgeStop => "acknowledge-stop",
            WorkerUpdate::Complete => "complete",
        };
        self.mutate_schedule(caller,input.job_id,kind,&input.idempotency_key,&encode(input)?,|tx,j|{
            match input.update{
                WorkerUpdate::Checkpoint{completed_steps}=>j.checkpoint(caller,input.expected_revision,input.attempt_id,completed_steps).map_err(domain),
                WorkerUpdate::AcknowledgeStop=>j.acknowledge_stop(caller,input.expected_revision,input.attempt_id).map_err(domain),
                WorkerUpdate::Complete=>{
                    let reference=Uuid::new_v4();let next=j.complete(caller,input.expected_revision,input.attempt_id,reference).map_err(domain)?;
                    tx.execute("INSERT INTO agent_schedule_result(result_ref,job_id,attempt_id,payload_json) VALUES(?1,?2,?3,?4)",params![reference.to_string(),j.id.to_string(),input.attempt_id.to_string(),result_payload(&next)]).map_err(super::storage)?;Ok(next)
                }
            }
        })
    }
    pub fn claim_schedule_due(
        &mut self,
        caller: &HostCaller,
        enabled: bool,
        now: DateTime<Utc>,
        attempt: Uuid,
    ) -> Result<Option<Job>, AgentError> {
        self.ensure_owner(caller)?;
        if !enabled {
            return Ok(None);
        }
        if attempt.is_nil() {
            return Err(AgentError::InvalidInput("invalid scheduler attempt".into()));
        }
        let tx = self.schedule_tx(caller, true)?;
        let used: i64 = tx
            .query_row(
                "SELECT count(*) FROM agent_schedule_attempt WHERE attempt_id=?1",
                params![attempt.to_string()],
                |r| r.get(0),
            )
            .map_err(super::storage)?;
        if used != 0 {
            return Ok(None);
        }
        let (jobs, _) = live(&tx, caller, false)?;
        let Some(id) = next_due(caller, &jobs, true, now).map_err(domain)? else {
            tx.commit().map_err(super::storage)?;
            return Ok(None);
        };
        let old = jobs
            .iter()
            .find(|j| j.id == id)
            .ok_or(AgentError::CheckpointCorrupt)?;
        let next = old
            .claim(caller, old.revision, now, attempt)
            .map_err(domain)?;
        tx.execute("INSERT INTO agent_schedule_attempt(attempt_id,job_id,claimed_revision) VALUES(?1,?2,?3)",params![attempt.to_string(),id.to_string(),rev(next.revision)?]).map_err(super::storage)?;
        persist(&tx, &next, Some(old.revision), "claim")?;
        tx.commit().map_err(super::storage)?;
        Ok(Some(next))
    }
    /// Host must first contain prior worker ownership. Never runs on open.
    pub fn recover_schedules(
        &mut self,
        caller: &HostCaller,
    ) -> Result<RecoverySummary, AgentError> {
        let tx = self.schedule_tx(caller, false)?;
        let (jobs, quarantined) = live(&tx, caller, true)?;
        let mut summary = RecoverySummary {
            paused: 0,
            quarantined,
        };
        for old in jobs {
            let next = old.recover(caller).map_err(domain)?;
            if next.revision != old.revision {
                persist(&tx, &next, Some(old.revision), "recovery")?;
                if next.state == JobState::Paused {
                    summary.paused += 1;
                } else {
                    summary.quarantined += 1;
                }
            }
        }
        tx.commit().map_err(super::storage)?;
        self.scheduler_recovered = true;
        Ok(summary)
    }
}
