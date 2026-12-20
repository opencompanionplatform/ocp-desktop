#![cfg(feature = "delegation-experimental")]
use ocp_agent_runtime::{HostCaller, OcpAgentEngine};
use ocp_agent_task_store::{EncryptedTaskStore, InMemoryTaskKeyStore};
use tempfile::tempdir;

#[test]
fn s7_completion_is_atomic_and_duplicate_child_is_rejected() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("atomic.db");
    let owner = HostCaller::new("s7-atomic").unwrap();
    let mut keys = InMemoryTaskKeyStore::new();
    let parent_id = {
        let store = EncryptedTaskStore::open_profile(&db, "s7-atomic", &mut keys).unwrap();
        let mut engine = OcpAgentEngine::new(store);
        engine
            .create_task(&owner, "summary request", None, "root")
            .unwrap()
            .task_id
    };
    let child = uuid::Uuid::new_v4();
    let mut store = EncryptedTaskStore::open_profile(&db, "s7-atomic", &mut keys).unwrap();
    store
        .save_delegation_snapshot(&owner, parent_id, b"running")
        .unwrap();
    store
        .commit_delegation_completion(&owner, parent_id, child, b"succeeded", b"summary-result")
        .unwrap();
    assert_eq!(
        store
            .load_delegation_snapshot(&owner, parent_id)
            .unwrap()
            .unwrap(),
        b"succeeded"
    );
    assert_eq!(
        store
            .load_delegation_result(&owner, parent_id, child)
            .unwrap()
            .unwrap(),
        b"summary-result"
    );
    assert!(store
        .commit_delegation_completion(&owner, parent_id, child, b"tampered", b"another-result")
        .is_err());
    assert_eq!(
        store
            .load_delegation_snapshot(&owner, parent_id)
            .unwrap()
            .unwrap(),
        b"succeeded"
    );
    assert_eq!(
        store
            .load_delegation_result(&owner, parent_id, child)
            .unwrap()
            .unwrap(),
        b"summary-result"
    );
}
