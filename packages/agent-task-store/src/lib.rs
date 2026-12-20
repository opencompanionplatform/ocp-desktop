//! SQLCipher-only Agent Task repository (Sprint 1.1B).
//!
//! No unencrypted production profile path. Key custody is separately owned
//! by OS keystore (not ocp-memory). No agent tasks are executed on open/restart.
#![forbid(unsafe_code)]
mod key;
pub mod lifecycle;
#[cfg(all(test, feature = "scheduler-experimental"))]
mod physical_read_only_audit;
#[cfg(feature = "scheduler-experimental")]
mod scheduler;
pub use key::{InMemoryTaskKeyStore, OsTaskKeyStore, TaskKey, TaskKeyStore, TASK_KEY_SERVICE};
#[cfg(feature = "scheduler-experimental")]
pub use scheduler::{RecoverySummary, ScheduleEvent, SchedulePage, WorkerCommit, WorkerUpdate};

use chrono::Utc;
use ocp_agent_runtime::{
    AgentCommand, AgentError, AgentTask, HostCaller, TaskHistoryEvent, TaskRepository, TaskStatus,
    TASK_SCHEMA,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use uuid::Uuid;

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS agent_task (
  task_id TEXT PRIMARY KEY, owner_profile_id TEXT NOT NULL,
  status TEXT NOT NULL, revision INTEGER NOT NULL,
  snapshot_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_agent_owner_status ON agent_task(owner_profile_id,status);
CREATE TABLE IF NOT EXISTS agent_task_event (
  task_id TEXT NOT NULL REFERENCES agent_task(task_id) ON DELETE CASCADE,
  seq INTEGER NOT NULL, event_json TEXT NOT NULL, PRIMARY KEY(task_id,seq)
);
CREATE TABLE IF NOT EXISTS agent_task_checkpoint (
  task_id TEXT PRIMARY KEY REFERENCES agent_task(task_id) ON DELETE CASCADE,
  version INTEGER NOT NULL, revision INTEGER NOT NULL, payload_json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS agent_task_result (
  task_id TEXT PRIMARY KEY REFERENCES agent_task(task_id) ON DELETE CASCADE,
  owner_profile_id TEXT NOT NULL, completed_revision INTEGER NOT NULL,
  request_key TEXT NOT NULL, payload_json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS agent_task_command_dedupe (
  owner_profile_id TEXT NOT NULL, command_kind TEXT NOT NULL, idempotency_key TEXT NOT NULL,
  request_json TEXT NOT NULL, response_json TEXT NOT NULL,
  PRIMARY KEY(owner_profile_id, command_kind, idempotency_key)
);
CREATE TABLE IF NOT EXISTS agent_task_metadata (id INTEGER PRIMARY KEY CHECK(id=1), owner_profile_id TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS agent_task_schema_version (id INTEGER PRIMARY KEY CHECK(id=1), major INTEGER NOT NULL, minor INTEGER NOT NULL);
"#;

fn storage(error: rusqlite::Error) -> AgentError {
    AgentError::Backend(format!("encrypted task store unavailable: {error}"))
}
fn encode<T: serde::Serialize>(value: &T) -> Result<String, AgentError> {
    serde_json::to_string(value).map_err(|_| AgentError::Backend("serialization error".into()))
}
fn decode<T: serde::de::DeserializeOwned>(value: &str) -> Result<T, AgentError> {
    serde_json::from_str(value).map_err(|_| AgentError::CheckpointCorrupt)
}
fn bounded(value: &str, max: usize) -> Result<String, AgentError> {
    let value = value.trim();
    if value.is_empty() || value.len() > max || value.chars().any(char::is_control) {
        return Err(AgentError::InvalidInput(
            "invalid or oversized input".to_owned(),
        ));
    }
    Ok(value.to_owned())
}

type StoredCheckpointRow = (
    String,
    String,
    i64,
    Option<i64>,
    Option<String>,
    Option<i64>,
);

/// Versioned, bounded output persisted only in the profile's SQLCipher DB.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentTaskResult {
    pub schema: String,
    pub skill_id: String,
    pub skill_version: String,
    pub source_sha256: String,
    pub output: Value,
}

fn validate_result(value: &AgentTaskResult) -> Result<String, AgentError> {
    if value.schema != "ocp.agent-result/1"
        || value.skill_id.is_empty()
        || value.skill_id.len() > 128
        || !value
            .skill_id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        || value.skill_version.is_empty()
        || value.skill_version.len() > 80
        || !value
            .skill_version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
        || value.source_sha256.len() != 64
        || !value
            .source_sha256
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(AgentError::InvalidInput(
            "invalid Agent Task result provenance".into(),
        ));
    }
    let payload = encode(value)?;
    if payload.len() > 64 * 1024 {
        return Err(AgentError::InvalidInput(
            "Agent Task result too large".into(),
        ));
    }
    Ok(payload)
}

pub struct EncryptedTaskStore {
    conn: Connection,
    profile: String,
    #[cfg(feature = "scheduler-experimental")]
    scheduler_recovered: bool,
}
impl EncryptedTaskStore {
    /// Use only for tests or already-authenticated trusted key custody.
    /// Production callers must prefer open_profile with OsTaskKeyStore.
    pub fn open_encrypted(path: &Path, profile: &str, key: &TaskKey) -> Result<Self, AgentError> {
        let profile = bounded(profile, 160)?;
        let conn = Connection::open(path).map_err(storage)?;
        // Key must be the *first* operation touching database pages.
        conn.execute_batch(&format!("PRAGMA key = \"x'{}'\";", key.to_hex()))
            .map_err(storage)?;
        conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |_| Ok(()))
            .map_err(|_| {
                AgentError::Backend("wrong SQLCipher key or nonencrypted database".into())
            })?;
        conn.busy_timeout(std::time::Duration::from_millis(3000))
            .map_err(storage)?;
        conn.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; PRAGMA secure_delete=ON;",
        )
        .map_err(storage)?;
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(storage)?;
        if version != 0 && version != 1 {
            return Err(AgentError::Backend(
                "unsupported Agent Task DB schema major".into(),
            ));
        }
        if version == 0 {
            let empty: i64 = conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                [], |row| row.get(0)
            ).map_err(storage)?;
            if empty != 0 {
                return Err(AgentError::Backend(
                    "unexpected schema without version".into(),
                ));
            }
            conn.execute_batch(SCHEMA_SQL).map_err(storage)?;
            conn.execute(
                "INSERT INTO agent_task_metadata(id,owner_profile_id) VALUES(1,?1)",
                params![profile],
            )
            .map_err(storage)?;
            conn.execute(
                "INSERT INTO agent_task_schema_version(id,major,minor) VALUES(1,1,1)",
                [],
            )
            .map_err(storage)?;
            conn.execute_batch("PRAGMA user_version=1;")
                .map_err(storage)?;
        }
        let stored: String = conn
            .query_row(
                "SELECT owner_profile_id FROM agent_task_metadata WHERE id=1",
                [],
                |row| row.get(0),
            )
            .map_err(storage)?;
        let (schema_major, schema_minor): (i64, i64) = conn
            .query_row(
                "SELECT major,minor FROM agent_task_schema_version WHERE id=1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(storage)?;
        let max_minor = if cfg!(feature = "scheduler-experimental") {
            3
        } else {
            1
        };
        if schema_major != 1 || !(0..=max_minor).contains(&schema_minor) {
            return Err(AgentError::Backend("unknown Task DB schema version".into()));
        }
        if schema_minor == 0 {
            // Existing v1.0 profiles migrate within the *encrypted* database
            // in one transaction, preserving Task snapshots/events/keys.
            // No plaintext export, second DB or automatic Task execution.
            conn.execute_batch(
                "BEGIN IMMEDIATE;
                 CREATE TABLE IF NOT EXISTS agent_task_result (
                   task_id TEXT PRIMARY KEY REFERENCES agent_task(task_id) ON DELETE CASCADE,
                   owner_profile_id TEXT NOT NULL, completed_revision INTEGER NOT NULL,
                   request_key TEXT NOT NULL, payload_json TEXT NOT NULL
                 );
                 UPDATE agent_task_schema_version SET minor=1 WHERE id=1 AND major=1 AND minor=0;
                 COMMIT;",
            )
            .map_err(storage)?;
        }
        if stored != profile {
            return Err(AgentError::Backend(
                "encrypted Task DB belongs to a different profile".into(),
            ));
        }
        #[cfg(feature = "scheduler-experimental")]
        if schema_minor >= 2 {
            scheduler::verify_schema(&conn)?;
        }
        Ok(Self {
            conn,
            profile,
            #[cfg(feature = "scheduler-experimental")]
            scheduler_recovered: false,
        })
    }

    /// Fail closed when a pre-existing DB lost its key. Never recreate an
    /// empty profile database over an existing one.
    pub fn open_profile(
        path: &Path,
        profile: &str,
        keys: &mut dyn TaskKeyStore,
    ) -> Result<Self, AgentError> {
        let profile = bounded(profile, 160)?;
        let key = match keys.load(&profile)? {
            Some(key) => {
                if !path.is_file() {
                    return Err(AgentError::Backend(
                        "profile DB missing but task key exists".into(),
                    ));
                }
                key
            }
            None => {
                if path.exists() {
                    return Err(AgentError::Backend(
                        "task DB exists but keystore key missing".into(),
                    ));
                }
                let key = TaskKey::generate()?;
                keys.store(&profile, &key)?;
                key
            }
        };
        Self::open_encrypted(path, &profile, &key)
    }

    /// S7 experimental: store only bounded delegation references in the existing
    /// encrypted per-principal SQLCipher Task DB; never create plaintext files.
    #[cfg(feature = "delegation-experimental")]
    pub fn save_delegation_snapshot(
        &mut self,
        caller: &HostCaller,
        parent_task_id: Uuid,
        bytes: &[u8],
    ) -> Result<(), AgentError> {
        self.ensure_owner(caller)?;
        if parent_task_id.is_nil() || bytes.is_empty() || bytes.len() > 1024 * 1024 {
            return Err(AgentError::InvalidInput(
                "invalid delegation snapshot".into(),
            ));
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS agent_delegation_checkpoint (
            parent_task_id TEXT PRIMARY KEY,
            owner_profile_id TEXT NOT NULL,
            snapshot BLOB NOT NULL
        );",
        )
        .map_err(storage)?;
        let owned: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM agent_task WHERE task_id=?1 AND owner_profile_id=?2",
                params![parent_task_id.to_string(), caller.profile_id()],
                |row| row.get(0),
            )
            .map_err(storage)?;
        if owned != 1 {
            return Err(AgentError::NotFound);
        }
        let changed = tx
            .execute(
                "INSERT INTO agent_delegation_checkpoint(parent_task_id,owner_profile_id,snapshot)
             VALUES(?1,?2,?3)
             ON CONFLICT(parent_task_id) DO UPDATE SET snapshot=excluded.snapshot
             WHERE owner_profile_id=excluded.owner_profile_id",
                params![parent_task_id.to_string(), caller.profile_id(), bytes],
            )
            .map_err(storage)?;
        if changed != 1 {
            return Err(AgentError::NotFound);
        }
        tx.commit().map_err(storage)?;
        Ok(())
    }

    #[cfg(feature = "delegation-experimental")]
    pub fn load_delegation_snapshot(
        &self,
        caller: &HostCaller,
        parent_task_id: Uuid,
    ) -> Result<Option<Vec<u8>>, AgentError> {
        self.ensure_owner(caller)?;
        if parent_task_id.is_nil() {
            return Err(AgentError::NotFound);
        }
        // A missing optional table means that this task has no delegation yet.
        let exists: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='agent_delegation_checkpoint'",
            [], |row| row.get(0),
        ).map_err(storage)?;
        if exists == 0 {
            return Ok(None);
        }
        let snapshot: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT d.snapshot FROM agent_delegation_checkpoint d
             JOIN agent_task t ON d.parent_task_id=t.task_id
             WHERE d.parent_task_id=?1 AND d.owner_profile_id=?2 AND t.owner_profile_id=?2",
                params![parent_task_id.to_string(), caller.profile_id()],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage)?;
        if snapshot
            .as_ref()
            .is_some_and(|bytes| bytes.is_empty() || bytes.len() > 1024 * 1024)
        {
            return Err(AgentError::CheckpointCorrupt);
        }
        Ok(snapshot)
    }

    #[cfg(feature = "delegation-experimental")]
    pub fn save_delegation_result(
        &mut self,
        caller: &HostCaller,
        parent_task_id: Uuid,
        child_id: Uuid,
        payload: &[u8],
    ) -> Result<(), AgentError> {
        self.ensure_owner(caller)?;
        if parent_task_id.is_nil()
            || child_id.is_nil()
            || parent_task_id == child_id
            || payload.is_empty()
            || payload.len() > 64 * 1024
        {
            return Err(AgentError::InvalidInput("invalid delegated result".into()));
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS agent_delegation_result (
            parent_task_id TEXT NOT NULL,
            child_id TEXT NOT NULL,
            owner_profile_id TEXT NOT NULL,
            payload BLOB NOT NULL,
            PRIMARY KEY(parent_task_id, child_id)
        );",
        )
        .map_err(storage)?;
        let owned: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM agent_task WHERE task_id=?1 AND owner_profile_id=?2",
                params![parent_task_id.to_string(), caller.profile_id()],
                |row| row.get(0),
            )
            .map_err(storage)?;
        if owned != 1 {
            return Err(AgentError::NotFound);
        }
        let inserted = tx
            .execute(
                "INSERT OR IGNORE INTO agent_delegation_result
             (parent_task_id,child_id,owner_profile_id,payload)
             VALUES(?1,?2,?3,?4)",
                params![
                    parent_task_id.to_string(),
                    child_id.to_string(),
                    caller.profile_id(),
                    payload
                ],
            )
            .map_err(storage)?;
        if inserted != 1 {
            return Err(AgentError::IdempotencyConflict);
        }
        tx.commit().map_err(storage)?;
        Ok(())
    }

    /// Persist a completed child and its graph checkpoint in ONE SQLCipher
    /// transaction. A crash cannot leave an orphaned result or a completed
    /// graph with no result. Once inserted, the child ID cannot be reused.
    #[cfg(feature = "delegation-experimental")]
    pub fn commit_delegation_completion(
        &mut self,
        caller: &HostCaller,
        parent_task_id: Uuid,
        child_id: Uuid,
        snapshot: &[u8],
        payload: &[u8],
    ) -> Result<(), AgentError> {
        self.ensure_owner(caller)?;
        if parent_task_id.is_nil()
            || child_id.is_nil()
            || parent_task_id == child_id
            || snapshot.is_empty()
            || snapshot.len() > 1024 * 1024
            || payload.is_empty()
            || payload.len() > 64 * 1024
        {
            return Err(AgentError::InvalidInput(
                "invalid delegation completion".into(),
            ));
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS agent_delegation_checkpoint (
                parent_task_id TEXT PRIMARY KEY,
                owner_profile_id TEXT NOT NULL,
                snapshot BLOB NOT NULL
             );
             CREATE TABLE IF NOT EXISTS agent_delegation_result (
                parent_task_id TEXT NOT NULL,
                child_id TEXT NOT NULL,
                owner_profile_id TEXT NOT NULL,
                payload BLOB NOT NULL,
                PRIMARY KEY(parent_task_id, child_id)
             );",
        )
        .map_err(storage)?;
        let owned: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM agent_task WHERE task_id=?1 AND owner_profile_id=?2",
                params![parent_task_id.to_string(), caller.profile_id()],
                |row| row.get(0),
            )
            .map_err(storage)?;
        if owned != 1 {
            return Err(AgentError::NotFound);
        }
        let inserted = tx
            .execute(
                "INSERT OR IGNORE INTO agent_delegation_result
             (parent_task_id,child_id,owner_profile_id,payload)
             VALUES(?1,?2,?3,?4)",
                params![
                    parent_task_id.to_string(),
                    child_id.to_string(),
                    caller.profile_id(),
                    payload
                ],
            )
            .map_err(storage)?;
        if inserted != 1 {
            return Err(AgentError::IdempotencyConflict);
        }
        let changed = tx
            .execute(
                "INSERT INTO agent_delegation_checkpoint(parent_task_id,owner_profile_id,snapshot)
             VALUES(?1,?2,?3)
             ON CONFLICT(parent_task_id) DO UPDATE SET snapshot=excluded.snapshot
             WHERE owner_profile_id=excluded.owner_profile_id",
                params![parent_task_id.to_string(), caller.profile_id(), snapshot],
            )
            .map_err(storage)?;
        if changed != 1 {
            return Err(AgentError::NotFound);
        }
        tx.commit().map_err(storage)?;
        Ok(())
    }

    #[cfg(feature = "delegation-experimental")]
    pub fn load_delegation_result(
        &self,
        caller: &HostCaller,
        parent_task_id: Uuid,
        child_id: Uuid,
    ) -> Result<Option<Vec<u8>>, AgentError> {
        self.ensure_owner(caller)?;
        if parent_task_id.is_nil() || child_id.is_nil() {
            return Err(AgentError::NotFound);
        }
        let exists: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='agent_delegation_result'",
            [], |row| row.get(0),
        ).map_err(storage)?;
        if exists == 0 {
            return Ok(None);
        }
        let payload: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT r.payload FROM agent_delegation_result r
             JOIN agent_task t ON r.parent_task_id=t.task_id
             WHERE r.parent_task_id=?1 AND r.child_id=?2
               AND r.owner_profile_id=?3 AND t.owner_profile_id=?3",
                params![
                    parent_task_id.to_string(),
                    child_id.to_string(),
                    caller.profile_id()
                ],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage)?;
        if payload
            .as_ref()
            .is_some_and(|bytes| bytes.is_empty() || bytes.len() > 64 * 1024)
        {
            return Err(AgentError::CheckpointCorrupt);
        }
        Ok(payload)
    }

    fn ensure_owner(&self, caller: &HostCaller) -> Result<(), AgentError> {
        if caller.profile_id() != self.profile {
            Err(AgentError::NotFound)
        } else {
            Ok(())
        }
    }

    fn get_from(conn: &Connection, owner: &str, id: Uuid) -> Result<AgentTask, AgentError> {
        let raw: Option<StoredCheckpointRow> = conn.query_row(
            "SELECT t.owner_profile_id,t.snapshot_json,t.revision,c.version,c.payload_json,c.revision
             FROM agent_task t LEFT JOIN agent_task_checkpoint c ON c.task_id=t.task_id
             WHERE t.task_id=?1 AND t.owner_profile_id=?2",
            params![id.to_string(),owner],
            |row| Ok((
                row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?
            ))
        ).optional().map_err(storage)?;
        let (
            stored_owner,
            raw_snapshot,
            revision,
            checkpoint_version,
            checkpoint,
            checkpoint_revision,
        ) = raw.ok_or(AgentError::NotFound)?;
        if checkpoint_version != Some(1)
            || Some(revision) != checkpoint_revision
            || Some(&raw_snapshot) != checkpoint.as_ref()
        {
            return Err(AgentError::CheckpointCorrupt);
        }
        let snapshot: AgentTask = decode(&raw_snapshot)?;
        if snapshot.task_id != id
            || snapshot.schema != TASK_SCHEMA
            || snapshot.owner_profile_id != owner
            || stored_owner != owner
            || i64::try_from(snapshot.revision).ok() != Some(revision)
        {
            return Err(AgentError::CheckpointCorrupt);
        }
        Ok(snapshot)
    }

    fn lookup_dedupe(
        conn: &Connection,
        owner: &str,
        kind: &str,
        key: &str,
        fingerprint: &str,
    ) -> Result<Option<AgentTask>, AgentError> {
        let row: Option<(String, String)> = conn
            .query_row(
                "SELECT request_json,response_json FROM agent_task_command_dedupe
             WHERE owner_profile_id=?1 AND command_kind=?2 AND idempotency_key=?3",
                params![owner, kind, key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(storage)?;
        match row {
            None => Ok(None),
            Some((stored, reply)) if stored == fingerprint => Ok(Some(decode(&reply)?)),
            Some(_) => Err(AgentError::IdempotencyConflict),
        }
    }

    fn commit_history(
        conn: &Connection,
        task: &AgentTask,
        event: &TaskHistoryEvent,
    ) -> Result<(), AgentError> {
        let encoded = encode(task)?;
        conn.execute(
            "INSERT INTO agent_task_event(task_id,seq,event_json) VALUES(?1,?2,?3)",
            params![
                task.task_id.to_string(),
                task.revision as i64,
                encode(event)?
            ],
        )
        .map_err(storage)?;
        conn.execute(
            "INSERT INTO agent_task_checkpoint(task_id,version,revision,payload_json)
             VALUES(?1,1,?2,?3)
             ON CONFLICT(task_id) DO UPDATE SET revision=excluded.revision,payload_json=excluded.payload_json",
            params![task.task_id.to_string(),task.revision as i64,encoded]
        ).map_err(storage)?;
        Ok(())
    }

    /// Trusted-host commit of structured, explicitly selected Skill output.
    ///
    /// Atomic Task Completed snapshot + history + encrypted result. This is
    /// NOT an IPC endpoint: production MUST hold the authenticated Task lease
    /// and check cancellation before calling this function. The caller and
    /// per-source SHA256 must match the Task created for the same notes.
    pub fn complete_with_result(
        &mut self,
        caller: &HostCaller,
        id: Uuid,
        expected_revision: u64,
        idempotency_key: &str,
        result: &AgentTaskResult,
    ) -> Result<AgentTask, AgentError> {
        self.ensure_owner(caller)?;
        let key = bounded(idempotency_key, 128)?;
        let encoded = validate_result(result)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let old = Self::get_from(&tx, &self.profile, id)?;
        #[cfg(feature = "scheduler-experimental")]
        scheduler::task_lifecycle::deny_bound(&tx, id)?;
        let prior: Option<(String, String)> = tx
            .query_row(
                "SELECT request_key,payload_json FROM agent_task_result
             WHERE task_id=?1 AND owner_profile_id=?2",
                params![id.to_string(), self.profile],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(storage)?;
        if let Some((stored_key, stored_value)) = prior {
            if old.status == TaskStatus::Completed
                && stored_key == key
                && stored_value == encoded
                && Some(old.revision) == expected_revision.checked_add(1)
            {
                return Ok(old); // durable, exact idempotent retry
            }
            return Err(AgentError::IdempotencyConflict);
        }
        if old.revision != expected_revision {
            return Err(AgentError::RevisionConflict);
        }
        if !matches!(old.status, TaskStatus::Planning | TaskStatus::Running) {
            return Err(AgentError::InvalidTransition);
        }
        if !old
            .goal
            .ends_with(&format!("source sha256={}", result.source_sha256))
        {
            return Err(AgentError::InvalidInput(
                "result input does not match Task source".into(),
            ));
        }
        let mut done = old.clone();
        done.status = TaskStatus::Completed;
        done.revision = done
            .revision
            .checked_add(1)
            .ok_or_else(|| AgentError::Backend("task revision overflow".into()))?;
        done.updated_at = Utc::now();
        let affected = tx
            .execute(
                "UPDATE agent_task SET status='completed',revision=?2,snapshot_json=?3
             WHERE task_id=?1 AND owner_profile_id=?4 AND revision=?5",
                params![
                    id.to_string(),
                    done.revision as i64,
                    encode(&done)?,
                    self.profile,
                    old.revision as i64
                ],
            )
            .map_err(storage)?;
        if affected != 1 {
            return Err(AgentError::RevisionConflict);
        }
        tx.execute(
            "INSERT INTO agent_task_result(
                task_id,owner_profile_id,completed_revision,request_key,payload_json
             ) VALUES(?1,?2,?3,?4,?5)",
            params![
                id.to_string(),
                self.profile,
                done.revision as i64,
                key,
                encoded
            ],
        )
        .map_err(storage)?;
        Self::commit_history(
            &tx,
            &done,
            &TaskHistoryEvent {
                task_id: id,
                seq: done.revision,
                from_status: Some(old.status),
                to_status: TaskStatus::Completed,
                command: "complete-result".into(),
                occurred_at: done.updated_at,
            },
        )?;
        tx.commit().map_err(storage)?;
        Ok(done)
    }

    /// Result is owner-checked, checkpoint-checked and never visible before
    /// Completed; arbitrary Skill IDs/Task IDs from wire grant no reads.
    pub fn get_result(
        &self,
        caller: &HostCaller,
        id: Uuid,
    ) -> Result<Option<AgentTaskResult>, AgentError> {
        self.ensure_owner(caller)?;
        let task = Self::get_from(&self.conn, &self.profile, id)?;
        let row: Option<(i64, String)> = self
            .conn
            .query_row(
                "SELECT completed_revision,payload_json FROM agent_task_result
             WHERE task_id=?1 AND owner_profile_id=?2",
                params![id.to_string(), self.profile],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(storage)?;
        match row {
            None => Ok(None),
            Some((rev, encoded))
                if task.status == TaskStatus::Completed
                    && i64::try_from(task.revision).ok() == Some(rev) =>
            {
                let value: AgentTaskResult = decode(&encoded)?;
                validate_result(&value).map_err(|_| AgentError::CheckpointCorrupt)?;
                if !task
                    .goal
                    .ends_with(&format!("source sha256={}", value.source_sha256))
                {
                    return Err(AgentError::CheckpointCorrupt);
                }
                Ok(Some(value))
            }
            _ => Err(AgentError::CheckpointCorrupt),
        }
    }

    /// Reconcile in-flight task states to PAUSED without dispatching any
    /// external action or trusting an in-flight tool response.
    /// A corrupt checkpoint is left untouched so unrelated tasks can recover.
    pub fn recover_interrupted(&mut self) -> Result<usize, AgentError> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT task_id FROM agent_task WHERE owner_profile_id=?1 AND status
             IN ('planning','running','waiting-tool','waiting-model','waiting-approval')",
            )
            .map_err(storage)?;
        let ids = statement
            .query_map(params![self.profile], |row| row.get::<_, String>(0))
            .map_err(storage)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage)?;
        drop(statement);
        let mut recovered = 0;
        for text in ids {
            let Ok(id) = Uuid::parse_str(&text) else {
                continue;
            };
            let Ok(mut task) = Self::get_from(&self.conn, &self.profile, id) else {
                continue;
            };
            let before = task.status;
            task.status = TaskStatus::Paused;
            task.revision = task
                .revision
                .checked_add(1)
                .ok_or_else(|| AgentError::Backend("task revision overflow".into()))?;
            task.updated_at = Utc::now();
            let ev = TaskHistoryEvent {
                task_id: id,
                seq: task.revision,
                from_status: Some(before),
                to_status: TaskStatus::Paused,
                command: "recovery-paused".into(),
                occurred_at: task.updated_at,
            };
            let tx = self
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            #[cfg(feature = "scheduler-experimental")]
            if scheduler::task_lifecycle::is_bound(&tx, id)? {
                continue;
            }
            tx.execute(
                "UPDATE agent_task SET status='paused',revision=?2,snapshot_json=?3
                    WHERE task_id=?1 AND revision=?4",
                params![
                    id.to_string(),
                    task.revision as i64,
                    encode(&task)?,
                    (task.revision - 1) as i64
                ],
            )
            .map_err(storage)?;
            Self::commit_history(&tx, &task, &ev)?;
            tx.commit().map_err(storage)?;
            recovered += 1;
        }
        Ok(recovered)
    }

    #[cfg(feature = "test-utils")]
    pub fn downgrade_schema_minor_for_test(&mut self) -> Result<(), AgentError> {
        // Disposable fixture only: mimic an existing v1.0 encrypted Task DB.
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        tx.execute_batch("DROP TABLE agent_task_result;")
            .map_err(storage)?;
        tx.execute(
            "UPDATE agent_task_schema_version SET minor=0 WHERE major=1 AND id=1",
            [],
        )
        .map_err(storage)?;
        tx.commit().map_err(storage)?;
        Ok(())
    }

    #[cfg(feature = "test-utils")]
    pub fn set_schema_major_for_test(&mut self, major: i64) -> Result<(), AgentError> {
        self.conn
            .execute(
                "UPDATE agent_task_schema_version SET major=?1 WHERE id=1",
                params![major],
            )
            .map_err(storage)?;
        Ok(())
    }

    #[cfg(feature = "test-utils")]
    pub fn corrupt_checkpoint_for_test(&mut self, id: Uuid) -> Result<(), AgentError> {
        self.conn.execute(
            "UPDATE agent_task_checkpoint SET payload_json='INVALID TEST CHECKPOINT' WHERE task_id=?1",
            params![id.to_string()]
        ).map_err(storage)?;
        Ok(())
    }
}
impl TaskRepository for EncryptedTaskStore {
    fn create(
        &mut self,
        caller: &HostCaller,
        goal: &str,
        character: Option<&str>,
        key: &str,
    ) -> Result<AgentTask, AgentError> {
        self.ensure_owner(caller)?;
        let goal = bounded(goal, 8192)?;
        let character = character.map(|v| bounded(v, 160)).transpose()?;
        let key = bounded(key, 128)?;
        let fingerprint = serde_json::json!({"goal":goal,"character":character}).to_string();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        if let Some(response) =
            Self::lookup_dedupe(&tx, &self.profile, "create", &key, &fingerprint)?
        {
            return Ok(response);
        }
        let now = Utc::now();
        let task = AgentTask {
            schema: TASK_SCHEMA.into(),
            task_id: Uuid::now_v7(),
            owner_profile_id: self.profile.clone(),
            presentation_character_id: character,
            goal,
            status: TaskStatus::Queued,
            revision: 0,
            created_at: now,
            updated_at: now,
        };
        tx.execute(
            "INSERT INTO agent_task(task_id,owner_profile_id,status,revision,snapshot_json)
             VALUES(?1,?2,'queued',0,?3)",
            params![task.task_id.to_string(), self.profile, encode(&task)?],
        )
        .map_err(storage)?;
        Self::commit_history(
            &tx,
            &task,
            &TaskHistoryEvent {
                task_id: task.task_id,
                seq: 0,
                from_status: None,
                to_status: TaskStatus::Queued,
                command: "create".into(),
                occurred_at: now,
            },
        )?;
        tx.execute(
            "INSERT INTO agent_task_command_dedupe(owner_profile_id,command_kind,idempotency_key,request_json,response_json)
             VALUES(?1,'create',?2,?3,?4)",
            params![self.profile,key,fingerprint,encode(&task)?]
        ).map_err(storage)?;
        tx.commit().map_err(storage)?;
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
        self.ensure_owner(caller)?;
        let key = bounded(key, 128)?;
        let fingerprint =
            serde_json::json!({"taskId":id,"expectedRevision":expected_revision}).to_string();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let old = Self::get_from(&tx, &self.profile, id)?;
        #[cfg(feature = "scheduler-experimental")]
        scheduler::task_lifecycle::deny_bound(&tx, id)?;
        if let Some(response) =
            Self::lookup_dedupe(&tx, &self.profile, command.as_key(), &key, &fingerprint)?
        {
            return Ok(response);
        }
        if old.revision != expected_revision {
            return Err(AgentError::RevisionConflict);
        }
        let target = command.target(old.status)?;
        let mut task = old.clone();
        task.revision = task
            .revision
            .checked_add(1)
            .ok_or_else(|| AgentError::Backend("task revision overflow".into()))?;
        task.status = target;
        task.updated_at = Utc::now();
        let count=tx.execute(
            "UPDATE agent_task SET status=?1,revision=?2,snapshot_json=?3 WHERE task_id=?4 AND revision=?5",
            params![format!("{target:?}").to_ascii_lowercase().replace("waitingtool","waiting-tool")
                .replace("waitingmodel","waiting-model").replace("waitingapproval","waiting-approval"),
                task.revision as i64,encode(&task)?,id.to_string(),old.revision as i64]
        ).map_err(storage)?;
        if count != 1 {
            return Err(AgentError::RevisionConflict);
        }
        Self::commit_history(
            &tx,
            &task,
            &TaskHistoryEvent {
                task_id: id,
                seq: task.revision,
                from_status: Some(old.status),
                to_status: target,
                command: command.as_key().into(),
                occurred_at: task.updated_at,
            },
        )?;
        tx.execute(
            "INSERT INTO agent_task_command_dedupe(owner_profile_id,command_kind,idempotency_key,request_json,response_json)
             VALUES(?1,?2,?3,?4,?5)",
            params![self.profile,command.as_key(),key,fingerprint,encode(&task)?]
        ).map_err(storage)?;
        tx.commit().map_err(storage)?;
        Ok(task)
    }

    fn get(&self, caller: &HostCaller, id: Uuid) -> Result<AgentTask, AgentError> {
        self.ensure_owner(caller)?;
        Self::get_from(&self.conn, &self.profile, id)
    }

    fn history(&self, caller: &HostCaller, id: Uuid) -> Result<Vec<TaskHistoryEvent>, AgentError> {
        self.get(caller, id)?;
        let mut stmt=self.conn.prepare(
            "SELECT event_json FROM agent_task_event WHERE task_id=?1 ORDER BY seq ASC LIMIT 1024"
        ).map_err(storage)?;
        let values = stmt
            .query_map(params![id.to_string()], |row| row.get::<_, String>(0))
            .map_err(storage)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage)?;
        values.into_iter().map(|raw| decode(&raw)).collect()
    }
}
