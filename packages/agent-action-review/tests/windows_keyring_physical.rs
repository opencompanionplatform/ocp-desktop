//! Opt-in disposable Windows Credential Manager + SQLCipher physical test.
//! Never uses a real Cloud profile; cleans only its freshly minted UUID/key.
//! Run with: cargo test -p ocp-agent-action-review --test windows_keyring_physical -- --ignored --nocapture
#![cfg(windows)]
use ocp_agent_action_review::os_keystore::{
    open_existing_read_only_for_verified_windows_principal, open_for_verified_windows_principal,
};
use std::path::PathBuf;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use uuid::Uuid;

struct Dispose {
    sid: String,
    id: String,
    file: PathBuf,
}
impl Drop for Dispose {
    fn drop(&mut self) {
        if let Ok(entry) = keyring::v1::Entry::new(
            "ocp-agent-action-review-v1",
            &format!("{}:{}", self.sid, self.id),
        ) {
            let _ = entry.delete_credential();
        }
        // Only this random QA database and its WAL/SHM are eligible.
        for suffix in ["", "-wal", "-shm"] {
            let path = if suffix.is_empty() {
                self.file.clone()
            } else {
                PathBuf::from(format!("{}{}", self.file.display(), suffix))
            };
            let _ = std::fs::remove_file(path);
        }
    }
}

fn current_user_sid() -> String {
    let mut system = System::new();
    let pid = Pid::from_u32(std::process::id());
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::everything(),
    );
    system.process(pid).unwrap().user_id().unwrap().to_string()
}

#[test]
#[ignore = "explicit disposable Windows credential/database physical acceptance"]
fn own_os_key_is_persistent_encrypted_and_lost_key_fails_closed() {
    let sid = current_user_sid();
    assert!(sid.starts_with("S-1-"));
    let id = Uuid::new_v4().to_string();
    let file = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap())
        .join("Open Companion Platform")
        .join("action-review-v1")
        .join(format!("{id}.db"));
    assert!(!file.exists(), "refusing existing physical profile");
    assert!(
        open_existing_read_only_for_verified_windows_principal(&id, &sid).is_err(),
        "forensic open must not create a Windows credential or a new database"
    );
    assert!(!file.exists());
    let disposable = Dispose {
        sid: sid.clone(),
        id: id.clone(),
        file: file.clone(),
    };
    let unknown = Uuid::new_v4();

    {
        let ledger = open_for_verified_windows_principal(&id, &sid).unwrap();
        assert!(ledger.status(unknown).is_err());
    }
    assert!(file.exists());
    let bytes = std::fs::read(&file).unwrap();
    assert!(!bytes.starts_with(b"SQLite format 3"));
    {
        let forensic = open_existing_read_only_for_verified_windows_principal(&id, &sid).unwrap();
        assert!(forensic.status(unknown).is_err());
    }
    assert_eq!(
        std::fs::read(&file).unwrap(),
        bytes,
        "physical forensic read unexpectedly changed encrypted database"
    );
    {
        let ledger = open_for_verified_windows_principal(&id, &sid).unwrap();
        assert!(ledger.status(unknown).is_err());
    }
    // Fabricated SID must never open this owner's encrypted DB.
    assert!(open_for_verified_windows_principal(&id, "S-1-5-21-99999999").is_err());
    // Losing the credential must not create a fresh key for an old DB.
    let entry =
        keyring::v1::Entry::new("ocp-agent-action-review-v1", &format!("{sid}:{id}")).unwrap();
    entry.delete_credential().unwrap();
    assert!(open_for_verified_windows_principal(&id, &sid).is_err());
    assert!(
        open_existing_read_only_for_verified_windows_principal(&id, &sid).is_err(),
        "forensic read must not recreate a missing OS key"
    );
    // The guard only deletes the random QA ID, never any OCP active profile.
    drop(disposable);
    assert!(!file.exists());
}
