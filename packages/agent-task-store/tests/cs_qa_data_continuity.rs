//! QA candidate upgrades must preserve the DB paired with the profile OS key.
use ocp_agent_runtime::AgentError;
use ocp_agent_task_store::{EncryptedTaskStore, InMemoryTaskKeyStore};

#[test]
fn changing_only_data_root_with_existing_profile_key_denies_without_new_db() {
    let original = tempfile::tempdir().unwrap();
    let candidate = tempfile::tempdir().unwrap();
    let original_db = original.path().join("tasks.db");
    let candidate_db = candidate.path().join("tasks.db");
    let mut keys = InMemoryTaskKeyStore::new();
    drop(EncryptedTaskStore::open_profile(&original_db, "qa-fixture", &mut keys).unwrap());

    let result = EncryptedTaskStore::open_profile(&candidate_db, "qa-fixture", &mut keys);
    assert!(
        matches!(result, Err(AgentError::Backend(reason)) if reason == "profile DB missing but task key exists")
    );
    assert!(
        !candidate_db.exists(),
        "never silently create an empty replacement"
    );

    // Reuse the original paired dataset, not key deletion/namespace changes.
    assert!(EncryptedTaskStore::open_profile(&original_db, "qa-fixture", &mut keys).is_ok());
}
