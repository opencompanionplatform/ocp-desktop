//! Transactional **in-memory** Agent Pack staging into the existing
//! metadata-only Skill Registry. No files are installed or executed, no
//! permissions are granted, and all new Skills remain disabled.
use crate::{review_pack, AgentPackManifest, McpRequirement, PackError, PackReview};
use ocp_skill_capability::CapabilityManifest;
use ocp_skill_registry::SkillRegistry;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackInstallError {
    Manifest(PackError),
    MissingSource(String),
    RegistryRejected(String),
    PolicyUnavailable(String),
    PolicyRejected(String),
    DependencyUnavailable,
}

/// Stage all reviewed dependencies on a **clone**, then swap once.
/// This is metadata-only, process-local atomicity, not a durable package
/// installer or consent workflow. Other OS processes observe nothing.
pub fn install_pack_disabled(
    registry: &mut SkillRegistry,
    pack: &AgentPackManifest,
    source_roots: &BTreeMap<String, PathBuf>,
    connected_mcp: &BTreeSet<McpRequirement>,
) -> Result<PackReview, PackInstallError> {
    let mut staged = registry.clone();
    let mut policies = BTreeMap::new();
    // The manifest is untrusted; reparse validation before accessing paths.
    let text = serde_json::to_string(pack)
        .map_err(|_| PackInstallError::Manifest(PackError::InvalidJson))?;
    let parsed = AgentPackManifest::parse(&text).map_err(PackInstallError::Manifest)?;
    for id in &parsed.skills {
        if staged.get(id).is_none() {
            let root = source_roots
                .get(id)
                .ok_or_else(|| PackInstallError::MissingSource(id.clone()))?;
            staged
                .install(root)
                .map_err(|_| PackInstallError::RegistryRejected(id.clone()))?;
            // A staged pack cannot enable newly imported Skills implicitly.
            staged
                .set_enabled(id, false)
                .map_err(|_| PackInstallError::RegistryRejected(id.clone()))?;
        } else {
            // Re-read the actual metadata and ensure no policy drift occurred.
            // The existing registry rejects changed policy ceilings until a
            // separate review; a preview must not use a different policy.
            let root = staged
                .get(id)
                .expect("checked existing skill")
                .metadata
                .root
                .clone();
            staged
                .install(&root)
                .map_err(|_| PackInstallError::RegistryRejected(id.clone()))?;
            // A second Pack cannot smuggle different bytes under an existing
            // Skill ID. Registry indexes would otherwise keep the first policy
            // while the second signed artifact contains different content.
            if let Some(other_root) = source_roots.get(id) {
                for file in ["SKILL.md", "ocp.skill.json", "ocp.discovery.json"] {
                    let checked = |base: &std::path::Path| -> Result<Option<Vec<u8>>, ()> {
                        let directory = fs::symlink_metadata(base).map_err(|_| ())?;
                        if !directory.is_dir() || directory.file_type().is_symlink() {
                            return Err(());
                        }
                        let path = base.join(file);
                        match fs::symlink_metadata(&path) {
                            Ok(meta)
                                if meta.is_file()
                                    && !meta.file_type().is_symlink()
                                    && meta.len() <= 2 * 1024 * 1024 =>
                            {
                                fs::read(path).map(Some).map_err(|_| ())
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                            _ => Err(()),
                        }
                    };
                    let original = checked(&root)
                        .map_err(|_| PackInstallError::RegistryRejected(id.clone()))?;
                    let proposed = checked(other_root)
                        .map_err(|_| PackInstallError::RegistryRejected(id.clone()))?;
                    if original != proposed {
                        return Err(PackInstallError::RegistryRejected(id.clone()));
                    }
                }
            }
        }
        let entry = staged
            .get(id)
            .ok_or_else(|| PackInstallError::MissingSource(id.clone()))?;
        let policy_path = entry.metadata.root.join("ocp.skill.json");
        let stat = fs::symlink_metadata(&policy_path)
            .map_err(|_| PackInstallError::PolicyUnavailable(id.clone()))?;
        if !stat.is_file() || stat.file_type().is_symlink() || stat.len() > 64 * 1024 {
            return Err(PackInstallError::PolicyUnavailable(id.clone()));
        }
        let policy_text = fs::read_to_string(&policy_path)
            .map_err(|_| PackInstallError::PolicyUnavailable(id.clone()))?;
        let policy = CapabilityManifest::parse(&policy_text, id)
            .map_err(|_| PackInstallError::PolicyRejected(id.clone()))?;
        policies.insert(id.clone(), policy);
    }
    let preview =
        review_pack(&parsed, &policies, connected_mcp).map_err(PackInstallError::Manifest)?;
    if !preview.ready_for_review {
        return Err(PackInstallError::DependencyUnavailable);
    }
    // Only metadata visibility may change. No Broker grant, execution,
    // package-write operation, external call or auto-enabling occurs here.
    *registry = staged;
    Ok(preview)
}
