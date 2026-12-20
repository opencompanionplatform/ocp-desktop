use ocp_agent_runtime::{HostCaller, OcpAgentEngine};
use ocp_agent_task_store::{
    lifecycle::TaskProfileLifecycleInventory, EncryptedTaskStore, InMemoryTaskKeyStore,
    TASK_KEY_SERVICE,
};
use tempfile::tempdir;

#[test]
fn cs_ats_011_inventory_is_read_only_and_cannot_authorize_purge() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("test-only.db");
    let mut keys = InMemoryTaskKeyStore::new();
    let mut engine = OcpAgentEngine::new(
        EncryptedTaskStore::open_profile(&path, "test-profile", &mut keys).unwrap(),
    );
    let task = engine
        .create_task(
            &HostCaller::new("test-profile").unwrap(),
            "meeting notes",
            None,
            "create-1",
        )
        .unwrap();
    let before = std::fs::read(&path).unwrap();
    let inventory = TaskProfileLifecycleInventory::inspect_database(&path).unwrap();
    assert_eq!(inventory.keystore_service, TASK_KEY_SERVICE);
    assert!(!inventory.destructive_operation_authorized);
    assert!(inventory.database.present);
    assert!(inventory.existing_artifact_count() >= 1);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(
        engine
            .get_state(&HostCaller::new("test-profile").unwrap(), task.task_id)
            .unwrap()
            .goal,
        "meeting notes"
    );
}

#[test]
fn cs_ats_012_inventory_reports_absent_paths_without_creating_files() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("does-not-exist.db");
    let inventory = TaskProfileLifecycleInventory::inspect_database(&path).unwrap();
    assert_eq!(inventory.existing_artifact_count(), 0);
    assert!(!path.exists());
    assert!(!inventory.destructive_operation_authorized);
}
