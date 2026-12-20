#![cfg(feature = "delegation-experimental")]

#[test]
fn s7_sqlcipher_crash_recovery_never_replays_inflight_child() {
    use ocp_agent_delegation::{TaskGraph, TaskState};
    use ocp_agent_runtime::{HostCaller, OcpAgentEngine};
    use ocp_agent_task_store::{EncryptedTaskStore, InMemoryTaskKeyStore};
    use std::collections::BTreeSet;
    use tempfile::tempdir;
    let dir = tempdir().unwrap();
    let db = dir.path().join("recovery.db");
    let owner = HostCaller::new("s7-recovery").unwrap();
    let mut keys = InMemoryTaskKeyStore::new();
    let parent_id = {
        let store = EncryptedTaskStore::open_profile(&db, "s7-recovery", &mut keys).unwrap();
        let mut engine = OcpAgentEngine::new(store);
        engine
            .create_task(&owner, "research request", None, "root-key")
            .unwrap()
            .task_id
    };
    let parent = parent_id.to_string();
    let grants = BTreeSet::from(["model.summarize".to_owned()]);
    let mut graph = TaskGraph::default();
    graph
        .register_root(&parent, "primary", grants.clone(), "verified")
        .unwrap();
    graph
        .delegate(&parent, "child-a", "summarizer", grants, "verified")
        .unwrap();
    graph.transition("child-a", TaskState::Running).unwrap();
    {
        let mut store = EncryptedTaskStore::open_profile(&db, "s7-recovery", &mut keys).unwrap();
        store
            .save_delegation_snapshot(&owner, parent_id, &graph.snapshot_bytes().unwrap())
            .unwrap();
    }
    let store = EncryptedTaskStore::open_profile(&db, "s7-recovery", &mut keys).unwrap();
    let bytes = store
        .load_delegation_snapshot(&owner, parent_id)
        .unwrap()
        .unwrap();
    let restored = TaskGraph::restore_bytes(&bytes).unwrap();
    assert_eq!(restored.task("child-a").unwrap().state, TaskState::Failed);
    assert!(restored.result("child-a").is_none());
    assert!(matches!(
        restored.task("child-a").unwrap().state,
        TaskState::Failed
    ));
}
