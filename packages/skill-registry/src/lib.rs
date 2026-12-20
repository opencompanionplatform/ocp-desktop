//! OCP metadata-only Skill Registry — Sprint 0.5C.
//!
//! Uses existing Agent Skills loader and capability-policy validator. A
//! discovery sidecar NEVER grants authority or executes a Skill.
//!
//! Binding contract: ocp-architecture/06-api/SKILL_REGISTRY_API.md.
//! Architecture: ADR-0059, TD-011 (resolved).

#![forbid(unsafe_code)]

use ocp_local_router::{ActionCatalog, ActionDescriptor, ActionSource};
use ocp_skill_capability::CapabilityManifest;
use ocp_skill_loader::{load_metadata, SkillMetadata};
use ocp_trigger_registry::{TriggerMode, TriggerRegistration, TriggerRegistry};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::Path;

const DISCOVERY_FILE: &str = "ocp.discovery.json";
const POLICY_FILE: &str = "ocp.skill.json";
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
const MAX_ACTIONS: usize = 64;
const MAX_TRIGGERS: usize = 128;
const DISCOVERY_SCHEMA: &str = "ocp.discovery/1";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DiscoveryManifest {
    schema: String,
    skill_id: String,
    #[serde(default)]
    actions: Vec<ActionHint>,
    #[serde(default)]
    triggers: Vec<TriggerHint>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ActionHint {
    name: String,
    description: String,
    #[serde(default)]
    keywords: Vec<String>,
    #[serde(default)]
    requires_reasoning: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TriggerHint {
    event_type: String,
    action: String,
    mode: TriggerMode,
}

/// A registered Skill is metadata, NOT an executable capability grant.
#[derive(Debug, Clone)]
pub struct RegisteredSkill {
    pub metadata: SkillMetadata,
    pub enabled: bool,
    policy: Option<CapabilityManifest>,
    discovery: Option<DiscoveryManifest>,
}

/// Registry indexes are fully materialized at install/enable/uninstall time,
/// so routing on the hot path never reads the filesystem.
#[derive(Debug, Clone, Default)]
pub struct SkillRegistry {
    skills: BTreeMap<String, RegisteredSkill>,
    actions: ActionCatalog,
    triggers: TriggerRegistry,
}

impl SkillRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn get(&self, skill_id: &str) -> Option<&RegisteredSkill> {
        self.skills.get(skill_id)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.skills.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
    }

    #[must_use]
    pub fn actions(&self) -> &ActionCatalog {
        &self.actions
    }

    #[must_use]
    pub fn triggers(&self) -> &TriggerRegistry {
        &self.triggers
    }

    /// Install or update metadata from a reviewed local package directory.
    ///
    /// New skills start disabled. Updating a skill preserves its enabled state
    /// only if the static security policy is unchanged. Any policy change is
    /// refused until handled by a separate approval workflow.
    ///
    /// This operation is transactional: no state is mutated on failure.
    pub fn install(&mut self, root: impl AsRef<Path>) -> Result<(), SkillRegistryError> {
        let metadata = load_metadata(root.as_ref())
            .map_err(|error| SkillRegistryError::InvalidSkill(error.to_string()))?;
        let policy_text = read_optional_manifest(&metadata.root, POLICY_FILE)?;
        let policy = policy_text
            .as_deref()
            .map(|json| {
                CapabilityManifest::parse(json, &metadata.name)
                    .map_err(|error| SkillRegistryError::InvalidPolicy(error.to_string()))
            })
            .transpose()?;

        let discovery_text = read_optional_manifest(&metadata.root, DISCOVERY_FILE)?;
        let discovery = discovery_text
            .as_deref()
            .map(|json| parse_discovery(json, &metadata.name))
            .transpose()?;

        if discovery
            .as_ref()
            .is_some_and(|value| !value.actions.is_empty())
            && policy.is_none()
        {
            return Err(SkillRegistryError::MissingPolicy(metadata.name));
        }

        let prior = self.skills.get(&metadata.name);
        if prior.is_some_and(|skill| skill.policy != policy) {
            return Err(SkillRegistryError::PolicyChangeRequiresReview(
                metadata.name,
            ));
        }
        let enabled = prior.is_some_and(|skill| skill.enabled);

        let mut proposed = self.skills.clone();
        proposed.insert(
            metadata.name.clone(),
            RegisteredSkill {
                metadata,
                enabled,
                policy,
                discovery,
            },
        );
        self.commit(proposed)
    }

    /// Enable/disable only changes routing visibility. It never grants any
    /// runtime capability and never invokes a Skill.
    pub fn set_enabled(&mut self, skill_id: &str, enabled: bool) -> Result<(), SkillRegistryError> {
        let mut proposed = self.skills.clone();
        let skill = proposed
            .get_mut(skill_id)
            .ok_or_else(|| SkillRegistryError::UnknownSkill(skill_id.to_owned()))?;
        skill.enabled = enabled;
        self.commit(proposed)
    }

    pub fn uninstall(&mut self, skill_id: &str) -> bool {
        if !self.skills.contains_key(skill_id) {
            return false;
        }
        let mut proposed = self.skills.clone();
        proposed.remove(skill_id);
        // An index rebuild cannot fail when only removing a validated entry.
        self.commit(proposed).expect("valid index after removal");
        true
    }

    fn commit(
        &mut self,
        proposed: BTreeMap<String, RegisteredSkill>,
    ) -> Result<(), SkillRegistryError> {
        let (actions, triggers) = rebuild_indexes(&proposed)?;
        self.skills = proposed;
        self.actions = actions;
        self.triggers = triggers;
        Ok(())
    }
}

fn parse_discovery(
    json: &str,
    expected_skill_id: &str,
) -> Result<DiscoveryManifest, SkillRegistryError> {
    let manifest: DiscoveryManifest = serde_json::from_str(json)
        .map_err(|error| SkillRegistryError::InvalidDiscovery(error.to_string()))?;
    if manifest.schema != DISCOVERY_SCHEMA {
        return Err(SkillRegistryError::InvalidDiscovery(format!(
            "unsupported discovery schema: {}",
            manifest.schema
        )));
    }
    if manifest.skill_id != expected_skill_id {
        return Err(SkillRegistryError::IdentityMismatch {
            expected: expected_skill_id.to_owned(),
            actual: manifest.skill_id,
        });
    }
    if manifest.actions.len() > MAX_ACTIONS || manifest.triggers.len() > MAX_TRIGGERS {
        return Err(SkillRegistryError::InvalidDiscovery(
            "too many actions or triggers".to_owned(),
        ));
    }
    let mut seen = BTreeSet::new();
    for action in &manifest.actions {
        if !valid_action_name(&action.name)
            || action.description.trim().is_empty()
            || action.description.len() > 2048
            || action.keywords.len() > 16
            || action.keywords.iter().any(|kw| kw.len() > 128)
            || !seen.insert(action.name.as_str())
        {
            return Err(SkillRegistryError::InvalidDiscovery(format!(
                "invalid or duplicate action: {}",
                action.name
            )));
        }
    }
    let mut validation = TriggerRegistry::new();
    for trigger in &manifest.triggers {
        if !seen.contains(trigger.action.as_str()) {
            return Err(SkillRegistryError::InvalidTrigger(format!(
                "trigger refers to missing action: {}",
                trigger.action
            )));
        }
        validation
            .register(TriggerRegistration {
                skill_id: manifest.skill_id.clone(),
                action_id: trigger.action.clone(),
                event_type: trigger.event_type.clone(),
                mode: trigger.mode,
            })
            .map_err(|error| SkillRegistryError::InvalidTrigger(error.to_string()))?;
    }
    Ok(manifest)
}

fn valid_action_name(name: &str) -> bool {
    name.len() <= 64
        && !name.is_empty()
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn read_optional_manifest(root: &Path, name: &str) -> Result<Option<String>, SkillRegistryError> {
    let path = root.join(name);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(value) => value,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(SkillRegistryError::Io(error.to_string())),
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(SkillRegistryError::UnsafeFile(name.to_owned()));
    }
    if metadata.len() > MAX_MANIFEST_BYTES {
        return Err(SkillRegistryError::UnsafeFile(format!("{name}: too large")));
    }
    let text =
        fs::read_to_string(&path).map_err(|error| SkillRegistryError::Io(error.to_string()))?;
    if text.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(SkillRegistryError::UnsafeFile(format!("{name}: too large")));
    }
    Ok(Some(text))
}

fn rebuild_indexes(
    skills: &BTreeMap<String, RegisteredSkill>,
) -> Result<(ActionCatalog, TriggerRegistry), SkillRegistryError> {
    let mut actions = ActionCatalog::new();
    let mut triggers = TriggerRegistry::new();

    for (id, skill) in skills {
        if !skill.enabled {
            continue;
        }
        let Some(discovery) = &skill.discovery else {
            continue;
        };

        for action in &discovery.actions {
            actions
                .register(ActionDescriptor {
                    action_id: format!("{id}.{}", action.name),
                    description: action.description.clone(),
                    keywords: action.keywords.clone(),
                    source: ActionSource::Skill,
                    requires_reasoning: action.requires_reasoning,
                })
                .map_err(|error| SkillRegistryError::Index(error.to_string()))?;
        }
        for trigger in &discovery.triggers {
            triggers
                .register(TriggerRegistration {
                    skill_id: id.clone(),
                    action_id: trigger.action.clone(),
                    event_type: trigger.event_type.clone(),
                    mode: trigger.mode,
                })
                .map_err(|error| SkillRegistryError::Index(error.to_string()))?;
        }
    }
    Ok((actions, triggers))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillRegistryError {
    Io(String),
    InvalidSkill(String),
    UnsafeFile(String),
    InvalidDiscovery(String),
    InvalidPolicy(String),
    IdentityMismatch { expected: String, actual: String },
    MissingPolicy(String),
    PolicyChangeRequiresReview(String),
    InvalidTrigger(String),
    UnknownSkill(String),
    Index(String),
}
impl fmt::Display for SkillRegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => write!(f, "I/O: {message}"),
            Self::InvalidSkill(message) => write!(f, "invalid SKILL.md: {message}"),
            Self::UnsafeFile(message) => write!(f, "unsafe manifest file: {message}"),
            Self::InvalidDiscovery(message) => write!(f, "invalid discovery manifest: {message}"),
            Self::InvalidPolicy(message) => write!(f, "invalid security policy: {message}"),
            Self::IdentityMismatch { expected, actual } => write!(
                f,
                "skill identity mismatch: expected {expected}, got {actual}"
            ),
            Self::MissingPolicy(id) => {
                write!(f, "routable Skill {id} requires a reviewed security policy")
            }
            Self::PolicyChangeRequiresReview(id) => {
                write!(f, "skill {id} policy changed; separate review required")
            }
            Self::InvalidTrigger(message) => write!(f, "invalid trigger: {message}"),
            Self::UnknownSkill(id) => write!(f, "unknown skill: {id}"),
            Self::Index(message) => write!(f, "invalid registry index: {message}"),
        }
    }
}
impl std::error::Error for SkillRegistryError {}
