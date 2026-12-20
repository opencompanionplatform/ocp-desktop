//! QA-only Store -> Native signed Agent Pack installation boundary.
//! Requires a redeemed Store download and native verified Marketplace trust.
//! No renderer path, implicit grant, routing enable, or user credential access.
#![forbid(unsafe_code)]

use crate::cloud_package::{self, TrustEvidence};
use ocp_agent_pack::{
    catalog::AgentPackCatalog,
    owner_lock::try_lock_pack_root,
    signed_install::{install_signed_pack_disabled, restore_all_signed_packs_disabled},
    update::{recover_all_interrupted_updates, update_signed_pack_without_expansion},
};
use ocp_package_loader::{self, PackageType};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs, io::Read, path::Path};

pub struct Installed {
    pub id: String,
    pub version: String,
    pub already_installed: bool,
}

/// Runtime-visible, metadata-only inventory. Each call re-verifies the
/// signed bytes and reconstructs a disabled catalog; no execution handles
/// or Broker permits are returned to the Desktop/UI.
pub fn inspect(
    root: &Path,
    marketplace_bundle_json: &str,
) -> Result<(Vec<String>, TrustEvidence), String> {
    let _owner_lock =
        try_lock_pack_root(root).map_err(|_| "Agent Pack inventory locked or unsafe")?;
    let trust_root = root.parent().ok_or("Agent Pack root invalid")?;
    let (trust, evidence) = cloud_package::trust(trust_root, marketplace_bundle_json)?;
    let connected = BTreeSet::new();
    recover_all_interrupted_updates(root, &trust, &connected)
        .map_err(|_| "Agent Pack recovery rejected")?;
    let mut catalog = AgentPackCatalog::default();
    let ids = restore_all_signed_packs_disabled(&mut catalog, root, &trust, &connected)
        .map_err(|_| "Agent Pack signed inventory rejected")?;
    if ids
        .iter()
        .any(|id| catalog.routing_enabled(id) || catalog.execution_enabled(id))
    {
        return Err("Agent Pack inventory unexpectedly enabled".into());
    }
    Ok((ids, evidence))
}

pub fn install(
    source: &Path,
    root: &Path,
    expected_sha256: &str,
    expected_signature_key_id: &str,
    expected_signature: &str,
    marketplace_bundle_json: &str,
) -> Result<(Installed, TrustEvidence), String> {
    if expected_sha256.len() != 64 || !expected_sha256.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("Invalid expected package digest".into());
    }
    let bytes = fs::read(source).map_err(|_| "Agent Pack source unavailable")?;
    if bytes.len() > 16 * 1024 * 1024 {
        return Err("Agent Pack archive too large".into());
    }
    if format!("{:x}", Sha256::digest(&bytes)) != expected_sha256.to_ascii_lowercase() {
        return Err("Agent Pack SHA-256 mismatch".into());
    }
    let metadata = fs::symlink_metadata(root).map_err(|_| "Agent Pack root unavailable")?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err("Unsafe Agent Pack root".into());
    }
    let trust_state_root = root.parent().ok_or("Agent Pack trust root missing")?;
    let trust_meta =
        fs::symlink_metadata(trust_state_root).map_err(|_| "Agent Pack trust root unavailable")?;
    if !trust_meta.is_dir() || trust_meta.file_type().is_symlink() {
        return Err("Unsafe trust root".into());
    }
    // Shared with the QA operator: neither route may race a filesystem swap.
    let _owner_lock = try_lock_pack_root(root)
        .map_err(|_| "Agent Pack operation already active or unsafe root")?;
    let (trust, evidence) = cloud_package::trust(trust_state_root, marketplace_bundle_json)?;
    let verified =
        ocp_package_loader::load(&bytes, &trust).map_err(|_| "Agent Pack signature rejected")?;
    if !matches!(verified.manifest.package_type, PackageType::Plugin)
        || verified.manifest.entry != "assets/agent-pack.json"
        || verified.manifest.signature.key_id != expected_signature_key_id
        || verified.manifest.signature.value != expected_signature
    {
        return Err("Agent Pack identity or detached signature mismatch".into());
    }
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&verified.archive_bytes))
        .map_err(|_| "Agent Pack archive invalid")?;
    let mut manifest_bytes = Vec::new();
    zip.by_name("assets/agent-pack.json")
        .map_err(|_| "Agent Pack manifest missing")?
        .take(65537)
        .read_to_end(&mut manifest_bytes)
        .map_err(|_| "Agent Pack manifest invalid")?;
    let manifest = ocp_agent_pack::AgentPackManifest::parse(
        std::str::from_utf8(&manifest_bytes).map_err(|_| "Invalid Agent Pack manifest encoding")?,
    )
    .map_err(|_| "Invalid Agent Pack manifest")?;
    if manifest.pack_id != verified.manifest.id || manifest.version != verified.manifest.version {
        return Err("Agent Pack manifest identity mismatch".into());
    }

    // Only signed archives are admissible into the disabled catalog.
    let connected = BTreeSet::new();
    recover_all_interrupted_updates(root, &trust, &connected)
        .map_err(|_| "Interrupted Agent Pack recovery failed")?;
    let mut catalog = AgentPackCatalog::default();
    restore_all_signed_packs_disabled(&mut catalog, root, &trust, &connected)
        .map_err(|_| "Installed Agent Pack inventory invalid")?;
    let id = manifest.pack_id.clone();
    let version = manifest.version.clone();
    let existing = root.join(&id).join("agent-pack.signed.ocp");
    let already_installed = if existing.exists() {
        let original = fs::read(&existing).map_err(|_| "Installed archive unavailable")?;
        if original == bytes {
            true
        } else {
            let old_manifest = fs::read_to_string(root.join(&id).join("agent-pack.json"))
                .map_err(|_| "Installed manifest unavailable")?;
            let prior = ocp_agent_pack::AgentPackManifest::parse(&old_manifest)
                .map_err(|_| "Installed manifest invalid")?;
            let previous_version =
                semver::Version::parse(&prior.version).map_err(|_| "Invalid installed version")?;
            let proposed_version =
                semver::Version::parse(&version).map_err(|_| "Invalid requested version")?;
            if proposed_version <= previous_version {
                return Err("Agent Pack downgrade or same-version replacement denied".into());
            }
            update_signed_pack_without_expansion(
                &mut catalog,
                root,
                &id,
                &bytes,
                &trust,
                &connected,
            )
            .map_err(|_| "Agent Pack update rejected")?;
            false
        }
    } else {
        install_signed_pack_disabled(&mut catalog, &bytes, &trust, root, &connected)
            .map_err(|_| "Agent Pack signed install rejected")?;
        false
    };
    if catalog.get_review(&id).is_none() || catalog.execution_enabled(&id) {
        return Err("Agent Pack failed disabled-state verification".into());
    }
    Ok((
        Installed {
            id,
            version,
            already_installed,
        },
        evidence,
    ))
}
