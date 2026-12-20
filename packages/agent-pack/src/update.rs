//! Crash-recoverable, disabled-by-default signed Pack replacement.
//! The pending marker is a filesystem transaction indicator, never a grant.
#![forbid(unsafe_code)]

use crate::{
    catalog::AgentPackCatalog,
    signed_install::{
        install_signed_pack_disabled, restore_signed_pack_disabled, SignedInstallError,
    },
    AgentPackManifest, McpRequirement, PackReview,
};
use ocp_package_loader::TrustStore;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id.as_bytes()[0].is_ascii_lowercase()
        && id.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
        && !id.contains("..")
}

fn paths(root: &Path, id: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    (
        root.join(id),
        root.join(format!(".ocp-pack-update-stage-{id}")),
        root.join(format!(".ocp-pack-update-backup-{id}")),
        root.join(format!(".ocp-pack-update-{id}.pending")),
    )
}

fn safe_dir(path: &Path) -> Result<bool, SignedInstallError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => Ok(true),
        Ok(_) => Err(SignedInstallError::UnsafeDestination),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(SignedInstallError::Filesystem),
    }
}

fn remove_stage(path: &Path) -> Result<(), SignedInstallError> {
    if safe_dir(path)? {
        fs::remove_dir_all(path).map_err(|_| SignedInstallError::Filesystem)?;
    }
    Ok(())
}

/// Must be called by the serializing Owner before any install/restore/update.
/// Incomplete transactions are rolled back to the signed previous version,
/// with no persisted enabled state or implicit execution approval.
pub fn recover_interrupted_update(
    root: &Path,
    id: &str,
    trust: &TrustStore,
    connected_mcp: &BTreeSet<McpRequirement>,
) -> Result<(), SignedInstallError> {
    if !safe_id(id) || !safe_dir(root)? {
        return Err(SignedInstallError::UnsafeDestination);
    }
    let (target, staging, backup, journal) = paths(root, id);
    let marker = match fs::symlink_metadata(&journal) {
        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => true,
        Ok(_) => return Err(SignedInstallError::UnsafeDestination),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => return Err(SignedInstallError::Filesystem),
    };
    if !marker {
        // A staging directory without a journal is pre-commit scratch data.
        // No move of the active target can precede journal creation.
        if safe_dir(&backup)? {
            return Err(SignedInstallError::StageRejected);
        }
        if safe_dir(&staging)? {
            if !safe_dir(&target)? {
                return Err(SignedInstallError::StageRejected);
            }
            remove_stage(&staging)?;
        }
        return Ok(());
    }

    if safe_dir(&backup)? {
        // Verify backup *before* touching the active directory.
        // Revalidation requires the canonical ID directory layout, so verify
        // the archived bytes using the signed loader in a temporary catalog.
        let mut candidate = AgentPackCatalog::default();
        let archive = backup.join("agent-pack.signed.ocp");
        let bytes = fs::read(&archive).map_err(|_| SignedInstallError::Filesystem)?;
        ocp_package_loader::load(&bytes, trust)
            .map_err(|_| SignedInstallError::InvalidSignature)?;
        // A target may contain a committed new version: preserve it as a
        // retired directory until the old version is reverified at its path.
        let retired = root.join(format!(".ocp-pack-retired-recovery-{id}"));
        if safe_dir(&retired)? {
            return Err(SignedInstallError::StageRejected);
        }
        let had_target = safe_dir(&target)?;
        if had_target {
            fs::rename(&target, &retired).map_err(|_| SignedInstallError::Filesystem)?;
        }
        if fs::rename(&backup, &target).is_err() {
            if had_target {
                fs::rename(&retired, &target).map_err(|_| SignedInstallError::Filesystem)?;
            }
            return Err(SignedInstallError::Filesystem);
        }
        if let Err(error) =
            restore_signed_pack_disabled(&mut candidate, root, id, trust, connected_mcp)
        {
            // Reject a corrupted backup without discarding the last target.
            fs::rename(&target, &backup).map_err(|_| SignedInstallError::Filesystem)?;
            if had_target {
                fs::rename(&retired, &target).map_err(|_| SignedInstallError::Filesystem)?;
            }
            return Err(error);
        }
        remove_stage(&retired)?;
    } else if !safe_dir(&target)? {
        return Err(SignedInstallError::StageRejected);
    } else {
        let mut candidate = AgentPackCatalog::default();
        restore_signed_pack_disabled(&mut candidate, root, id, trust, connected_mcp)?;
    }
    remove_stage(&staging)?;
    fs::remove_file(&journal).map_err(|_| SignedInstallError::Filesystem)?;
    Ok(())
}

/// Recover every interrupted update before loading the signed Pack inventory.
/// Unknown files and malformed marker IDs fail closed rather than being used
/// as filesystem paths. Caller must hold the external Owner process lock.
pub fn recover_all_interrupted_updates(
    root: &Path,
    trust: &TrustStore,
    connected_mcp: &BTreeSet<McpRequirement>,
) -> Result<Vec<String>, SignedInstallError> {
    if !safe_dir(root)? {
        return Err(SignedInstallError::UnsafeDestination);
    }
    let mut ids = Vec::new();
    for entry in fs::read_dir(root).map_err(|_| SignedInstallError::Filesystem)? {
        let entry = entry.map_err(|_| SignedInstallError::Filesystem)?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| SignedInstallError::UnsafeDestination)?;
        let id = name
            .strip_prefix(".ocp-pack-update-")
            .and_then(|value| value.strip_suffix(".pending"))
            .or_else(|| name.strip_prefix(".ocp-pack-update-stage-"))
            .or_else(|| name.strip_prefix(".ocp-pack-update-backup-"));
        if let Some(id) = id {
            if !safe_id(id) {
                return Err(SignedInstallError::UnsafeDestination);
            }
            ids.push(id.to_owned());
        }
    }
    ids.sort();
    ids.dedup();
    for id in &ids {
        recover_interrupted_update(root, id, trust, connected_mcp)?;
    }
    Ok(ids)
}

/// Replace only an existing signed Pack with unchanged member IDs/MCP targets
/// and no expanded permission scopes. A new version remains disabled until a
/// separate consent flow. An external Owner lock is mandatory for all callers.
pub fn update_signed_pack_without_expansion(
    catalog: &mut AgentPackCatalog,
    root: &Path,
    id: &str,
    archive: &[u8],
    trust: &TrustStore,
    connected_mcp: &BTreeSet<McpRequirement>,
) -> Result<PackReview, SignedInstallError> {
    if !safe_id(id) || !safe_dir(root)? {
        return Err(SignedInstallError::UnsafeDestination);
    }
    let (target, staging, backup, journal) = paths(root, id);
    recover_interrupted_update(root, id, trust, connected_mcp)?;
    if !safe_dir(&target)?
        || catalog.get_review(id).is_none()
        || catalog.would_orphan_shared_source(id, &target)
    {
        return Err(SignedInstallError::StageRejected);
    }
    // Existing bytes must be independently trusted before starting a swap.
    let mut prior = AgentPackCatalog::default();
    restore_signed_pack_disabled(&mut prior, root, id, trust, connected_mcp)?;
    if safe_dir(&staging)? || safe_dir(&backup)? || journal.exists() {
        return Err(SignedInstallError::StageRejected);
    }
    fs::create_dir(&staging).map_err(|_| SignedInstallError::Filesystem)?;
    let result = (|| {
        let mut proposal = AgentPackCatalog::default();
        let installation =
            install_signed_pack_disabled(&mut proposal, archive, trust, &staging, connected_mcp)?;
        if installation.review.pack_id != id {
            return Err(SignedInstallError::InvalidPackManifest);
        }
        let manifest = AgentPackManifest::parse(
            &fs::read_to_string(staging.join(id).join("agent-pack.json"))
                .map_err(|_| SignedInstallError::InvalidPackManifest)?,
        )
        .map_err(|_| SignedInstallError::InvalidPackManifest)?;
        let old = fs::read_to_string(target.join("agent-pack.json"))
            .map_err(|_| SignedInstallError::InvalidPackManifest)?;
        let previous =
            AgentPackManifest::parse(&old).map_err(|_| SignedInstallError::InvalidPackManifest)?;
        if previous.skills != manifest.skills || previous.mcp_tools != manifest.mcp_tools {
            return Err(SignedInstallError::StageRejected);
        }
        // Durable pending record before the first rename. This is never read
        // as authority; only backup bytes verified with the trust store count.
        let file = fs::File::create_new(&journal).map_err(|_| SignedInstallError::Filesystem)?;
        file.sync_all()
            .map_err(|_| SignedInstallError::Filesystem)?;
        fs::rename(&target, &backup).map_err(|_| SignedInstallError::Filesystem)?;
        if let Err(error) = fs::rename(staging.join(id), &target) {
            let _ = fs::rename(&backup, &target);
            return Err(if error.kind() == std::io::ErrorKind::AlreadyExists {
                SignedInstallError::StageRejected
            } else {
                SignedInstallError::Filesystem
            });
        }
        let roots = manifest
            .skills
            .iter()
            .map(|skill| (skill.clone(), target.join(skill)))
            .collect();
        let mut staged_catalog = catalog.clone();
        let reviewed =
            match staged_catalog.update_without_expansion(&manifest, &roots, connected_mcp) {
                Ok(review) => review,
                Err(_) => {
                    // Keep the journal, allowing next startup to roll back.
                    return Err(SignedInstallError::StageRejected);
                }
            };
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| SignedInstallError::Filesystem)?
            .as_nanos();
        let retired = root.join(format!(".ocp-pack-retired-{stamp}"));
        fs::rename(&backup, &retired).map_err(|_| SignedInstallError::Filesystem)?;
        fs::remove_file(&journal).map_err(|_| SignedInstallError::Filesystem)?;
        *catalog = staged_catalog;
        let _ = fs::remove_dir_all(&retired); // non-authoritative cleanup only
        Ok(reviewed)
    })();
    if result.is_err() && journal.exists() {
        // Roll back immediately on an ordinary failure; the durable marker
        // remains available if Windows locks prevent recovery in this process.
        recover_interrupted_update(root, id, trust, connected_mcp)?;
        return result;
    }
    remove_stage(&staging)?;
    result
}
