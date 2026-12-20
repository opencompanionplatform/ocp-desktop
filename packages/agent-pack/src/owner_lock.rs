//! Shared per-install-root advisory lock for the Owner operator and Native Runtime.
//! The caller must additionally protect the parent directory with an OS ACL.
#![forbid(unsafe_code)]
use crate::signed_install::SignedInstallError;
use std::{
    fs::{self, File, OpenOptions},
    path::Path,
};

pub struct OwnerPackLock {
    _file: File,
}

/// Both Desktop and the standalone QA operator MUST use the same sibling
/// lock. A second process fails closed rather than waiting on a mutable tree.
pub fn try_lock_pack_root(root: &Path) -> Result<OwnerPackLock, SignedInstallError> {
    let root_meta =
        fs::symlink_metadata(root).map_err(|_| SignedInstallError::UnsafeDestination)?;
    if !root_meta.is_dir() || root_meta.file_type().is_symlink() {
        return Err(SignedInstallError::UnsafeDestination);
    }
    let parent = root.parent().ok_or(SignedInstallError::UnsafeDestination)?;
    let parent_meta =
        fs::symlink_metadata(parent).map_err(|_| SignedInstallError::UnsafeDestination)?;
    if !parent_meta.is_dir() || parent_meta.file_type().is_symlink() {
        return Err(SignedInstallError::UnsafeDestination);
    }
    let path = parent.join(".ocp-agent-pack-owner.lock");
    if let Ok(meta) = fs::symlink_metadata(&path) {
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err(SignedInstallError::UnsafeDestination);
        }
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        // Preserve the lock inode and existing contents across processes.
        .truncate(false)
        .open(path)
        .map_err(|_| SignedInstallError::Filesystem)?;
    file.try_lock()
        .map_err(|_| SignedInstallError::StageRejected)?;
    Ok(OwnerPackLock { _file: file })
}
