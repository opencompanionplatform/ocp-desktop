//! Agent Plugins v1 compatibility loader for OCP Phase 6.
//!
//! This crate validates `plugin.json`, discovers skills from the fixed
//! `skills/` location through `ocp-skill-loader`, and detects `mcp.json`
//! without starting or parsing MCP servers. Execution and authorization remain
//! separate OCP concerns.

#![forbid(unsafe_code)]

use ocp_skill_loader::{DiscoveryReport, RejectedSkill, SkillMetadata};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

pub const AGENT_PLUGINS_V1_SCHEMA: &str =
    "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json";
const PLUGIN_MANIFEST: &str = "plugin.json";
const SKILLS_DIR: &str = "skills";
const MCP_FILE: &str = "mcp.json";
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct PluginManifest {
    pub schema: String,
    pub name: String,
    pub version: Option<String>,
    pub description: Option<String>,
    pub author: Option<PluginAuthor>,
    pub homepage: Option<String>,
    pub repository: Option<String>,
    pub license: Option<String>,
    pub keywords: Vec<String>,
    /// Opaque extension data. OCP Phase 6.2 does not assign semantics to it.
    pub extensions: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginAuthor {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComponentIssue {
    UnknownManifestField(String),
    ExtensionsIgnoredNonObject,
    SkillsLocationInvalid,
    McpLocationInvalid,
    SkillRejected { path: PathBuf, reason: String },
    SkillEscapesPluginRoot(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpComponent {
    Absent,
    Present(PathBuf),
    Invalid,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoadedAgentPlugin {
    pub root: PathBuf,
    pub manifest: PluginManifest,
    pub skills: Vec<SkillMetadata>,
    /// Phase 6.2 only discovers the fixed MCP location. Parsing, transport
    /// support, lifecycle, credentials, and tool policy arrive with MCP Broker.
    pub mcp: McpComponent,
    pub issues: Vec<ComponentIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginLoadError {
    Io(String),
    MissingManifest,
    ManifestEscapesRoot,
    ManifestTooLarge(u64),
    ManifestNotObject,
    ManifestParse(String),
    MissingSchema,
    UnsupportedSchema(String),
    MissingName,
    InvalidName,
}

impl fmt::Display for PluginLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => write!(f, "I/O error: {message}"),
            Self::MissingManifest => write!(f, "plugin.json is missing"),
            Self::ManifestEscapesRoot => write!(f, "plugin.json resolves outside plugin root"),
            Self::ManifestTooLarge(size) => {
                write!(f, "plugin.json exceeds size limit: {size} bytes")
            }
            Self::ManifestNotObject => {
                write!(f, "plugin.json must contain a top-level JSON object")
            }
            Self::ManifestParse(message) => write!(f, "invalid plugin.json: {message}"),
            Self::MissingSchema => write!(f, "plugin.json is missing $schema"),
            Self::UnsupportedSchema(schema) => {
                write!(f, "unsupported Agent Plugins schema: {schema}")
            }
            Self::MissingName => write!(f, "plugin.json is missing name"),
            Self::InvalidName => write!(f, "invalid Agent Plugins v1 plugin name"),
        }
    }
}

impl std::error::Error for PluginLoadError {}

#[derive(Debug, Deserialize)]
struct RawManifest {
    #[serde(rename = "$schema", default)]
    schema: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    author: Option<PluginAuthor>,
    #[serde(default)]
    homepage: Option<String>,
    #[serde(default)]
    repository: Option<String>,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    keywords: Vec<String>,
    #[serde(default)]
    extensions: Option<Value>,
    #[serde(flatten)]
    unknown: BTreeMap<String, Value>,
}

pub fn load_plugin(root: impl AsRef<Path>) -> Result<LoadedAgentPlugin, PluginLoadError> {
    let root = root.as_ref();
    let canonical_root =
        fs::canonicalize(root).map_err(|error| PluginLoadError::Io(error.to_string()))?;
    if !canonical_root.is_dir() {
        return Err(PluginLoadError::Io("plugin root is not a directory".into()));
    }

    let manifest_path = root.join(PLUGIN_MANIFEST);
    let manifest_meta = fs::metadata(&manifest_path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            PluginLoadError::MissingManifest
        } else {
            PluginLoadError::Io(error.to_string())
        }
    })?;
    if !manifest_meta.is_file() {
        return Err(PluginLoadError::MissingManifest);
    }
    if manifest_meta.len() > MAX_MANIFEST_BYTES {
        return Err(PluginLoadError::ManifestTooLarge(manifest_meta.len()));
    }
    let canonical_manifest =
        fs::canonicalize(&manifest_path).map_err(|error| PluginLoadError::Io(error.to_string()))?;
    if !canonical_manifest.starts_with(&canonical_root) {
        return Err(PluginLoadError::ManifestEscapesRoot);
    }

    let bytes = fs::read(&manifest_path).map_err(|error| PluginLoadError::Io(error.to_string()))?;
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|error| PluginLoadError::ManifestParse(error.to_string()))?;
    if !value.is_object() {
        return Err(PluginLoadError::ManifestNotObject);
    }
    let raw: RawManifest = serde_json::from_value(value)
        .map_err(|error| PluginLoadError::ManifestParse(error.to_string()))?;

    let schema = raw.schema.ok_or(PluginLoadError::MissingSchema)?;
    if schema != AGENT_PLUGINS_V1_SCHEMA {
        return Err(PluginLoadError::UnsupportedSchema(schema));
    }
    let name = raw.name.ok_or(PluginLoadError::MissingName)?;
    if !valid_plugin_name(&name) {
        return Err(PluginLoadError::InvalidName);
    }

    let mut issues = raw
        .unknown
        .keys()
        .cloned()
        .map(ComponentIssue::UnknownManifestField)
        .collect::<Vec<_>>();

    let extensions = match raw.extensions {
        None => BTreeMap::new(),
        Some(Value::Object(map)) => map.into_iter().collect(),
        Some(_) => {
            issues.push(ComponentIssue::ExtensionsIgnoredNonObject);
            BTreeMap::new()
        }
    };

    let manifest = PluginManifest {
        schema,
        name,
        version: raw.version,
        description: raw.description,
        author: raw.author,
        homepage: raw.homepage,
        repository: raw.repository,
        license: raw.license,
        keywords: raw.keywords,
        extensions,
    };

    let skills = discover_skills(root, &canonical_root, &mut issues);
    let mcp = discover_mcp(root, &canonical_root, &mut issues);

    Ok(LoadedAgentPlugin {
        root: canonical_root,
        manifest,
        skills,
        mcp,
        issues,
    })
}

fn valid_plugin_name(name: &str) -> bool {
    if name.is_empty() || name.chars().count() > 64 {
        return false;
    }
    let bytes = name.as_bytes();
    if !bytes
        .first()
        .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        || !bytes
            .last()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    {
        return false;
    }
    if name.contains("--") || name.contains("..") {
        return false;
    }
    bytes.iter().all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-' || *byte == b'.'
    })
}

fn discover_skills(
    root: &Path,
    canonical_root: &Path,
    issues: &mut Vec<ComponentIssue>,
) -> Vec<SkillMetadata> {
    let skills_path = root.join(SKILLS_DIR);
    if !skills_path.exists() {
        return Vec::new();
    }
    if !skills_path.is_dir() || !contained_existing(canonical_root, &skills_path) {
        issues.push(ComponentIssue::SkillsLocationInvalid);
        return Vec::new();
    }

    let DiscoveryReport { skills, rejected } =
        ocp_skill_loader::SkillCatalog::discover([&skills_path]);

    for RejectedSkill { path, error } in rejected {
        issues.push(ComponentIssue::SkillRejected {
            path,
            reason: error.to_string(),
        });
    }

    skills
        .into_iter()
        .filter(|skill| match fs::canonicalize(&skill.skill_md) {
            Ok(path) if path.starts_with(canonical_root) => true,
            _ => {
                issues.push(ComponentIssue::SkillEscapesPluginRoot(
                    skill.skill_md.clone(),
                ));
                false
            }
        })
        .collect()
}

fn discover_mcp(
    root: &Path,
    canonical_root: &Path,
    issues: &mut Vec<ComponentIssue>,
) -> McpComponent {
    let mcp_path = root.join(MCP_FILE);
    if !mcp_path.exists() {
        return McpComponent::Absent;
    }
    if !mcp_path.is_file() || !contained_existing(canonical_root, &mcp_path) {
        issues.push(ComponentIssue::McpLocationInvalid);
        return McpComponent::Invalid;
    }
    match fs::canonicalize(&mcp_path) {
        Ok(path) => McpComponent::Present(path),
        Err(_) => {
            issues.push(ComponentIssue::McpLocationInvalid);
            McpComponent::Invalid
        }
    }
}

fn contained_existing(root: &Path, candidate: &Path) -> bool {
    fs::canonicalize(candidate)
        .map(|path| path.starts_with(root))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_name_validation_matches_v1_constraints() {
        for valid in ["plugin", "my-plugin", "acme.tools", "lint3r", "a"] {
            assert!(valid_plugin_name(valid), "expected valid: {valid}");
        }
        for invalid in [
            "",
            "My-Plugin",
            "-start",
            "end-",
            ".start",
            "end.",
            "has--double",
            "too..many",
            "under_score",
        ] {
            assert!(!valid_plugin_name(invalid), "expected invalid: {invalid}");
        }
        assert!(!valid_plugin_name(&"a".repeat(65)));
    }
}
