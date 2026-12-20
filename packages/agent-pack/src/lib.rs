//! Sprint 5 Agent Pack **review-only** manifest and effective permission preview.
//! Pack metadata is never authority: no capability grants, installs, network
//! connections, filesystem writes or effects occur in this crate.
#![forbid(unsafe_code)]

use ocp_skill_capability::{CapabilityManifest, ExecutionBackend};
pub mod catalog;
pub mod lifecycle;
pub mod owner_lock;
pub mod signed_install;
pub mod update;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const AGENT_PACK_SCHEMA: &str = "ocp.agent-pack/1";
const MAX_MANIFEST_BYTES: usize = 64 * 1024;
const MAX_SKILLS: usize = 32;
const MAX_CONNECTORS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentPackManifest {
    pub schema: String,
    pub pack_id: String,
    pub version: String,
    pub skills: Vec<String>,
    #[serde(default)]
    pub mcp_tools: Vec<McpRequirement>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct McpRequirement {
    pub server: String,
    pub tool: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackError {
    TooLarge,
    InvalidJson,
    UnsupportedSchema,
    InvalidIdentity,
    InvalidVersion,
    EmptyPack,
    TooManyDependencies,
    InvalidDependency,
    DuplicateDependency,
    PolicyIdentityMismatch,
    McpToolNotDeclaredBySkill,
}

fn identifier(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=96).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_lowercase)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
        && !value.contains("..")
}

fn version(value: &str) -> bool {
    if value.len() > 64 || value.is_empty() || !value.is_ascii() {
        return false;
    }
    let core = value.split_once('-').map_or(value, |(core, _)| core);
    let parts: Vec<_> = core.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty()
                && (part.len() == 1 || !part.starts_with('0'))
                && part.bytes().all(|b| b.is_ascii_digit())
        })
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
}

impl AgentPackManifest {
    pub fn parse(json: &str) -> Result<Self, PackError> {
        if json.len() > MAX_MANIFEST_BYTES {
            return Err(PackError::TooLarge);
        }
        let manifest: Self = serde_json::from_str(json).map_err(|_| PackError::InvalidJson)?;
        if manifest.schema != AGENT_PACK_SCHEMA {
            return Err(PackError::UnsupportedSchema);
        }
        if !identifier(&manifest.pack_id) {
            return Err(PackError::InvalidIdentity);
        }
        if !version(&manifest.version) {
            return Err(PackError::InvalidVersion);
        }
        if manifest.skills.is_empty() {
            return Err(PackError::EmptyPack);
        }
        if manifest.skills.len() > MAX_SKILLS || manifest.mcp_tools.len() > MAX_CONNECTORS {
            return Err(PackError::TooManyDependencies);
        }
        let mut skills = BTreeSet::new();
        for skill in &manifest.skills {
            if !identifier(skill) {
                return Err(PackError::InvalidDependency);
            }
            if !skills.insert(skill) {
                return Err(PackError::DuplicateDependency);
            }
        }
        let mut connectors = BTreeSet::new();
        for connector in &manifest.mcp_tools {
            if !identifier(&connector.server) || !identifier(&connector.tool) {
                return Err(PackError::InvalidDependency);
            }
            if !connectors.insert(connector) {
                return Err(PackError::DuplicateDependency);
            }
        }
        Ok(manifest)
    }
}

/// Review-only snapshot of the effective declared permission ceiling.
/// This is NOT a consent receipt or an installed Pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackReview {
    pub pack_id: String,
    pub available_skills: Vec<String>,
    pub missing_skills: Vec<String>,
    pub missing_connectors: Vec<McpRequirement>,
    pub permission_preview: BTreeSet<String>,
    pub ready_for_review: bool,
    pub requires_user_review: bool,
    pub capabilities_granted: bool,
    pub execution_enabled: bool,
}

pub fn review_pack(
    pack: &AgentPackManifest,
    policies: &BTreeMap<String, CapabilityManifest>,
    connected_mcp: &BTreeSet<McpRequirement>,
) -> Result<PackReview, PackError> {
    // Revalidate the struct because callers can construct it directly.
    let json = serde_json::to_string(pack).map_err(|_| PackError::InvalidJson)?;
    let pack = AgentPackManifest::parse(&json)?;
    let mut available_skills = Vec::new();
    let mut missing_skills = Vec::new();
    let mut permission_preview = BTreeSet::new();
    let mut declared_mcp = BTreeSet::new();
    for id in &pack.skills {
        let Some(policy) = policies.get(id) else {
            missing_skills.push(id.clone());
            continue;
        };
        if policy.skill_id != *id {
            return Err(PackError::PolicyIdentityMismatch);
        }
        available_skills.push(id.clone());
        let caps = &policy.capabilities;
        for grant in &caps.mcp {
            for tool in &grant.tools {
                declared_mcp.insert(McpRequirement {
                    server: grant.server.clone(),
                    tool: tool.clone(),
                });
            }
        }
        // Exact declared scopes are compared, never only permission categories.
        // New host/origin/tool under an already-present category is expansion.
        for (category, grants) in [
            ("network", serde_json::to_value(&caps.network)),
            ("filesystem", serde_json::to_value(&caps.filesystem)),
            ("memory", serde_json::to_value(&caps.memory)),
            ("browser", serde_json::to_value(&caps.browser)),
            ("process", serde_json::to_value(&caps.process)),
            ("mcp", serde_json::to_value(&caps.mcp)),
            ("credentials", serde_json::to_value(&caps.credentials)),
        ] {
            if let Ok(serde_json::Value::Array(items)) = grants {
                for item in items {
                    permission_preview.insert(format!("{category}:{}", item));
                }
            }
        }
        if caps.clipboard.read {
            permission_preview.insert("clipboard:read".into());
        }
        if caps.clipboard.write {
            permission_preview.insert("clipboard:write".into());
        }
        if caps.computer.observe_screen {
            permission_preview.insert("computer:observe-screen".into());
        }
        if caps.computer.control_input {
            permission_preview.insert("computer:control-input".into());
        }
        if policy.execution.backend != ExecutionBackend::PromptOnly {
            permission_preview.insert(format!("execution:{:?}", policy.execution.backend));
        }
    }
    for target in &pack.mcp_tools {
        // A Pack manifest is never allowed to invent a new MCP permission.
        if missing_skills.is_empty() && !declared_mcp.contains(target) {
            return Err(PackError::McpToolNotDeclaredBySkill);
        }
        permission_preview.insert(format!("mcp-target:{}/{}", target.server, target.tool));
    }
    let missing_connectors = pack
        .mcp_tools
        .iter()
        .filter(|entry| !connected_mcp.contains(*entry))
        .cloned()
        .collect::<Vec<_>>();
    let ready_for_review = missing_skills.is_empty() && missing_connectors.is_empty();
    Ok(PackReview {
        pack_id: pack.pack_id,
        available_skills,
        missing_skills,
        missing_connectors,
        permission_preview,
        ready_for_review,
        requires_user_review: true,
        capabilities_granted: false,
        execution_enabled: false,
    })
}

/// Any new permission category triggers re-review. The comparison is a UI
/// hint ONLY, never a broker or privileged execution decision.
pub fn expanded_permissions(previous: &PackReview, updated: &PackReview) -> BTreeSet<String> {
    updated
        .permission_preview
        .difference(&previous.permission_preview)
        .cloned()
        .collect()
}
