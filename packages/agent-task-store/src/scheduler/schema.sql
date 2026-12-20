CREATE TABLE agent_schedule_work (
 work_ref TEXT PRIMARY KEY, task_id TEXT NOT NULL REFERENCES agent_task(task_id) ON DELETE CASCADE,
 task_revision INTEGER NOT NULL CHECK(task_revision>=0), owner_profile_id TEXT NOT NULL,
 kind TEXT NOT NULL CHECK(kind='deterministic-checkpoint-v1'), total_steps INTEGER NOT NULL CHECK(total_steps BETWEEN 1 AND 10000)
);
CREATE TABLE agent_schedule (
 job_id TEXT PRIMARY KEY, task_id TEXT NOT NULL UNIQUE REFERENCES agent_task(task_id) ON DELETE CASCADE,
 owner_profile_id TEXT NOT NULL, state TEXT NOT NULL CHECK(state IN ('scheduled','running','pause-requested','cancel-requested','paused','completed','cancelled','quarantined')),
 revision INTEGER NOT NULL CHECK(revision>=0), snapshot_json TEXT NOT NULL CHECK(length(snapshot_json)<=4096), quarantine_reason TEXT CHECK(quarantine_reason IS NULL OR length(quarantine_reason)<=64)
);
CREATE UNIQUE INDEX agent_schedule_one_active ON agent_schedule(owner_profile_id) WHERE state IN ('running','pause-requested','cancel-requested');
CREATE INDEX agent_schedule_owner_state ON agent_schedule(owner_profile_id,state);
CREATE TABLE agent_schedule_checkpoint (
 job_id TEXT PRIMARY KEY REFERENCES agent_schedule(job_id) ON DELETE CASCADE,
 version INTEGER NOT NULL CHECK(version=1), revision INTEGER NOT NULL CHECK(revision>=0), payload_json TEXT NOT NULL CHECK(length(payload_json)<=4096)
);
CREATE TABLE agent_schedule_event (
 job_id TEXT NOT NULL REFERENCES agent_schedule(job_id) ON DELETE CASCADE, revision INTEGER NOT NULL CHECK(revision>=0),
 kind TEXT NOT NULL CHECK(length(kind)<=32), state TEXT NOT NULL, completed_steps INTEGER,
 PRIMARY KEY(job_id,revision)
);
CREATE TABLE agent_schedule_dedupe (
 owner_profile_id TEXT NOT NULL, kind TEXT NOT NULL, idempotency_key TEXT NOT NULL CHECK(length(idempotency_key)<=128),
 job_id TEXT NOT NULL REFERENCES agent_schedule(job_id) ON DELETE CASCADE,
 request_json TEXT NOT NULL CHECK(length(request_json)<=4096), response_json TEXT NOT NULL CHECK(length(response_json)<=4096),
 PRIMARY KEY(owner_profile_id,kind,idempotency_key)
);
CREATE TABLE agent_schedule_attempt (
 attempt_id TEXT PRIMARY KEY, job_id TEXT NOT NULL REFERENCES agent_schedule(job_id) ON DELETE CASCADE,
 claimed_revision INTEGER NOT NULL CHECK(claimed_revision>=0)
);
CREATE UNIQUE INDEX agent_schedule_attempt_revision ON agent_schedule_attempt(job_id,claimed_revision);
CREATE TABLE agent_schedule_result (
 result_ref TEXT PRIMARY KEY, job_id TEXT NOT NULL UNIQUE REFERENCES agent_schedule(job_id) ON DELETE CASCADE,
 attempt_id TEXT NOT NULL UNIQUE REFERENCES agent_schedule_attempt(attempt_id), payload_json TEXT NOT NULL CHECK(length(payload_json)<=4096)
);
CREATE TABLE agent_schedule_schema (id INTEGER PRIMARY KEY CHECK(id=1), version INTEGER NOT NULL, schema_hash TEXT NOT NULL);
