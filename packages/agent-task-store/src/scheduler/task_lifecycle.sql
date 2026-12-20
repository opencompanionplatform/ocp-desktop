CREATE TABLE agent_schedule_task (
 job_id TEXT PRIMARY KEY REFERENCES agent_schedule(job_id) ON DELETE CASCADE,
 task_revision INTEGER NOT NULL CHECK(task_revision>=0)
);
CREATE TABLE agent_schedule_task_schema (
 id INTEGER PRIMARY KEY CHECK(id=1), version INTEGER NOT NULL, schema_hash TEXT NOT NULL
);
