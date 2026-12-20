//! Metadata-only Agent Pack catalog with reference-safe uninstall and no
//! automatic capability grants, privileged writes or external effects.
use crate::lifecycle::{install_pack_disabled, PackInstallError};
use crate::{expanded_permissions, AgentPackManifest, McpRequirement, PackReview};
use ocp_skill_registry::SkillRegistry;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[derive(Debug, Clone)]
struct InstalledPack {
    manifest: AgentPackManifest,
    review: PackReview,
    routing_enabled: bool,
}

/// Does not persist registry state or install a signed package on disk.
/// Owner runtime integration and consent are separate Sprint 5 gates.
#[derive(Debug, Clone, Default)]
pub struct AgentPackCatalog {
    registry: SkillRegistry,
    packs: BTreeMap<String, InstalledPack>,
    pack_owned_skills: BTreeSet<String>,
    preexisting_enabled: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackCatalogError {
    AlreadyInstalled,
    Stage(PackInstallError),
    NotFound,
    UpdateNeedsIndependentReview,
}

impl AgentPackCatalog {
    pub fn new(registry: SkillRegistry) -> Self {
        Self {
            registry,
            ..Self::default()
        }
    }

    /// Rehydrate an externally supplied, revalidated Pack inventory.
    /// Manifests and Skill roots MUST be supplied by a trusted package
    /// inventory. Nothing is deserialized into an enabled/authorized state.
    /// Any missing, changed, or untrusted dependency aborts the entire restore.
    pub fn restore_disabled(
        base_registry: SkillRegistry,
        manifests: &[AgentPackManifest],
        source_roots: &BTreeMap<String, PathBuf>,
        connected_mcp: &BTreeSet<McpRequirement>,
    ) -> Result<Self, PackCatalogError> {
        let mut catalog = Self::new(base_registry);
        for manifest in manifests {
            catalog.install_disabled(manifest, source_roots, connected_mcp)?;
        }
        Ok(catalog)
    }

    pub fn registry(&self) -> &SkillRegistry {
        &self.registry
    }

    pub fn get_review(&self, id: &str) -> Option<&PackReview> {
        self.packs.get(id).map(|pack| &pack.review)
    }

    pub fn len(&self) -> usize {
        self.packs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.packs.is_empty()
    }

    /// Membership is descriptive only, not a permit or execution approval.
    pub fn contains_skill(&self, pack_id: &str, skill_id: &str) -> bool {
        self.packs
            .get(pack_id)
            .is_some_and(|pack| pack.manifest.skills.iter().any(|id| id == skill_id))
    }

    /// Conservative deletion guard for signed on-disk Packages. Another Pack
    /// must not be left referencing a Skill rooted in the removed directory.
    pub fn would_orphan_shared_source(&self, pack_id: &str, directory: &std::path::Path) -> bool {
        let Some(pack) = self.packs.get(pack_id) else {
            return false;
        };
        pack.manifest.skills.iter().any(|skill| {
            self.registry
                .get(skill)
                .is_some_and(|entry| entry.metadata.root.starts_with(directory))
                && self.packs.iter().any(|(other_id, other)| {
                    other_id != pack_id && other.manifest.skills.contains(skill)
                })
        })
    }

    pub fn install_disabled(
        &mut self,
        manifest: &AgentPackManifest,
        source_roots: &BTreeMap<String, PathBuf>,
        connected_mcp: &BTreeSet<McpRequirement>,
    ) -> Result<PackReview, PackCatalogError> {
        if self.packs.contains_key(&manifest.pack_id) {
            // Updating or expanding rights requires a separate review path.
            return Err(PackCatalogError::UpdateNeedsIndependentReview);
        }
        let mut candidate = self.clone();
        for id in &manifest.skills {
            if !candidate.pack_owned_skills.contains(id)
                && candidate.registry.get(id).is_some_and(|s| s.enabled)
            {
                candidate.preexisting_enabled.insert(id.clone());
            }
        }
        let originally_absent = manifest
            .skills
            .iter()
            .filter(|id| candidate.registry.get(id).is_none())
            .cloned()
            .collect::<BTreeSet<_>>();
        let review = install_pack_disabled(
            &mut candidate.registry,
            manifest,
            source_roots,
            connected_mcp,
        )
        .map_err(PackCatalogError::Stage)?;
        candidate.pack_owned_skills.extend(originally_absent);
        candidate.packs.insert(
            manifest.pack_id.clone(),
            InstalledPack {
                manifest: manifest.clone(),
                review: review.clone(),
                routing_enabled: false,
            },
        );
        // Atomic in this process: no partial catalog state on failure.
        *self = candidate;
        Ok(review)
    }

    /// An update with new permissions or MCP targets fails closed for an
    /// independent re-review. This API cannot approve its own expansion.
    pub fn update_without_expansion(
        &mut self,
        manifest: &AgentPackManifest,
        source_roots: &BTreeMap<String, PathBuf>,
        connected_mcp: &BTreeSet<McpRequirement>,
    ) -> Result<PackReview, PackCatalogError> {
        let old = self
            .packs
            .get(&manifest.pack_id)
            .ok_or(PackCatalogError::NotFound)?
            .clone();
        if old.manifest.skills != manifest.skills || old.manifest.mcp_tools != manifest.mcp_tools {
            return Err(PackCatalogError::UpdateNeedsIndependentReview);
        }
        let mut candidate = self.clone();
        let newly_added = manifest
            .skills
            .iter()
            .filter(|id| candidate.registry.get(id).is_none())
            .cloned()
            .collect::<BTreeSet<_>>();
        let preview = install_pack_disabled(
            &mut candidate.registry,
            manifest,
            source_roots,
            connected_mcp,
        )
        .map_err(PackCatalogError::Stage)?;
        if !expanded_permissions(&old.review, &preview).is_empty() {
            return Err(PackCatalogError::UpdateNeedsIndependentReview);
        }
        candidate.pack_owned_skills.extend(newly_added);
        candidate.packs.insert(
            manifest.pack_id.clone(),
            InstalledPack {
                manifest: manifest.clone(),
                review: preview.clone(),
                // Require a fresh user review after any signed update.
                routing_enabled: false,
            },
        );
        for id in &old.manifest.skills {
            if manifest.skills.contains(id) || !candidate.pack_owned_skills.contains(id) {
                continue;
            }
            if candidate
                .packs
                .values()
                .any(|p| p.manifest.skills.contains(id))
            {
                continue;
            }
            candidate.registry.uninstall(id);
            candidate.pack_owned_skills.remove(id);
        }
        candidate
            .reconcile_for(&manifest.skills)
            .map_err(PackCatalogError::Stage)?;
        *self = candidate;
        Ok(preview)
    }

    pub fn uninstall(&mut self, pack_id: &str) -> Result<(), PackCatalogError> {
        let mut next = self.clone();
        let installed = next
            .packs
            .remove(pack_id)
            .ok_or(PackCatalogError::NotFound)?;
        for skill in &installed.manifest.skills {
            if !next.pack_owned_skills.contains(skill) {
                continue;
            }
            if next
                .packs
                .values()
                .any(|p| p.manifest.skills.contains(skill))
            {
                continue; // Another installed pack still depends on this Skill.
            }
            next.registry.uninstall(skill);
            next.pack_owned_skills.remove(skill);
        }
        next.reconcile_for(&installed.manifest.skills)
            .map_err(PackCatalogError::Stage)?;
        *self = next;
        Ok(())
    }

    /// A user-facing preference only: affects Router/Trigger visibility, not
    /// authorization. The Capability Broker still checks each action.
    pub fn set_routing_enabled(
        &mut self,
        pack_id: &str,
        enabled: bool,
    ) -> Result<(), PackCatalogError> {
        let mut next = self.clone();
        let record = next
            .packs
            .get_mut(pack_id)
            .ok_or(PackCatalogError::NotFound)?;
        let affected = record.manifest.skills.clone();
        record.routing_enabled = enabled;
        next.reconcile_for(&affected)
            .map_err(PackCatalogError::Stage)?;
        *self = next;
        Ok(())
    }

    pub fn routing_enabled(&self, pack_id: &str) -> bool {
        self.packs.get(pack_id).is_some_and(|p| p.routing_enabled)
    }

    fn reconcile_for(&mut self, affected: &[String]) -> Result<(), PackInstallError> {
        for id in affected {
            if self.registry.get(id).is_none() {
                continue;
            }
            let visible = self.preexisting_enabled.contains(id)
                || self
                    .packs
                    .values()
                    .any(|p| p.routing_enabled && p.manifest.skills.contains(id));
            self.registry
                .set_enabled(id, visible)
                .map_err(|_| PackInstallError::RegistryRejected(id.clone()))?;
        }
        Ok(())
    }

    /// All new Pack entries remain disabled until a future independently
    /// approved Broker/consent flow. Metadata previews never issue grants.
    pub fn execution_enabled(&self, _pack_id: &str) -> bool {
        false
    }
}
