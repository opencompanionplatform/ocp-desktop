//! Signed Agent Pack installation using the existing OCP Ed25519 package
//! verification boundary. The signed transport is PackageType::Plugin;
//! `assets/agent-pack.json` is its fixed entry. No unsigned fallbacks.
#![forbid(unsafe_code)]

use crate::{catalog::AgentPackCatalog, AgentPackManifest, McpRequirement, PackReview};
use ocp_package_loader::{self, PackageType, TrustStore};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use zip::ZipArchive;

const MAX_ARCHIVE_BYTES: usize = 16 * 1024 * 1024;
const MAX_UNPACKED_BYTES: u64 = 32 * 1024 * 1024;
const MAX_ASSET_BYTES: u64 = 2 * 1024 * 1024;
const ENTRY: &str = "assets/agent-pack.json";

#[derive(Debug, PartialEq, Eq)]
pub enum SignedInstallError {
    ArchiveLimit,
    InvalidSignature,
    InvalidPackType,
    InvalidPackManifest,
    AssetLayout,
    UnsafeDestination,
    AlreadyInstalled,
    NotInstalled,
    SharedDependency,
    Filesystem,
    StageRejected,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SignedPackInstallation {
    pub directory: PathBuf,
    pub publisher_id: String,
    pub review: PackReview,
}

fn allowed_asset(path: &str, pack: &AgentPackManifest) -> bool {
    if path == ENTRY {
        return true;
    }
    let Some(rest) = path.strip_prefix("assets/skills/") else {
        return false;
    };
    let Some((id, filename)) = rest.split_once('/') else {
        return false;
    };
    pack.skills.iter().any(|skill| skill == id)
        && matches!(
            filename,
            "SKILL.md" | "ocp.skill.json" | "ocp.discovery.json"
        )
}

fn safe_install_root(root: &Path) -> Result<(), SignedInstallError> {
    let meta = fs::symlink_metadata(root).map_err(|_| SignedInstallError::UnsafeDestination)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(SignedInstallError::UnsafeDestination);
    }
    Ok(())
}

/// Install one trusted signed Plugin as an Agent Pack with staged atomic
/// directory publication and in-memory disabled Registry publication.
/// Caller must supply a protected local install_root and trusted publisher keys.
/// This does NOT activate a pack, install a Windows service, mint a Broker
/// permit, or update the Store/Cloud. Simultaneous installers require an
/// external owner lock; this API is NOT a multi-process transaction.
pub fn install_signed_pack_disabled(
    catalog: &mut AgentPackCatalog,
    archive_bytes: &[u8],
    trust: &TrustStore,
    install_root: &Path,
    connected_mcp: &BTreeSet<McpRequirement>,
) -> Result<SignedPackInstallation, SignedInstallError> {
    if archive_bytes.len() > MAX_ARCHIVE_BYTES {
        return Err(SignedInstallError::ArchiveLimit);
    }
    safe_install_root(install_root)?;

    // Reject archive bombs before invoking the existing signature loader.
    let mut preflight = ZipArchive::new(Cursor::new(archive_bytes))
        .map_err(|_| SignedInstallError::InvalidSignature)?;
    let mut total = 0u64;
    for i in 0..preflight.len() {
        let file = preflight
            .by_index(i)
            .map_err(|_| SignedInstallError::InvalidSignature)?;
        let size = file.size();
        total = total
            .checked_add(size)
            .ok_or(SignedInstallError::ArchiveLimit)?;
        if total > MAX_UNPACKED_BYTES || size > MAX_ASSET_BYTES {
            return Err(SignedInstallError::ArchiveLimit);
        }
        if file
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 == 0o120000)
        {
            return Err(SignedInstallError::AssetLayout);
        }
    }
    drop(preflight);

    let verified = ocp_package_loader::load(archive_bytes, trust)
        .map_err(|_| SignedInstallError::InvalidSignature)?;
    if !matches!(verified.manifest.package_type, PackageType::Plugin)
        || verified.manifest.entry != ENTRY
    {
        return Err(SignedInstallError::InvalidPackType);
    }
    let mut zip = ZipArchive::new(Cursor::new(&verified.archive_bytes))
        .map_err(|_| SignedInstallError::InvalidSignature)?;
    let mut manifest_bytes = Vec::new();
    zip.by_name(ENTRY)
        .map_err(|_| SignedInstallError::InvalidPackManifest)?
        .read_to_end(&mut manifest_bytes)
        .map_err(|_| SignedInstallError::InvalidPackManifest)?;
    let pack = AgentPackManifest::parse(
        std::str::from_utf8(&manifest_bytes)
            .map_err(|_| SignedInstallError::InvalidPackManifest)?,
    )
    .map_err(|_| SignedInstallError::InvalidPackManifest)?;
    if pack.pack_id != verified.manifest.id || pack.version != verified.manifest.version {
        return Err(SignedInstallError::InvalidPackManifest);
    }
    // All declared signed assets must belong to exactly this pack.
    let mut declared = BTreeSet::new();
    for asset in &verified.manifest.assets {
        if !allowed_asset(&asset.path, &pack) {
            return Err(SignedInstallError::AssetLayout);
        }
        if !declared.insert(asset.path.as_str()) {
            return Err(SignedInstallError::AssetLayout);
        }
    }
    if !declared.contains(ENTRY) {
        return Err(SignedInstallError::AssetLayout);
    }
    for id in &pack.skills {
        for required in ["SKILL.md", "ocp.skill.json"] {
            let path = format!("assets/skills/{id}/{required}");
            if !declared.contains(path.as_str()) {
                return Err(SignedInstallError::AssetLayout);
            }
        }
    }
    let target = install_root.join(&pack.pack_id);
    if fs::symlink_metadata(&target).is_ok() {
        return Err(SignedInstallError::AlreadyInstalled);
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| SignedInstallError::Filesystem)?
        .as_nanos();
    let staging = install_root.join(format!(".ocp-pack-stage-{}-{stamp}", std::process::id()));
    fs::create_dir(&staging).map_err(|_| SignedInstallError::Filesystem)?;

    let operation = (|| {
        // Persist the verified manifest beside installed skills so a future
        // trusted inventory can reconstruct a disabled catalog after restart.
        // This file is descriptive only, never an authorization receipt.
        fs::write(staging.join("agent-pack.json"), &manifest_bytes)
            .map_err(|_| SignedInstallError::Filesystem)?;
        // Retain the original signed artifact for trust-store verification on
        // future loads; the JSON snapshot alone must never establish trust.
        fs::write(staging.join("agent-pack.signed.ocp"), archive_bytes)
            .map_err(|_| SignedInstallError::Filesystem)?;
        for asset in &verified.manifest.assets {
            if asset.path == ENTRY {
                continue;
            }
            let relative = asset
                .path
                .strip_prefix("assets/skills/")
                .ok_or(SignedInstallError::AssetLayout)?;
            let destination = staging.join(relative);
            let parent = destination
                .parent()
                .ok_or(SignedInstallError::AssetLayout)?;
            fs::create_dir_all(parent).map_err(|_| SignedInstallError::Filesystem)?;
            let mut content = Vec::new();
            zip.by_name(&asset.path)
                .map_err(|_| SignedInstallError::AssetLayout)?
                .read_to_end(&mut content)
                .map_err(|_| SignedInstallError::Filesystem)?;
            if content.len() as u64 > MAX_ASSET_BYTES {
                return Err(SignedInstallError::ArchiveLimit);
            }
            fs::write(&destination, content).map_err(|_| SignedInstallError::Filesystem)?;
        }
        let mut candidate = catalog.clone();
        let roots = pack
            .skills
            .iter()
            .map(|id| (id.clone(), staging.join(id)))
            .collect::<BTreeMap<_, _>>();
        let review = candidate
            .install_disabled(&pack, &roots, connected_mcp)
            .map_err(|_| SignedInstallError::StageRejected)?;
        // Registry roots refer to staging. Rebuild against the final paths
        // AFTER directory publication; no partly installed metadata on error.
        // A renamed directory is only a source artifact, not an activated pack.
        fs::rename(&staging, &target).map_err(|_| SignedInstallError::Filesystem)?;
        let final_roots = pack
            .skills
            .iter()
            .map(|id| (id.clone(), target.join(id)))
            .collect::<BTreeMap<_, _>>();
        let mut published = catalog.clone();
        let final_review = match published.install_disabled(&pack, &final_roots, connected_mcp) {
            Ok(value) => value,
            Err(_) => {
                let _ = fs::remove_dir_all(&target);
                return Err(SignedInstallError::StageRejected);
            }
        };
        *catalog = published;
        debug_assert_eq!(review.permission_preview, final_review.permission_preview);
        Ok(SignedPackInstallation {
            directory: target,
            publisher_id: verified.manifest.publisher.id,
            review: final_review,
        })
    })();
    if operation.is_err() {
        let _ = fs::remove_dir_all(staging);
    }
    operation
}

/// Rebuild metadata only from an installed, signed archive. Re-verifies each
/// installed skill asset against the signed archive; never restores routing,
/// consent or execution authority. Caller owns the protected install root.
pub fn restore_signed_pack_disabled(
    catalog: &mut AgentPackCatalog,
    install_root: &Path,
    pack_id: &str,
    trust: &TrustStore,
    connected_mcp: &BTreeSet<McpRequirement>,
) -> Result<PackReview, SignedInstallError> {
    safe_install_root(install_root)?;
    // Only accept a canonical single-component identifier.
    if pack_id.is_empty()
        || pack_id == "."
        || pack_id == ".."
        || !pack_id.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
    {
        return Err(SignedInstallError::UnsafeDestination);
    }
    let target = install_root.join(pack_id);
    safe_install_root(&target)?;
    let archive_path = target.join("agent-pack.signed.ocp");
    let archive_meta =
        fs::symlink_metadata(&archive_path).map_err(|_| SignedInstallError::Filesystem)?;
    if !archive_meta.is_file()
        || archive_meta.file_type().is_symlink()
        || archive_meta.len() > MAX_ARCHIVE_BYTES as u64
    {
        return Err(SignedInstallError::ArchiveLimit);
    }
    let archive_bytes = fs::read(&archive_path).map_err(|_| SignedInstallError::Filesystem)?;
    // A signed archive is still untrusted compressed input. Bound the same
    // extraction totals on restart as on first installation.
    let mut preflight = ZipArchive::new(Cursor::new(&archive_bytes))
        .map_err(|_| SignedInstallError::InvalidSignature)?;
    let mut unpacked = 0u64;
    for index in 0..preflight.len() {
        let file = preflight
            .by_index(index)
            .map_err(|_| SignedInstallError::InvalidSignature)?;
        unpacked = unpacked
            .checked_add(file.size())
            .ok_or(SignedInstallError::ArchiveLimit)?;
        if unpacked > MAX_UNPACKED_BYTES || file.size() > MAX_ASSET_BYTES {
            return Err(SignedInstallError::ArchiveLimit);
        }
        if file
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 == 0o120000)
        {
            return Err(SignedInstallError::AssetLayout);
        }
    }
    drop(preflight);
    let verified = ocp_package_loader::load(&archive_bytes, trust)
        .map_err(|_| SignedInstallError::InvalidSignature)?;
    if !matches!(verified.manifest.package_type, PackageType::Plugin)
        || verified.manifest.entry != ENTRY
        || verified.manifest.id != pack_id
    {
        return Err(SignedInstallError::InvalidPackType);
    }
    let mut zip = ZipArchive::new(Cursor::new(&verified.archive_bytes))
        .map_err(|_| SignedInstallError::InvalidSignature)?;
    let mut manifest_bytes = Vec::new();
    zip.by_name(ENTRY)
        .map_err(|_| SignedInstallError::InvalidPackManifest)?
        .take((MAX_MANIFEST_BYTES_FOR_RECOVERY + 1) as u64)
        .read_to_end(&mut manifest_bytes)
        .map_err(|_| SignedInstallError::InvalidPackManifest)?;
    let pack = AgentPackManifest::parse(
        std::str::from_utf8(&manifest_bytes)
            .map_err(|_| SignedInstallError::InvalidPackManifest)?,
    )
    .map_err(|_| SignedInstallError::InvalidPackManifest)?;
    if pack.pack_id != pack_id || pack.version != verified.manifest.version {
        return Err(SignedInstallError::InvalidPackManifest);
    }
    let snapshot = target.join("agent-pack.json");
    let snapshot_meta =
        fs::symlink_metadata(&snapshot).map_err(|_| SignedInstallError::Filesystem)?;
    if !snapshot_meta.is_file()
        || snapshot_meta.file_type().is_symlink()
        || snapshot_meta.len() > MAX_MANIFEST_BYTES_FOR_RECOVERY as u64
    {
        return Err(SignedInstallError::AssetLayout);
    }
    if fs::read(&snapshot).map_err(|_| SignedInstallError::Filesystem)? != manifest_bytes {
        return Err(SignedInstallError::AssetLayout);
    }
    let mut declared = BTreeSet::new();
    let mut total = 0u64;
    for asset in &verified.manifest.assets {
        if !allowed_asset(&asset.path, &pack) || !declared.insert(asset.path.clone()) {
            return Err(SignedInstallError::AssetLayout);
        }
        if asset.path == ENTRY {
            continue;
        }
        let relative = asset
            .path
            .strip_prefix("assets/skills/")
            .ok_or(SignedInstallError::AssetLayout)?;
        let file_path = target.join(relative);
        let parent = file_path.parent().ok_or(SignedInstallError::AssetLayout)?;
        safe_install_root(parent)?;
        let meta = fs::symlink_metadata(&file_path).map_err(|_| SignedInstallError::AssetLayout)?;
        if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > MAX_ASSET_BYTES {
            return Err(SignedInstallError::AssetLayout);
        }
        total = total
            .checked_add(meta.len())
            .ok_or(SignedInstallError::ArchiveLimit)?;
        if total > MAX_UNPACKED_BYTES {
            return Err(SignedInstallError::ArchiveLimit);
        }
        let mut signed = Vec::new();
        zip.by_name(&asset.path)
            .map_err(|_| SignedInstallError::AssetLayout)?
            .take(MAX_ASSET_BYTES + 1)
            .read_to_end(&mut signed)
            .map_err(|_| SignedInstallError::AssetLayout)?;
        if signed != fs::read(file_path).map_err(|_| SignedInstallError::Filesystem)? {
            return Err(SignedInstallError::AssetLayout);
        }
    }
    if !declared.contains(ENTRY) {
        return Err(SignedInstallError::AssetLayout);
    }
    for skill in &pack.skills {
        for required in ["SKILL.md", "ocp.skill.json"] {
            if !declared.contains(&format!("assets/skills/{skill}/{required}")) {
                return Err(SignedInstallError::AssetLayout);
            }
        }
    }
    // Signed manifest is an allowlist, not merely a digest list. A local
    // attacker must not smuggle an unlisted executable/tool definition into
    // the installed directory between runs.
    for entry in fs::read_dir(&target).map_err(|_| SignedInstallError::Filesystem)? {
        let entry = entry.map_err(|_| SignedInstallError::Filesystem)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind =
            fs::symlink_metadata(entry.path()).map_err(|_| SignedInstallError::AssetLayout)?;
        if name == "agent-pack.json" || name == "agent-pack.signed.ocp" {
            if !kind.is_file() || kind.file_type().is_symlink() {
                return Err(SignedInstallError::AssetLayout);
            }
            continue;
        }
        if !pack.skills.contains(&name) || !kind.is_dir() || kind.file_type().is_symlink() {
            return Err(SignedInstallError::AssetLayout);
        }
        for child in fs::read_dir(entry.path()).map_err(|_| SignedInstallError::Filesystem)? {
            let child = child.map_err(|_| SignedInstallError::Filesystem)?;
            let child_name = child.file_name().to_string_lossy().into_owned();
            let signed_name = format!("assets/skills/{name}/{child_name}");
            let meta =
                fs::symlink_metadata(child.path()).map_err(|_| SignedInstallError::AssetLayout)?;
            if !declared.contains(&signed_name) || !meta.is_file() || meta.file_type().is_symlink()
            {
                return Err(SignedInstallError::AssetLayout);
            }
        }
    }
    let roots = pack
        .skills
        .iter()
        .map(|id| (id.clone(), target.join(id)))
        .collect::<BTreeMap<_, _>>();
    let mut staged = catalog.clone();
    let review = staged
        .install_disabled(&pack, &roots, connected_mcp)
        .map_err(|_| SignedInstallError::StageRejected)?;
    *catalog = staged;
    Ok(review)
}

/// Discover all signed installations from a protected install directory.
/// Only canonical Pack directories are considered; transient staging/retired
/// directories are excluded. Any invalid signed Pack aborts the whole restore,
/// and the caller's catalog remains unchanged.
pub fn restore_all_signed_packs_disabled(
    catalog: &mut AgentPackCatalog,
    install_root: &Path,
    trust: &TrustStore,
    connected_mcp: &BTreeSet<McpRequirement>,
) -> Result<Vec<String>, SignedInstallError> {
    safe_install_root(install_root)?;
    let mut pack_ids = Vec::new();
    for item in fs::read_dir(install_root).map_err(|_| SignedInstallError::Filesystem)? {
        let item = item.map_err(|_| SignedInstallError::Filesystem)?;
        let name = item.file_name().to_string_lossy().into_owned();
        if name.starts_with(".ocp-pack-stage-") || name.starts_with(".ocp-pack-retired-") {
            continue;
        }
        let kind = fs::symlink_metadata(item.path()).map_err(|_| SignedInstallError::Filesystem)?;
        if !kind.is_dir() || kind.file_type().is_symlink() {
            return Err(SignedInstallError::UnsafeDestination);
        }
        // Unrecognized directories are not trusted Pack inventories.
        if !item.path().join("agent-pack.signed.ocp").exists() {
            return Err(SignedInstallError::AssetLayout);
        }
        pack_ids.push(name);
    }
    pack_ids.sort();
    let mut candidate = catalog.clone();
    for id in &pack_ids {
        restore_signed_pack_disabled(&mut candidate, install_root, id, trust, connected_mcp)?;
    }
    *catalog = candidate;
    Ok(pack_ids)
}

const MAX_MANIFEST_BYTES_FOR_RECOVERY: usize = 64 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub struct SignedPackRemoval {
    pub removed: bool,
    /// Retired source directory remains outside the active package namespace
    /// because Windows file locks prevented immediate cleanup.
    pub cleanup_pending: bool,
}

/// Remove a previously installed signed Pack without orphaning a Skill shared
/// by another Pack. The on-disk archive is re-verified before the mutation.
/// This is a *local Owner-controlled operation*, not an untrusted IPC handler.
/// The caller must serialize installs/uninstalls and protect the directory ACL.
pub fn uninstall_signed_pack_disabled(
    catalog: &mut AgentPackCatalog,
    install_root: &Path,
    pack_id: &str,
    trust: &TrustStore,
) -> Result<SignedPackRemoval, SignedInstallError> {
    if catalog.get_review(pack_id).is_none() {
        return Err(SignedInstallError::NotInstalled);
    }
    let target = install_root.join(pack_id);
    // Uninstall must work while connectors are offline. The declared targets
    // are only used to revalidate the archived manifest, not to authorize MCP.
    let descriptor = fs::read_to_string(target.join("agent-pack.json"))
        .map_err(|_| SignedInstallError::InvalidPackManifest)?;
    let pack = AgentPackManifest::parse(&descriptor)
        .map_err(|_| SignedInstallError::InvalidPackManifest)?;
    let declared_targets = pack.mcp_tools.iter().cloned().collect();
    let mut verifier = AgentPackCatalog::default();
    restore_signed_pack_disabled(
        &mut verifier,
        install_root,
        pack_id,
        trust,
        &declared_targets,
    )?;
    if catalog.would_orphan_shared_source(pack_id, &target) {
        return Err(SignedInstallError::SharedDependency);
    }
    let mut staged = catalog.clone();
    staged
        .uninstall(pack_id)
        .map_err(|_| SignedInstallError::StageRejected)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| SignedInstallError::Filesystem)?
        .as_nanos();
    let retired = install_root.join(format!(".ocp-pack-retired-{}-{stamp}", std::process::id()));
    fs::rename(&target, &retired).map_err(|_| SignedInstallError::Filesystem)?;
    // Once renamed out of the active namespace, the catalog cannot route it.
    *catalog = staged;
    let cleanup_pending = fs::remove_dir_all(&retired).is_err();
    Ok(SignedPackRemoval {
        removed: true,
        cleanup_pending,
    })
}
