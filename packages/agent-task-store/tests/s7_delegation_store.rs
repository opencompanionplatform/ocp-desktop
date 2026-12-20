#![cfg(feature = "delegation-experimental")]
use ocp_agent_runtime::{HostCaller, OcpAgentEngine};
use ocp_agent_task_store::{EncryptedTaskStore, InMemoryTaskKeyStore};
use tempfile::tempdir;

#[test]
fn s7_encrypted_delegation_snapshot_is_owner_bound_durable_and_replaceable() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("tasks.db");
    let mut keys = InMemoryTaskKeyStore::new();
    let owner = HostCaller::new("s7-user").unwrap();
    let outsider = HostCaller::new("other-user").unwrap();
    let parent_id = {
        let store = EncryptedTaskStore::open_profile(&path, "s7-user", &mut keys).unwrap();
        let mut engine = OcpAgentEngine::new(store);
        engine
            .create_task(&owner, "inspect task", None, "s7-root")
            .unwrap()
            .task_id
    };
    let snapshot = br#"{"version":1,"references":"non-secret"}"#;
    {
        let mut store = EncryptedTaskStore::open_profile(&path, "s7-user", &mut keys).unwrap();
        assert!(store
            .load_delegation_snapshot(&owner, parent_id)
            .unwrap()
            .is_none());
        assert!(store
            .save_delegation_snapshot(&outsider, parent_id, snapshot)
            .is_err());
        assert!(store
            .save_delegation_snapshot(&owner, uuid::Uuid::new_v4(), snapshot)
            .is_err());
        store
            .save_delegation_snapshot(&owner, parent_id, snapshot)
            .unwrap();
        store
            .save_delegation_snapshot(&owner, parent_id, b"checkpoint-v2")
            .unwrap();
        let child = uuid::Uuid::new_v4();
        store
            .save_delegation_result(&owner, parent_id, child, b"summary-result")
            .unwrap();
        assert!(store
            .save_delegation_result(&owner, parent_id, child, b"duplicate")
            .is_err());
        assert!(store
            .save_delegation_result(&outsider, parent_id, uuid::Uuid::new_v4(), b"forged")
            .is_err());
        assert_eq!(
            store
                .load_delegation_result(&owner, parent_id, child)
                .unwrap()
                .as_deref(),
            Some(b"summary-result".as_slice())
        );
        assert!(store
            .load_delegation_result(&outsider, parent_id, child)
            .is_err());
    }
    let store = EncryptedTaskStore::open_profile(&path, "s7-user", &mut keys).unwrap();
    assert_eq!(
        store
            .load_delegation_snapshot(&owner, parent_id)
            .unwrap()
            .as_deref(),
        Some(b"checkpoint-v2".as_slice())
    );
    assert!(store
        .load_delegation_snapshot(&outsider, parent_id)
        .is_err());
    let db = std::fs::read(path).unwrap();
    assert!(!db
        .windows(b"checkpoint-v2".len())
        .any(|bytes| bytes == b"checkpoint-v2"));
    assert!(!db.starts_with(b"SQLite format 3"));
}
