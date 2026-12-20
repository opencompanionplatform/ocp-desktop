#![cfg(feature = "test-utils")]
use ocp_agent_runtime::{HostCaller, OcpAgentEngine};
use ocp_agent_task_store::{
    lifecycle::{erase_disposable_fixture_only, TaskProfileLifecycleInventory},
    EncryptedTaskStore, InMemoryTaskKeyStore, TaskKeyStore,
};
use tempfile::Builder;

#[test]
fn s11e_fixture_cleanup_requires_confirmation_and_scoped_profile() {
    let dir = Builder::new()
        .prefix("ocp-s11e-fixture-")
        .tempdir()
        .unwrap();
    let name = dir
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    let db = dir.path().join("agent-tasks.db");
    let mut keys = InMemoryTaskKeyStore::new();
    {
        let mut agent =
            OcpAgentEngine::new(EncryptedTaskStore::open_profile(&db, &name, &mut keys).unwrap());
        agent
            .create_task(
                &HostCaller::new(&name).unwrap(),
                "Test goal",
                None,
                "create",
            )
            .unwrap();
    }
    assert!(erase_disposable_fixture_only(&db, &name, &mut keys, false).is_err());
    assert!(erase_disposable_fixture_only(&db, "other-profile", &mut keys, true).is_err());
    assert!(db.exists());
    assert!(keys.load(&name).unwrap().is_some());
}

#[test]
fn s11e_fixture_cleanup_removes_known_sqlite_files_then_revokes_key() {
    let dir = Builder::new()
        .prefix("ocp-s11e-fixture-")
        .tempdir()
        .unwrap();
    let name = dir
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    let db = dir.path().join("agent-tasks.db");
    let mut keys = InMemoryTaskKeyStore::new();
    {
        let mut agent =
            OcpAgentEngine::new(EncryptedTaskStore::open_profile(&db, &name, &mut keys).unwrap());
        agent
            .create_task(
                &HostCaller::new(&name).unwrap(),
                "Test goal",
                None,
                "create",
            )
            .unwrap();
    }
    // Sidecar files are artificial fixtures after SQLite handles are closed.
    std::fs::write(format!("{}-wal", db.display()), b"wal fixture").unwrap();
    std::fs::write(format!("{}-shm", db.display()), b"shm fixture").unwrap();
    let before = TaskProfileLifecycleInventory::inspect_database(&db).unwrap();
    assert_eq!(before.existing_artifact_count(), 3);
    assert!(erase_disposable_fixture_only(&db, &name, &mut keys, true).is_ok());
    assert_eq!(
        TaskProfileLifecycleInventory::inspect_database(&db)
            .unwrap()
            .existing_artifact_count(),
        0
    );
    assert!(keys.load(&name).unwrap().is_none());
}

#[test]
fn s11e_revocation_failure_remains_pending_and_retry_completes() {
    use ocp_agent_runtime::AgentError;
    use ocp_agent_task_store::TaskKey;
    struct FailOnce {
        inner: InMemoryTaskKeyStore,
        fail_revoke: bool,
    }
    impl TaskKeyStore for FailOnce {
        fn load(&self, profile: &str) -> Result<Option<TaskKey>, AgentError> {
            self.inner.load(profile)
        }
        fn store(&mut self, profile: &str, key: &TaskKey) -> Result<(), AgentError> {
            self.inner.store(profile, key)
        }
        fn revoke(&mut self, profile: &str) -> Result<(), AgentError> {
            if self.fail_revoke {
                self.fail_revoke = false;
                Err(AgentError::Backend(
                    "simulated credential revocation failure".into(),
                ))
            } else {
                self.inner.revoke(profile)
            }
        }
    }
    let dir = Builder::new()
        .prefix("ocp-s11e-fixture-")
        .tempdir()
        .unwrap();
    let name = dir
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    let db = dir.path().join("agent-tasks.db");
    let mut keys = FailOnce {
        inner: InMemoryTaskKeyStore::new(),
        fail_revoke: true,
    };
    {
        let mut agent =
            OcpAgentEngine::new(EncryptedTaskStore::open_profile(&db, &name, &mut keys).unwrap());
        agent
            .create_task(
                &HostCaller::new(&name).unwrap(),
                "fixture goal",
                None,
                "create",
            )
            .unwrap();
    }
    let pending_marker = dir.path().join("agent-tasks.db.purge-pending");
    assert!(erase_disposable_fixture_only(&db, &name, &mut keys, true).is_err());
    assert!(pending_marker.exists());
    assert!(!db.exists());
    assert!(keys.load(&name).unwrap().is_some());
    assert!(erase_disposable_fixture_only(&db, &name, &mut keys, true).is_ok());
    assert!(!pending_marker.exists());
    assert_eq!(
        TaskProfileLifecycleInventory::inspect_database(&db)
            .unwrap()
            .existing_artifact_count(),
        0
    );
    assert!(keys.load(&name).unwrap().is_none());
}

#[test]
fn s11e_fixture_cleanup_fails_closed_if_sidecar_not_regular_file() {
    let dir = Builder::new()
        .prefix("ocp-s11e-fixture-")
        .tempdir()
        .unwrap();
    let name = dir
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    let db = dir.path().join("agent-tasks.db");
    let mut keys = InMemoryTaskKeyStore::new();
    {
        let mut agent =
            OcpAgentEngine::new(EncryptedTaskStore::open_profile(&db, &name, &mut keys).unwrap());
        agent
            .create_task(
                &HostCaller::new(&name).unwrap(),
                "Test goal",
                None,
                "create",
            )
            .unwrap();
    }
    std::fs::create_dir(format!("{}-wal", db.display())).unwrap();
    assert!(erase_disposable_fixture_only(&db, &name, &mut keys, true).is_err());
    assert!(db.exists());
    assert!(keys.load(&name).unwrap().is_some());
}
