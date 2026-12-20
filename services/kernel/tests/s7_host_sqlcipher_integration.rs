#![cfg(feature = "agent-delegation-experimental")]
// S7 local integration: a verified-host-shaped task, a scoped specialist, and
// SQLCipher persistence; no Cloud token, IPC spoofing, or external side effect.
use ocp_agent_runtime::{HostCaller, OcpAgentEngine};
use ocp_agent_task_store::{EncryptedTaskStore, InMemoryTaskKeyStore};
use ocp_kernel::agent_delegation_host::DelegationHost;
use ocp_kernel::TaskState;
use std::collections::BTreeSet;
use tempfile::tempdir;

#[test]
fn s7_host_specialist_handoff_recovers_from_encrypted_task_database() {
    let directory = tempdir().unwrap();
    let db = directory.path().join("agent-tasks.db");
    let mut keys = InMemoryTaskKeyStore::new();
    let owner = HostCaller::new("s7-disposable-qa").unwrap();
    let parent_task = {
        let store = EncryptedTaskStore::open_profile(&db, "s7-disposable-qa", &mut keys).unwrap();
        OcpAgentEngine::new(store)
            .create_task(&owner, "review notes", None, "parent-key")
            .unwrap()
            .task_id
    };
    let mut host = DelegationHost::new();
    let grant = BTreeSet::from(["task.inspect".to_owned()]);
    host.register_host_authorized_root(
        &parent_task.to_string(),
        "primary",
        grant.clone(),
        "verified-host",
    )
    .unwrap();
    host.delegate_scoped(
        &parent_task.to_string(),
        "child-1",
        "task-inspector",
        grant,
        "verified-host",
    )
    .unwrap();
    let mut attempted = false;
    assert!(host
        .execute_scoped("child-1", "email.send", "event-invalid", "audit", || {
            attempted = true;
            Ok("forged".to_owned())
        })
        .is_err());
    assert!(!attempted);
    host.execute_scoped("child-1", "task.inspect", "event-inspect", "audit", || {
        Ok("result-inspected".to_owned())
    })
    .unwrap();
    {
        let mut store =
            EncryptedTaskStore::open_profile(&db, "s7-disposable-qa", &mut keys).unwrap();
        store
            .save_delegation_snapshot(&owner, parent_task, &host.snapshot_bytes().unwrap())
            .unwrap();
    }
    let store = EncryptedTaskStore::open_profile(&db, "s7-disposable-qa", &mut keys).unwrap();
    let bytes = store
        .load_delegation_snapshot(&owner, parent_task)
        .unwrap()
        .unwrap();
    let restored = DelegationHost::recover_bytes(&bytes).unwrap();
    assert_eq!(
        restored.graph().task("child-1").unwrap().state,
        TaskState::Succeeded
    );
    assert_eq!(
        restored.graph().result("child-1").unwrap().result_ref,
        "result-inspected"
    );
    assert_eq!(
        restored.graph().trace("event-inspect").unwrap().operation,
        "task.inspect"
    );
    assert!(restored.graph().trace("event-invalid").is_none());
    assert!(!std::fs::read(&db).unwrap().starts_with(b"SQLite format 3"));
}

#[test]
fn s7_parent_cancel_prevents_descendant_work_after_encrypted_restart() {
    let directory = tempdir().unwrap();
    let db = directory.path().join("cancel.db");
    let mut keys = InMemoryTaskKeyStore::new();
    let owner = HostCaller::new("s7-cancel-qa").unwrap();
    let parent_task = {
        let store = EncryptedTaskStore::open_profile(&db, "s7-cancel-qa", &mut keys).unwrap();
        OcpAgentEngine::new(store)
            .create_task(&owner, "cancel specialist work", None, "root")
            .unwrap()
            .task_id
    };
    let mut host = DelegationHost::new();
    let grant = BTreeSet::from(["task.inspect".to_owned()]);
    let root = parent_task.to_string();
    host.register_host_authorized_root(&root, "primary", grant.clone(), "verified")
        .unwrap();
    host.delegate_scoped(&root, "child-one", "research", grant.clone(), "verified")
        .unwrap();
    host.delegate_scoped("child-one", "child-two", "audit", grant, "verified")
        .unwrap();
    host.transition(&root, TaskState::Running).unwrap();
    assert_eq!(host.cancel(&root).unwrap().len(), 3);
    {
        let mut store = EncryptedTaskStore::open_profile(&db, "s7-cancel-qa", &mut keys).unwrap();
        store
            .save_delegation_snapshot(&owner, parent_task, &host.snapshot_bytes().unwrap())
            .unwrap();
    }
    let store = EncryptedTaskStore::open_profile(&db, "s7-cancel-qa", &mut keys).unwrap();
    let bytes = store
        .load_delegation_snapshot(&owner, parent_task)
        .unwrap()
        .unwrap();
    let mut restored = DelegationHost::recover_bytes(&bytes).unwrap();
    assert_eq!(
        restored.graph().task("child-one").unwrap().state,
        TaskState::Cancelled
    );
    assert_eq!(
        restored.graph().task("child-two").unwrap().state,
        TaskState::Cancelled
    );
    let mut executed = false;
    assert!(restored
        .execute_scoped("child-two", "task.inspect", "event", "proof", || {
            executed = true;
            Ok("unauthorized-result".to_owned())
        })
        .is_err());
    assert!(!executed);
}
