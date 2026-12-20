//! Approved ADR-0067 fixed no-effect create/list; no execution or new schema.
use super::*;

const STEPS: u32 = 120;
const GOAL: &str = "OCP Scheduler deterministic reference validation";
// The existing versioned schema guarantees this unique Job-ID index. Force
// keyset order, not a full owner/state sort. DB is single-profile; still filter
// owner before reading payloads. Fetch/materialize <=33 IDs, no scan-count claim.
const FIRST: &str = "SELECT job_id FROM agent_schedule INDEXED BY sqlite_autoindex_agent_schedule_1 WHERE owner_profile_id=?1 ORDER BY job_id LIMIT ?2";
const AFTER: &str = "SELECT job_id FROM agent_schedule INDEXED BY sqlite_autoindex_agent_schedule_1 WHERE owner_profile_id=?1 AND job_id>?2 ORDER BY job_id LIMIT ?3";

/// Host-only validated snapshots. Intentionally NOT Serialize/Deserialize;
/// the authenticated Kernel must project redacted UI metadata separately.
#[derive(Debug)]
pub struct SchedulePage {
    pub jobs: Vec<Job>,
    pub next_cursor: Option<Uuid>,
}

impl EncryptedTaskStore {
    /// Fixed reference spec is chosen here, NEVER from renderer/model JSON.
    /// Kernel must retain/recheck its verified lease around this transaction.
    pub fn create_reference_schedule(
        &mut self,
        caller: &HostCaller,
        due_at: DateTime<Utc>,
        key: &str,
    ) -> Result<Job, AgentError> {
        self.ensure_owner(caller)?;
        key_valid(key)?;
        let request = encode(&("ocp.agent-fixed-reference/1", due_at, STEPS))?;
        let tx = self.schedule_tx(caller, true)?;
        if let Some(j) = replay(&tx, caller, "reference-create", key, &request)? {
            return Ok(j); // Original receipt, NOT current dispatch authority.
        }
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM agent_schedule WHERE owner_profile_id=?1 AND state NOT IN ('completed','cancelled')",
            params![caller.profile_id()], |r| r.get(0),
        ).map_err(super::storage)?;
        if count >= MAX_JOBS as i64 {
            return Err(domain(SchedulerError::Capacity));
        }
        let now = Utc::now();
        let task = AgentTask {
            schema: TASK_SCHEMA.into(),
            task_id: Uuid::now_v7(),
            owner_profile_id: caller.profile_id().into(),
            presentation_character_id: None,
            goal: GOAL.into(),
            status: TaskStatus::Queued,
            revision: 0,
            created_at: now,
            updated_at: now,
        };
        tx.execute(
            "INSERT INTO agent_task(task_id,owner_profile_id,status,revision,snapshot_json) VALUES(?1,?2,'queued',0,?3)",
            params![task.task_id.to_string(),caller.profile_id(),encode(&task)?],
        ).map_err(super::storage)?;
        Self::commit_history(
            &tx,
            &task,
            &TaskHistoryEvent {
                task_id: task.task_id,
                seq: 0,
                from_status: None,
                to_status: TaskStatus::Queued,
                command: "scheduler-reference-create".into(),
                occurred_at: now,
            },
        )?;
        let input = CreateScheduleInput {
            schema: "ocp.agent-schedule-create/1".into(),
            task_id: task.task_id,
            due_at,
            idempotency_key: key.into(),
        };
        let reference = Uuid::new_v4();
        let binding = TaskBinding::for_task(caller, &task, reference, STEPS).map_err(domain)?;
        let job = Job::create(caller, &input, &binding, Uuid::now_v7()).map_err(domain)?;
        tx.execute("INSERT INTO agent_schedule_work(work_ref,task_id,task_revision,owner_profile_id,kind,total_steps) VALUES(?1,?2,0,?3,'deterministic-checkpoint-v1',?4)",params![reference.to_string(),task.task_id.to_string(),caller.profile_id(),STEPS]).map_err(super::storage)?;
        persist(&tx, &job, None, "create")?;
        dedupe(&tx, &job, "reference-create", key, &request)?;
        tx.commit().map_err(super::storage)?;
        Ok(job)
    }

    /// Consistent read only: includes terminal records; no recovery or claims.
    pub fn list_schedules(
        &mut self,
        caller: &HostCaller,
        after: Option<Uuid>,
        limit: u32,
    ) -> Result<SchedulePage, AgentError> {
        self.ensure_owner(caller)?;
        if !(1..=32).contains(&limit)
            || after.is_some_and(|id| {
                id.is_nil()
                    || id.get_version_num() != 7
                    || id.get_variant() != uuid::Variant::RFC4122
            })
        {
            return Err(AgentError::InvalidInput("invalid Scheduler page".into()));
        }
        let tx = self.schedule_tx(caller, false)?;
        let ids = {
            let mut statement = tx
                .prepare(if after.is_some() { AFTER } else { FIRST })
                .map_err(super::storage)?;
            let map = |r: &rusqlite::Row<'_>| r.get::<_, String>(0);
            let rows = match after {
                Some(id) => statement
                    .query_map(params![caller.profile_id(), id.to_string(), limit + 1], map),
                None => statement.query_map(params![caller.profile_id(), limit + 1], map),
            }
            .map_err(super::storage)?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(super::storage)?
        };
        let mut jobs = Vec::with_capacity(ids.len());
        for id in ids {
            let id = Uuid::parse_str(&id).map_err(|_| AgentError::CheckpointCorrupt)?;
            jobs.push(load(&tx, caller, id)?); // Validate lookahead too; no partial success.
        }
        let next_cursor = if jobs.len() > limit as usize {
            jobs.pop();
            jobs.last().map(|j| j.id)
        } else {
            None
        };
        tx.commit().map_err(super::storage)?;
        Ok(SchedulePage { jobs, next_cursor })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reference_keyset_queries_use_existing_job_index_without_temp_sort() {
        // Explicit query-plan-only plaintext fixture; no profile data/key use.
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE agent_schedule(job_id TEXT PRIMARY KEY,owner_profile_id TEXT,state TEXT); CREATE INDEX agent_schedule_owner_state ON agent_schedule(owner_profile_id,state);").unwrap();
        for sql in [FIRST, AFTER] {
            let mut stmt = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let values: Vec<rusqlite::types::Value> = if sql == FIRST {
                vec!["fixture".to_string().into(), 33.into()]
            } else {
                vec![
                    "fixture".to_string().into(),
                    "cursor".to_string().into(),
                    33.into(),
                ]
            };
            let details = stmt
                .query_map(rusqlite::params_from_iter(values), |r| {
                    r.get::<_, String>(3)
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
                .join(" ");
            assert!(
                details.contains("sqlite_autoindex_agent_schedule_1"),
                "{details}"
            );
            assert!(!details.contains("TEMP B-TREE"), "{details}");
        }
    }
}
