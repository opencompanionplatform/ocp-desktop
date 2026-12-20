//! S1.1D lifecycle inventory (read-only). Produces a fail-closed *plan*;
//! intentionally contains NO production delete, export, or retention actions.
//! A trusted authenticated host + approved retention policy must authorize
//! any future destructive execution, after closing SQLite connections.
#![forbid(unsafe_code)]

use ocp_agent_runtime::AgentError;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskStoreArtifact {
    pub path: PathBuf,
    pub present: bool,
    pub bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskProfileLifecycleInventory {
    pub database: TaskStoreArtifact,
    pub wal: TaskStoreArtifact,
    pub shared_memory: TaskStoreArtifact,
    pub rollback_journal: TaskStoreArtifact,
    /// A keystore namespace/name for later review, NOT a grant to delete it.
    pub keystore_service: &'static str,
    /// Read-only inspection is not user approval to erase/export anything.
    pub destructive_operation_authorized: bool,
}
fn companion_path(path: &Path, suffix: &str) -> PathBuf {
    let mut value: OsString = path.as_os_str().to_os_string();
    value.push(suffix);
    PathBuf::from(value)
}
fn inspect(path: PathBuf) -> Result<TaskStoreArtifact, AgentError> {
    match std::fs::symlink_metadata(&path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(AgentError::Backend(
                    "Agent Task lifecycle path is not a regular file".to_owned(),
                ));
            }
            Ok(TaskStoreArtifact {
                path,
                present: true,
                bytes: Some(meta.len()),
            })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(TaskStoreArtifact {
            path,
            present: false,
            bytes: None,
        }),
        Err(_) => Err(AgentError::Backend(
            "Agent Task lifecycle inventory unavailable".into(),
        )),
    }
}

/// Destructive fixture helper for **isolated conformance tests only**.
/// Compiled only with the explicit test-utils feature and additionally
/// restricted to a direct subdirectory of the OS temp folder with the
/// "ocp-s11e-fixture-" prefix and a fixed "agent-tasks.db" filename.
///
/// Not a production retention/export/deletion implementation. Real deletion
/// requires a host-authenticated user confirmation and reviewed backup policy.
#[cfg(feature = "test-utils")]
pub fn erase_disposable_fixture_only(
    path: &Path,
    profile: &str,
    keys: &mut dyn crate::TaskKeyStore,
    explicitly_confirmed: bool,
) -> Result<(), AgentError> {
    if !explicitly_confirmed || !profile.starts_with("ocp-s11e-fixture-") {
        return Err(AgentError::NotFound);
    }
    let root = path.parent().ok_or(AgentError::NotFound)?;
    let metadata = std::fs::symlink_metadata(root).map_err(|_| AgentError::NotFound)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(AgentError::NotFound);
    }
    let temp = std::env::temp_dir()
        .canonicalize()
        .map_err(|_| AgentError::NotFound)?;
    let resolved = root.canonicalize().map_err(|_| AgentError::NotFound)?;
    if resolved.parent() != Some(temp.as_path())
        || !resolved
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("ocp-s11e-fixture-"))
        || path.file_name().is_none_or(|name| name != "agent-tasks.db")
    {
        return Err(AgentError::NotFound);
    }
    let marker = companion_path(path, ".purge-pending");
    let marker_exists = match std::fs::symlink_metadata(&marker) {
        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => true,
        Ok(_) => return Err(AgentError::Backend("invalid fixture purge marker".into())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => {
            return Err(AgentError::Backend(
                "fixture purge marker unavailable".into(),
            ))
        }
    };
    if marker_exists && std::fs::read_to_string(&marker).ok().as_deref() != Some(profile) {
        return Err(AgentError::Backend("fixture purge owner mismatch".into()));
    }
    let initial = TaskProfileLifecycleInventory::inspect_database(path)?;
    let key_present = keys.load(profile)?.is_some();
    if !marker_exists && (!initial.database.present || !key_present) {
        return Err(AgentError::Backend(
            "fixture database or credential missing".into(),
        ));
    }
    if marker_exists && !key_present && initial.existing_artifact_count() != 0 {
        return Err(AgentError::Backend(
            "fixture credential missing with data remaining".into(),
        ));
    }
    if !marker_exists {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&marker)
            .map_err(|_| AgentError::Backend("fixture purge marker could not be created".into()))?;
        file.write_all(profile.as_bytes())
            .map_err(|_| AgentError::Backend("fixture purge marker write failed".into()))?;
        file.sync_all()
            .map_err(|_| AgentError::Backend("fixture purge marker sync failed".into()))?;
    }
    let artifacts = [
        &initial.database,
        &initial.wal,
        &initial.shared_memory,
        &initial.rollback_journal,
    ];
    // All paths were preflighted as regular files, and SQLite must be closed.
    for artifact in artifacts {
        if artifact.present {
            std::fs::remove_file(&artifact.path)
                .map_err(|_| AgentError::Backend("fixture artifact removal failed".into()))?;
        }
    }
    let remaining = TaskProfileLifecycleInventory::inspect_database(path)?;
    if remaining.existing_artifact_count() != 0 {
        return Err(AgentError::Backend(
            "fixture files still present; key retained".into(),
        ));
    }
    if key_present {
        keys.revoke(profile)?;
    }
    if keys.load(profile)?.is_some() {
        return Err(AgentError::Backend(
            "fixture credential still present".into(),
        ));
    }
    std::fs::remove_file(&marker)
        .map_err(|_| AgentError::Backend("fixture purge marker cleanup failed".into()))?;
    Ok(())
}

impl TaskProfileLifecycleInventory {
    /// No filesystem writes/credential mutations; no user profile identifier
    /// is accepted from untrusted IPC as an authorization principal.
    pub fn inspect_database(path: &Path) -> Result<Self, AgentError> {
        if path.file_name().is_none() {
            return Err(AgentError::InvalidInput("database filename missing".into()));
        }
        Ok(Self {
            database: inspect(path.to_path_buf())?,
            wal: inspect(companion_path(path, "-wal"))?,
            shared_memory: inspect(companion_path(path, "-shm"))?,
            rollback_journal: inspect(companion_path(path, "-journal"))?,
            keystore_service: crate::TASK_KEY_SERVICE,
            destructive_operation_authorized: false,
        })
    }
    #[must_use]
    pub fn existing_artifact_count(&self) -> usize {
        [
            &self.database,
            &self.wal,
            &self.shared_memory,
            &self.rollback_journal,
        ]
        .iter()
        .filter(|item| item.present)
        .count()
    }
}
