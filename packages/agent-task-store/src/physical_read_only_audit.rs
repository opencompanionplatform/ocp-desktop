//! Explicitly-invoked, read-only forensic audit for a current-user QA store.
//!
//! This module is test-only. It never creates a profile, stores/revokes a key,
//! starts a worker, or exposes key material. Production code has no entry point
//! to this probe.

use crate::{OsTaskKeyStore, TaskKeyStore};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::path::PathBuf;

fn count(connection: &Connection, sql: &str) -> i64 {
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}

#[test]
#[ignore = "requires an explicit current-user QA DB path"]
fn qa_scheduler_result_store_is_single_and_replay_safe() {
    let path = PathBuf::from(
        std::env::var_os("OCP_QA_SCHEDULER_DB")
            .expect("OCP_QA_SCHEDULER_DB must identify the existing QA database"),
    );
    assert!(
        path.is_absolute() && path.is_file(),
        "existing absolute QA DB required"
    );
    let owner = path
        .file_stem()
        .and_then(|value| value.to_str())
        .expect("QA DB filename must be the canonical profile identifier");
    uuid::Uuid::parse_str(owner).expect("QA DB filename must be a UUID");
    // The Kernel's existing internal mapping is the key owner. This value is
    // derived only from the already-bound DB filename, never caller JSON.
    let profile = format!("ocp-cloud-{owner}");

    let key = OsTaskKeyStore
        .load(&profile)
        .expect("current-user task keystore read failed")
        .expect("current-user task key missing");
    let connection = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("read-only QA DB open failed");
    // SQLCipher keying is the first page-touching operation. Never print it.
    connection
        .execute_batch(&format!("PRAGMA key = \"x'{}'\";", key.to_hex()))
        .expect("SQLCipher key setup failed");
    connection
        .execute_batch("PRAGMA query_only=ON;")
        .expect("read-only query guard failed");
    connection
        .query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))
        .expect("wrong key or unreadable encrypted QA DB");
    assert_eq!(count(&connection, "PRAGMA query_only"), 1);

    let completed = count(
        &connection,
        "SELECT count(*) FROM agent_schedule WHERE state='completed'",
    );
    let cancelled = count(
        &connection,
        "SELECT count(*) FROM agent_schedule WHERE state='cancelled'",
    );
    let results = count(&connection, "SELECT count(*) FROM agent_schedule_result");
    let completed_without_result = count(
        &connection,
        "SELECT count(*) FROM agent_schedule s LEFT JOIN agent_schedule_result r ON r.job_id=s.job_id WHERE s.state='completed' AND r.job_id IS NULL",
    );
    let result_for_noncompleted = count(
        &connection,
        "SELECT count(*) FROM agent_schedule_result r JOIN agent_schedule s ON s.job_id=r.job_id WHERE s.state<>'completed'",
    );
    let duplicate_complete_events = count(
        &connection,
        "SELECT count(*) FROM (SELECT job_id FROM agent_schedule_event WHERE kind='complete' GROUP BY job_id HAVING count(*)<>1)",
    );
    let complete_event_for_noncompleted = count(
        &connection,
        "SELECT count(*) FROM agent_schedule_event e JOIN agent_schedule s ON s.job_id=e.job_id WHERE e.kind='complete' AND s.state<>'completed'",
    );

    let mut statement = connection
        .prepare(
            "SELECT s.snapshot_json,r.result_ref,r.attempt_id,r.payload_json,a.job_id \
             FROM agent_schedule s JOIN agent_schedule_result r ON r.job_id=s.job_id \
             JOIN agent_schedule_attempt a ON a.attempt_id=r.attempt_id",
        )
        .unwrap();
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .unwrap();
    let mut validated = 0_i64;
    for row in rows {
        let (snapshot, result_ref, _attempt_id, payload, attempt_job) = row.unwrap();
        let snapshot: Value = serde_json::from_str(&snapshot).unwrap();
        let payload: Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(snapshot["id"].as_str(), Some(attempt_job.as_str()));
        assert_eq!(snapshot["resultRef"].as_str(), Some(result_ref.as_str()));
        assert_eq!(snapshot["state"].as_str(), Some("completed"));
        assert_eq!(
            payload["schema"].as_str(),
            Some("ocp.agent-reference-result/1")
        );
        assert_eq!(
            payload["completedSteps"].as_u64(),
            snapshot["totalSteps"].as_u64()
        );
        validated += 1;
    }

    assert!(completed > 0, "physical QA must contain a completed job");
    assert!(cancelled > 0, "physical QA must contain a cancelled job");
    assert_eq!(
        results, completed,
        "every completed job must have exactly one result"
    );
    assert_eq!(
        validated, results,
        "every stored result must validate against its job and attempt"
    );
    assert_eq!(completed_without_result, 0);
    assert_eq!(result_for_noncompleted, 0);
    assert_eq!(duplicate_complete_events, 0);
    assert_eq!(complete_event_for_noncompleted, 0);

    println!(
        "SPRINT4_QA17_DB_AUDIT=PASS_READ_ONLY completed={completed} cancelled={cancelled} results={results} validated={validated} missing=0 nonterminal=0 duplicate_complete=0"
    );
}
