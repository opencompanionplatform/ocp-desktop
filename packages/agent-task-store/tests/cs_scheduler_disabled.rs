#![cfg(not(feature = "scheduler-experimental"))]
//! Older/feature-disabled reader must refuse the new Task schema minor.
use ocp_agent_task_store::{EncryptedTaskStore, TaskKey};
use rusqlite::Connection;
#[test]
fn cs_schs_disabled_reader_refuses_scheduler_minor_without_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.db");
    let hex = "cd".repeat(32);
    let key = TaskKey::from_hex(&hex).unwrap();
    let store = EncryptedTaskStore::open_encrypted(&path, "fixture", &key).unwrap();
    drop(store);
    let raw = Connection::open(&path).unwrap();
    raw.execute_batch(&format!("PRAGMA key=\"x'{hex}'\";"))
        .unwrap();
    for minor in [2, 3] {
        raw.execute("UPDATE agent_task_schema_version SET minor=?1", [minor])
            .unwrap();
        assert!(EncryptedTaskStore::open_encrypted(&path, "fixture", &key).is_err());
    }
}
