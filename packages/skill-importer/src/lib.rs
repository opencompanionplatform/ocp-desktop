//! OCP Phase 6.11 external Agent Skill importer.
//!
//! Import is deliberately split from network fetching. A host fetcher pins an
//! upstream revision and stages one skill directory; this crate then validates,
//! hashes, adapts, and copies that directory into an OCP-owned destination.
//! Upstream instructions and metadata never grant capabilities.

#![forbid(unsafe_code)]

use ocp_skill_capability::CapabilityManifest;
use ocp_skill_loader::{load_metadata, SkillMetadata};
use ocp_skill_provenance::{
    sha256_hex, ArtifactKind, DistributionIntent, ImporterIdentity, LicenseAssessment,
    PolicyDecision, ProvenanceRecord, SourceKind, SourceProvenance, PROVENANCE_SCHEMA_V1,
};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const IMPORTER_NAME: &str = "ocp-skill-importer";
pub const MAX_IMPORT_FILES: usize = 1_024;
pub const MAX_IMPORT_BYTES: u64 = 32 * 1024 * 1024;

const RESERVED_ROOT_FILES: &[&str] = &[
    "ocp.skill.json",
    "ocp.tool.json",
    "provenance.json",
    "SECURITY_REPORT.json",
    "IMPORT_REPORT.json",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalSourceDescriptor {
    pub kind: SourceKind,
    pub origin: String,
    pub repository: Option<String>,
    pub source_path: Option<String>,
    pub commit: Option<String>,
    pub version: Option<String>,
    pub upstream_author: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportRequest {
    pub source: ExternalSourceDescriptor,
    /// A trusted assessment supplied by the importer/certification layer. A
    /// license label found in SKILL.md is never converted into rights here.
    pub license: LicenseAssessment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompatibilityClass {
    PortablePromptOnly,
    AdaptedPromptOnly,
    ScriptedNeedsReview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertificationReadiness {
    Candidate,
    ReviewRequired,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DistributionPolicySummary {
    pub local_import: PolicyDecision,
    pub mirror_free: PolicyDecision,
    pub mirror_paid: PolicyDecision,
    pub adapted_free: PolicyDecision,
    pub adapted_paid: PolicyDecision,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub destination: PathBuf,
    pub source_files: usize,
    pub source_bytes: u64,
    pub metadata: SkillMetadata,
    pub provenance: ProvenanceRecord,
    pub compatibility: CompatibilityClass,
    pub readiness: CertificationReadiness,
    pub transformations: Vec<String>,
    pub warnings: Vec<String>,
    pub distribution: DistributionPolicySummary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportError {
    Io(String),
    SourceNotDirectory,
    SourceRootSymlink,
    SymlinkEntry(String),
    TooManyFiles(usize),
    TooManyBytes(u64),
    MissingSkillFile,
    InvalidUtf8,
    MissingFrontmatter,
    UnterminatedFrontmatter,
    InvalidFrontmatter(String),
    InvalidSkillName(String),
    InvalidDescription,
    InvalidCompatibility,
    InvalidSourcePath(String),
    DestinationNameMismatch { expected: String, actual: String },
    DestinationExists,
    SkillValidation(String),
    CapabilityValidation(String),
    ProvenanceValidation(String),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => write!(f, "import I/O error: {message}"),
            Self::SourceNotDirectory => write!(f, "external skill source must be a directory"),
            Self::SourceRootSymlink => write!(f, "external skill source root cannot be a symlink"),
            Self::SymlinkEntry(path) => write!(f, "external skill contains symlink: {path}"),
            Self::TooManyFiles(count) => {
                write!(f, "external skill exceeds file-count limit: {count}")
            }
            Self::TooManyBytes(bytes) => write!(f, "external skill exceeds byte limit: {bytes}"),
            Self::MissingSkillFile => write!(f, "external skill is missing SKILL.md"),
            Self::InvalidUtf8 => write!(f, "SKILL.md must be UTF-8"),
            Self::MissingFrontmatter => write!(f, "SKILL.md must begin with YAML frontmatter"),
            Self::UnterminatedFrontmatter => write!(f, "SKILL.md frontmatter is not terminated"),
            Self::InvalidFrontmatter(message) => {
                write!(f, "invalid external SKILL.md frontmatter: {message}")
            }
            Self::InvalidSkillName(name) => write!(f, "invalid external skill name: {name}"),
            Self::InvalidDescription => write!(f, "external skill description is invalid"),
            Self::InvalidCompatibility => write!(f, "external skill compatibility text is invalid"),
            Self::InvalidSourcePath(path) => write!(f, "unsafe external source path: {path}"),
            Self::DestinationNameMismatch { expected, actual } => write!(
                f,
                "skill import destination directory '{actual}' does not match skill name '{expected}'"
            ),
            Self::DestinationExists => write!(f, "skill import destination already exists"),
            Self::SkillValidation(message) => write!(f, "adapted Agent Skill rejected: {message}"),
            Self::CapabilityValidation(message) => {
                write!(f, "generated capability manifest rejected: {message}")
            }
            Self::ProvenanceValidation(message) => {
                write!(f, "generated provenance rejected: {message}")
            }
        }
    }
}

impl std::error::Error for ImportError {}

#[derive(Debug, Deserialize)]
struct ExternalFrontmatter {
    name: String,
    description: String,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    compatibility: Option<String>,
    #[serde(default)]
    metadata: BTreeMap<String, String>,
    #[serde(rename = "allowed-tools", default)]
    allowed_tools: Option<String>,
    #[serde(flatten)]
    extras: BTreeMap<String, Value>,
}

#[derive(Debug)]
struct SourceSnapshot {
    files: Vec<(String, PathBuf, Vec<u8>)>,
    digest: String,
    total_bytes: u64,
    has_scripts: bool,
}

pub fn import_staged_skill(
    source_root: impl AsRef<Path>,
    destination: impl AsRef<Path>,
    request: ImportRequest,
) -> Result<ImportReport, ImportError> {
    let source_root = source_root.as_ref();
    let destination = destination.as_ref();
    validate_source_descriptor(&request.source)?;
    request
        .license
        .validate()
        .map_err(|error| ImportError::ProvenanceValidation(error.to_string()))?;

    let snapshot = snapshot_source(source_root)?;
    let skill_entry = snapshot
        .files
        .iter()
        .find(|(relative, _, _)| relative == "SKILL.md")
        .ok_or(ImportError::MissingSkillFile)?;
    let skill_text = std::str::from_utf8(&skill_entry.2).map_err(|_| ImportError::InvalidUtf8)?;
    let (yaml, body) = split_frontmatter(skill_text)?;
    let mut frontmatter: ExternalFrontmatter = serde_saphyr::from_str(yaml)
        .map_err(|error| ImportError::InvalidFrontmatter(error.to_string()))?;
    validate_external_frontmatter(&frontmatter)?;

    let mut transformations = Vec::new();
    let mut warnings = Vec::new();
    for (key, value) in &frontmatter.extras {
        if let Some(text) = scalar_text(value) {
            frontmatter
                .metadata
                .insert(format!("upstream.{key}"), text.to_owned());
            transformations.push(format!("frontmatter:{key}->metadata:upstream.{key}"));
        } else {
            transformations.push(format!("frontmatter:{key}->dropped"));
            warnings.push(format!(
                "unsupported non-scalar upstream frontmatter '{key}' was not copied"
            ));
        }
    }

    let destination_name = destination
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| ImportError::DestinationNameMismatch {
            expected: frontmatter.name.clone(),
            actual: destination.display().to_string(),
        })?;
    if destination_name != frontmatter.name {
        return Err(ImportError::DestinationNameMismatch {
            expected: frontmatter.name.clone(),
            actual: destination_name.to_owned(),
        });
    }
    if destination.exists() {
        return Err(ImportError::DestinationExists);
    }
    let parent = destination
        .parent()
        .ok_or_else(|| ImportError::Io("skill destination must have a parent directory".into()))?;
    fs::create_dir_all(parent).map_err(io_error)?;
    let temp_parent = parent.join(format!(".ocp-import-{}", std::process::id()));
    let temp = temp_parent.join(&frontmatter.name);
    if temp_parent.exists() {
        fs::remove_dir_all(&temp_parent).map_err(io_error)?;
    }
    fs::create_dir_all(&temp).map_err(io_error)?;

    let import_result = (|| {
        for (relative, _source_path, bytes) in &snapshot.files {
            if relative == "SKILL.md" {
                continue;
            }
            if is_reserved_root_file(relative) {
                transformations.push(format!("reserved:{relative}->ignored"));
                warnings.push(format!(
                    "upstream '{relative}' was ignored because OCP owns this machine-policy file"
                ));
                continue;
            }
            let target = temp.join(path_from_slash(relative));
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(io_error)?;
            }
            fs::write(target, bytes).map_err(io_error)?;
        }

        let normalized = render_skill_md(&frontmatter, body)?;
        fs::write(temp.join("SKILL.md"), normalized.as_bytes()).map_err(io_error)?;

        let capability_json = serde_json::json!({
            "schema": "ocp.skill/1",
            "skillId": frontmatter.name,
            "execution": { "backend": "prompt-only" }
        });
        let capability_text = serde_json::to_string_pretty(&capability_json)
            .map_err(|error| ImportError::CapabilityValidation(error.to_string()))?;
        CapabilityManifest::parse(&capability_text, &frontmatter.name)
            .map_err(|error| ImportError::CapabilityValidation(error.to_string()))?;
        fs::write(temp.join("ocp.skill.json"), capability_text).map_err(io_error)?;

        let compatibility = if snapshot.has_scripts {
            CompatibilityClass::ScriptedNeedsReview
        } else if transformations.is_empty() {
            CompatibilityClass::PortablePromptOnly
        } else {
            CompatibilityClass::AdaptedPromptOnly
        };

        let provenance = ProvenanceRecord {
            schema: PROVENANCE_SCHEMA_V1.into(),
            artifact_kind: ArtifactKind::AgentSkill,
            artifact_id: frontmatter.name.clone(),
            artifact_version: None,
            source: SourceProvenance {
                kind: request.source.kind,
                origin: request.source.origin.clone(),
                repository: request.source.repository.clone(),
                source_path: request.source.source_path.clone(),
                commit: request.source.commit.clone(),
                version: request.source.version.clone(),
                content_sha256: snapshot.digest.clone(),
                upstream_author: request.source.upstream_author.clone(),
            },
            license: request.license.clone(),
            importer: ImporterIdentity {
                name: IMPORTER_NAME.into(),
                version: env!("CARGO_PKG_VERSION").into(),
            },
            transformations: transformations.clone(),
        };
        provenance
            .validate()
            .map_err(|error| ImportError::ProvenanceValidation(error.to_string()))?;
        let provenance_text = serde_json::to_string_pretty(&provenance)
            .map_err(|error| ImportError::ProvenanceValidation(error.to_string()))?;
        fs::write(temp.join("provenance.json"), provenance_text).map_err(io_error)?;

        let metadata = load_metadata(&temp)
            .map_err(|error| ImportError::SkillValidation(error.to_string()))?;
        let distribution = distribution_policy(&request.license);
        let readiness = if compatibility == CompatibilityClass::ScriptedNeedsReview
            || distribution.adapted_free != PolicyDecision::Allow
        {
            CertificationReadiness::ReviewRequired
        } else {
            CertificationReadiness::Candidate
        };

        fs::rename(&temp, destination).map_err(io_error)?;
        let _ = fs::remove_dir(&temp_parent);
        Ok(ImportReport {
            destination: destination.to_path_buf(),
            source_files: snapshot.files.len(),
            source_bytes: snapshot.total_bytes,
            metadata: SkillMetadata {
                root: destination.to_path_buf(),
                skill_md: destination.join("SKILL.md"),
                ..metadata
            },
            provenance,
            compatibility,
            readiness,
            transformations,
            warnings,
            distribution,
        })
    })();

    if import_result.is_err() && temp_parent.exists() {
        let _ = fs::remove_dir_all(&temp_parent);
    }
    import_result
}

#[must_use]
pub fn distribution_policy(license: &LicenseAssessment) -> DistributionPolicySummary {
    DistributionPolicySummary {
        local_import: license.policy_for(DistributionIntent::LocalImport),
        mirror_free: license.policy_for(DistributionIntent::MirrorFree),
        mirror_paid: license.policy_for(DistributionIntent::MirrorPaid),
        adapted_free: license.policy_for(DistributionIntent::AdaptedFree),
        adapted_paid: license.policy_for(DistributionIntent::AdaptedPaid),
    }
}

pub fn snapshot_sha256(source_root: impl AsRef<Path>) -> Result<String, ImportError> {
    Ok(snapshot_source(source_root.as_ref())?.digest)
}

fn snapshot_source(source_root: &Path) -> Result<SourceSnapshot, ImportError> {
    let meta = fs::symlink_metadata(source_root).map_err(io_error)?;
    if meta.file_type().is_symlink() {
        return Err(ImportError::SourceRootSymlink);
    }
    if !meta.is_dir() {
        return Err(ImportError::SourceNotDirectory);
    }

    let mut paths = Vec::new();
    collect_paths(source_root, source_root, &mut paths)?;
    paths.sort_by(|a, b| a.0.cmp(&b.0));
    if paths.len() > MAX_IMPORT_FILES {
        return Err(ImportError::TooManyFiles(paths.len()));
    }

    let mut total_bytes = 0u64;
    let mut hash_input = Vec::new();
    let mut files = Vec::new();
    let mut has_scripts = false;
    for (relative, path) in paths {
        let bytes = fs::read(&path).map_err(io_error)?;
        total_bytes = total_bytes.saturating_add(bytes.len() as u64);
        if total_bytes > MAX_IMPORT_BYTES {
            return Err(ImportError::TooManyBytes(total_bytes));
        }
        let relative_bytes = relative.as_bytes();
        hash_input.extend_from_slice(&(relative_bytes.len() as u64).to_le_bytes());
        hash_input.extend_from_slice(relative_bytes);
        hash_input.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        hash_input.extend_from_slice(&bytes);
        if is_script_path(&relative) {
            has_scripts = true;
        }
        files.push((relative, path, bytes));
    }

    Ok(SourceSnapshot {
        files,
        digest: sha256_hex(&hash_input),
        total_bytes,
        has_scripts,
    })
}

fn collect_paths(
    root: &Path,
    current: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), ImportError> {
    for entry in fs::read_dir(current).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(io_error)?;
        let relative = path
            .strip_prefix(root)
            .map_err(|_| ImportError::InvalidSourcePath(path.display().to_string()))?;
        if !safe_relative(relative) {
            return Err(ImportError::InvalidSourcePath(
                relative.display().to_string(),
            ));
        }
        let relative_text = slash_path(relative);
        if meta.file_type().is_symlink() {
            return Err(ImportError::SymlinkEntry(relative_text));
        }
        if meta.is_dir() {
            collect_paths(root, &path, out)?;
        } else if meta.is_file() {
            out.push((relative_text, path));
        }
    }
    Ok(())
}

fn split_frontmatter(text: &str) -> Result<(&str, &str), ImportError> {
    let mut offset = 0usize;
    let mut lines = text.split_inclusive('\n');
    let first = lines.next().ok_or(ImportError::MissingFrontmatter)?;
    offset += first.len();
    if first.trim_end_matches(['\r', '\n']) != "---" {
        return Err(ImportError::MissingFrontmatter);
    }
    let yaml_start = offset;
    for line in lines {
        let line_start = offset;
        offset += line.len();
        if line.trim_end_matches(['\r', '\n']) == "---" {
            let yaml = &text[yaml_start..line_start];
            let body = &text[offset..];
            return Ok((yaml, body));
        }
    }
    Err(ImportError::UnterminatedFrontmatter)
}

fn render_skill_md(frontmatter: &ExternalFrontmatter, body: &str) -> Result<String, ImportError> {
    let mut out = String::from("---\n");
    push_yaml_scalar(&mut out, "name", &frontmatter.name)?;
    push_yaml_scalar(&mut out, "description", &frontmatter.description)?;
    if let Some(value) = &frontmatter.license {
        push_yaml_scalar(&mut out, "license", value)?;
    }
    if let Some(value) = &frontmatter.compatibility {
        push_yaml_scalar(&mut out, "compatibility", value)?;
    }
    if !frontmatter.metadata.is_empty() {
        out.push_str("metadata:\n");
        for (key, value) in &frontmatter.metadata {
            let key = serde_json::to_string(key)
                .map_err(|error| ImportError::InvalidFrontmatter(error.to_string()))?;
            let value = serde_json::to_string(value)
                .map_err(|error| ImportError::InvalidFrontmatter(error.to_string()))?;
            out.push_str("  ");
            out.push_str(&key);
            out.push_str(": ");
            out.push_str(&value);
            out.push('\n');
        }
    }
    if let Some(value) = &frontmatter.allowed_tools {
        push_yaml_scalar(&mut out, "allowed-tools", value)?;
    }
    out.push_str("---\n");
    out.push_str(body.trim_start_matches(['\r', '\n']));
    Ok(out)
}

fn push_yaml_scalar(out: &mut String, key: &str, value: &str) -> Result<(), ImportError> {
    let value = serde_json::to_string(value)
        .map_err(|error| ImportError::InvalidFrontmatter(error.to_string()))?;
    out.push_str(key);
    out.push_str(": ");
    out.push_str(&value);
    out.push('\n');
    Ok(())
}

fn scalar_text(value: &Value) -> Option<&str> {
    match value {
        Value::String(text) => Some(text),
        _ => None,
    }
}

fn validate_external_frontmatter(frontmatter: &ExternalFrontmatter) -> Result<(), ImportError> {
    if !valid_skill_name(&frontmatter.name) {
        return Err(ImportError::InvalidSkillName(frontmatter.name.clone()));
    }
    let description_len = frontmatter.description.chars().count();
    if !(1..=1024).contains(&description_len) || frontmatter.description.trim().is_empty() {
        return Err(ImportError::InvalidDescription);
    }
    if let Some(compatibility) = &frontmatter.compatibility {
        let len = compatibility.chars().count();
        if !(1..=500).contains(&len) || compatibility.trim().is_empty() {
            return Err(ImportError::InvalidCompatibility);
        }
    }
    Ok(())
}

fn valid_skill_name(name: &str) -> bool {
    if name.is_empty() || name.chars().count() > 64 || name.starts_with('-') || name.ends_with('-')
    {
        return false;
    }
    if name.contains("--") {
        return false;
    }
    name.bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn validate_source_descriptor(source: &ExternalSourceDescriptor) -> Result<(), ImportError> {
    if let Some(path) = &source.source_path {
        let path = Path::new(path);
        if !safe_relative(path) {
            return Err(ImportError::InvalidSourcePath(path.display().to_string()));
        }
    }
    Ok(())
}

fn is_reserved_root_file(relative: &str) -> bool {
    !relative.contains('/') && RESERVED_ROOT_FILES.contains(&relative)
}

fn is_script_path(relative: &str) -> bool {
    let lower = relative.to_ascii_lowercase();
    if lower.starts_with("scripts/") {
        return true;
    }
    [
        ".sh", ".ps1", ".py", ".js", ".mjs", ".cjs", ".ts", ".exe", ".cmd", ".bat",
    ]
    .iter()
    .any(|extension| lower.ends_with(extension))
}

fn safe_relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && !path.is_absolute()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn slash_path(path: &Path) -> String {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn path_from_slash(value: &str) -> PathBuf {
    value.split('/').collect()
}

fn io_error(error: std::io::Error) -> ImportError {
    ImportError::Io(error.to_string())
}
