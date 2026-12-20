//! S1.1C disposable Windows Credential Manager / SQLCipher test.
//! Opt-in only: OCP_AGENT_TASK_OS_KEYRING_SMOKE=1 cargo test ...
//! Never touches real OCP user profile or ocp-memory namespace.
#[cfg(windows)]
#[test]
fn physical_windows_os_keystore_disposable_profile_roundtrip() {
    use ocp_agent_runtime::{AgentCommand, HostCaller, OcpAgentEngine, TaskStatus};
    use ocp_agent_task_store::{
        EncryptedTaskStore, OsTaskKeyStore, TaskKeyStore, TASK_KEY_SERVICE,
    };
    use tempfile::tempdir;
    use uuid::Uuid;

    if std::env::var("OCP_AGENT_TASK_OS_KEYRING_SMOKE").as_deref() != Ok("1") {
        eprintln!("SKIP: set OCP_AGENT_TASK_OS_KEYRING_SMOKE=1 for explicitly disposable physical Credential Manager smoke");
        return;
    }
    let profile = format!("ocp-s11c-disposable-{}", Uuid::new_v4());
    struct CredentialCleanup(String);
    impl Drop for CredentialCleanup {
        fn drop(&mut self) {
            if let Ok(entry) = keyring::v1::Entry::new(TASK_KEY_SERVICE, &self.0) {
                if let Err(error) = entry.delete_credential() {
                    if !matches!(error, keyring::v1::Error::NoEntry) {
                        eprintln!("WARNING: disposable Credential Manager cleanup failed; profile suffix {}", self.0);
                    }
                }
            }
        }
    }
    let _cleanup = CredentialCleanup(profile.clone());
    let dir = tempdir().expect("temp test directory");
    let path = dir.path().join("agent-task-smoke.db");
    let caller = HostCaller::new(&profile).expect("valid disposable profile");
    let task_id;
    {
        let mut keys = OsTaskKeyStore;
        let mut agent = OcpAgentEngine::new(
            EncryptedTaskStore::open_profile(&path, &profile, &mut keys)
                .expect("fresh disposable encrypted profile"),
        );
        let task = agent
            .create_task(&caller, "S1.1C disposable only", Some("nene"), "create-1")
            .expect("create encrypted task");
        task_id = task.task_id;
        agent
            .command(&caller, task_id, AgentCommand::Run, 0, "run-1")
            .expect("commit planning before controlled restart");
        assert!(keys.load(&profile).expect("keyring read").is_some());
    }
    {
        let mut keys = OsTaskKeyStore;
        let mut store = EncryptedTaskStore::open_profile(&path, &profile, &mut keys)
            .expect("keyring-based encrypted reopen");
        assert_eq!(store.recover_interrupted().expect("reconcile"), 1);
        let agent = OcpAgentEngine::new(store);
        assert_eq!(
            agent
                .get_state(&caller, task_id)
                .expect("recover state")
                .status,
            TaskStatus::Paused
        );
        assert_eq!(
            agent.get_history(&caller, task_id).expect("history").len(),
            3
        );
    }
    let raw = std::fs::read(&path).expect("encrypted bytes");
    assert!(!raw
        .windows(b"S1.1C disposable only".len())
        .any(|window| window == b"S1.1C disposable only"));
    assert!(!raw.starts_with(b"SQLite format 3"));
    // Exercise the TaskKeyStore::revoke implementation against the real OS
    // keystore, using only this random disposable profile. RAII remains as
    // cleanup fallback if any earlier assertion fails.
    let mut keys = OsTaskKeyStore;
    keys.revoke(&profile).expect("disposable key revoked");
    assert!(keys.load(&profile).expect("read after revoke").is_none());
    drop(_cleanup);
    let entry = keyring::v1::Entry::new(TASK_KEY_SERVICE, &profile).expect("keyring entry handle");
    assert!(
        matches!(entry.get_password(), Err(keyring::v1::Error::NoEntry)),
        "disposable Credential Manager entry must be deleted"
    );
    println!("S1.1C OS-KEYSTORE-AND-SQLCIPHER physical roundtrip + credential cleanup PASS");
}
