//! Agent Skills-compatible loader for OCP Phase 6.
//!
//! This crate deliberately implements discovery and progressive disclosure only.
//! It does **not** execute scripts, start MCP servers, grant capabilities, or
//! interpret `allowed-tools` as authorization. Security policy belongs to the
//! OCP Capability Broker and later Phase 6 layers.

#![forbid(unsafe_code)]

use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

const SKILL_FILE: &str = "SKILL.md";
const MAX_FRONTMATTER_BYTES: usize = 64 * 1024;
const MAX_SKILL_FILE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillMetadata {
    pub name: String,
    pub description: String,
    pub license: Option<String>,
    pub compatibility: Option<String>,
    pub metadata: BTreeMap<String, String>,
    /// Experimental Agent Skills metadata only. This is an untrusted hint and
    /// MUST NOT be converted into an OCP capability grant.
    pub allowed_tools_hint: Option<String>,
    pub root: PathBuf,
    pub skill_md: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivatedSkill {
    pub metadata: SkillMetadata,
    /// Markdown instructions after the YAML frontmatter.
    pub instructions: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedSkill {
    pub path: PathBuf,
    pub error: SkillLoadError,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoveryReport {
    pub skills: Vec<SkillMetadata>,
    pub rejected: Vec<RejectedSkill>,
}

#[derive(Debug, Clone, Default)]
pub struct SkillCatalog {
    by_name: BTreeMap<String, SkillMetadata>,
}

impl SkillCatalog {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.by_name.len()
    }

    pub fn get(&self, name: &str) -> Option<&SkillMetadata> {
        self.by_name.get(name)
    }

    pub fn iter(&self) -> impl Iterator<Item = &SkillMetadata> {
        self.by_name.values()
    }

    /// Build a metadata-only catalog from one or more roots.
    ///
    /// Each root may either be a single skill directory (contains `SKILL.md`)
    /// or a directory whose immediate children are skill directories. Skill
    /// bodies and resource contents are not loaded during discovery.
    pub fn discover<I, P>(roots: I) -> DiscoveryReport
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        let mut report = DiscoveryReport::default();
        let mut seen = BTreeSet::new();

        for root in roots {
            discover_root(root.as_ref(), &mut report, &mut seen);
        }

        report.skills.sort_by(|a, b| a.name.cmp(&b.name));
        report.rejected.sort_by(|a, b| a.path.cmp(&b.path));
        report
    }

    pub fn from_report(report: &DiscoveryReport) -> Result<Self, SkillLoadError> {
        let mut by_name = BTreeMap::new();
        for skill in &report.skills {
            if by_name.insert(skill.name.clone(), skill.clone()).is_some() {
                return Err(SkillLoadError::DuplicateName(skill.name.clone()));
            }
        }
        Ok(Self { by_name })
    }

    /// Activate one skill by reading its full `SKILL.md` only at this point.
    pub fn activate(&self, name: &str) -> Result<ActivatedSkill, SkillLoadError> {
        let metadata = self
            .by_name
            .get(name)
            .cloned()
            .ok_or_else(|| SkillLoadError::UnknownSkill(name.to_owned()))?;
        activate_metadata(metadata)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillLoadError {
    Io(String),
    SymlinkSkillRoot,
    SymlinkSkillFile,
    MissingSkillFile,
    SkillFileTooLarge(u64),
    MissingFrontmatter,
    FrontmatterTooLarge,
    UnterminatedFrontmatter,
    InvalidFrontmatter(String),
    InvalidName,
    NameDirectoryMismatch { name: String, directory: String },
    InvalidDescription,
    InvalidCompatibility,
    DuplicateName(String),
    UnknownSkill(String),
    InvalidUtf8,
}

impl fmt::Display for SkillLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => write!(f, "I/O error: {message}"),
            Self::SymlinkSkillRoot => write!(f, "skill root must not be a symlink"),
            Self::SymlinkSkillFile => write!(f, "SKILL.md must not be a symlink"),
            Self::MissingSkillFile => write!(f, "SKILL.md is missing"),
            Self::SkillFileTooLarge(size) => write!(f, "SKILL.md exceeds size limit: {size} bytes"),
            Self::MissingFrontmatter => write!(f, "SKILL.md must begin with YAML frontmatter"),
            Self::FrontmatterTooLarge => write!(f, "SKILL.md frontmatter exceeds size limit"),
            Self::UnterminatedFrontmatter => write!(f, "SKILL.md frontmatter is not terminated"),
            Self::InvalidFrontmatter(message) => {
                write!(f, "invalid SKILL.md frontmatter: {message}")
            }
            Self::InvalidName => write!(f, "invalid Agent Skill name"),
            Self::NameDirectoryMismatch { name, directory } => {
                write!(
                    f,
                    "skill name '{name}' does not match directory '{directory}'"
                )
            }
            Self::InvalidDescription => write!(f, "skill description must be 1..=1024 characters"),
            Self::InvalidCompatibility => {
                write!(f, "skill compatibility must be 1..=500 characters")
            }
            Self::DuplicateName(name) => write!(f, "duplicate skill name: {name}"),
            Self::UnknownSkill(name) => write!(f, "unknown skill: {name}"),
            Self::InvalidUtf8 => write!(f, "SKILL.md is not valid UTF-8"),
        }
    }
}

impl std::error::Error for SkillLoadError {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frontmatter {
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
}

fn discover_root(root: &Path, report: &mut DiscoveryReport, seen: &mut BTreeSet<String>) {
    if root.join(SKILL_FILE).is_file() {
        push_discovered(root, report, seen);
        return;
    }

    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) => {
            report.rejected.push(RejectedSkill {
                path: root.to_path_buf(),
                error: SkillLoadError::Io(error.to_string()),
            });
            return;
        }
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                report.rejected.push(RejectedSkill {
                    path,
                    error: SkillLoadError::Io(error.to_string()),
                });
                continue;
            }
        };
        if file_type.is_dir() && path.join(SKILL_FILE).is_file() {
            push_discovered(&path, report, seen);
        } else if file_type.is_symlink() && path.join(SKILL_FILE).exists() {
            report.rejected.push(RejectedSkill {
                path,
                error: SkillLoadError::SymlinkSkillRoot,
            });
        }
    }
}

fn push_discovered(root: &Path, report: &mut DiscoveryReport, seen: &mut BTreeSet<String>) {
    match load_metadata(root) {
        Ok(metadata) if seen.insert(metadata.name.clone()) => report.skills.push(metadata),
        Ok(metadata) => report.rejected.push(RejectedSkill {
            path: root.to_path_buf(),
            error: SkillLoadError::DuplicateName(metadata.name),
        }),
        Err(error) => report.rejected.push(RejectedSkill {
            path: root.to_path_buf(),
            error,
        }),
    }
}

pub fn load_metadata(root: impl AsRef<Path>) -> Result<SkillMetadata, SkillLoadError> {
    let root = root.as_ref();
    let root_meta =
        fs::symlink_metadata(root).map_err(|error| SkillLoadError::Io(error.to_string()))?;
    if root_meta.file_type().is_symlink() {
        return Err(SkillLoadError::SymlinkSkillRoot);
    }

    let skill_md = root.join(SKILL_FILE);
    let file_meta = fs::symlink_metadata(&skill_md).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            SkillLoadError::MissingSkillFile
        } else {
            SkillLoadError::Io(error.to_string())
        }
    })?;
    if file_meta.file_type().is_symlink() {
        return Err(SkillLoadError::SymlinkSkillFile);
    }
    if !file_meta.is_file() {
        return Err(SkillLoadError::MissingSkillFile);
    }
    if file_meta.len() > MAX_SKILL_FILE_BYTES {
        return Err(SkillLoadError::SkillFileTooLarge(file_meta.len()));
    }

    let yaml = read_frontmatter_only(&skill_md)?;
    let frontmatter: Frontmatter = serde_saphyr::from_str(&yaml)
        .map_err(|error| SkillLoadError::InvalidFrontmatter(error.to_string()))?;
    validate_frontmatter(root, &frontmatter)?;

    Ok(SkillMetadata {
        name: frontmatter.name,
        description: frontmatter.description,
        license: frontmatter.license,
        compatibility: frontmatter.compatibility,
        metadata: frontmatter.metadata,
        allowed_tools_hint: frontmatter.allowed_tools,
        root: root.to_path_buf(),
        skill_md,
    })
}

fn read_frontmatter_only(path: &Path) -> Result<String, SkillLoadError> {
    let file = File::open(path).map_err(|error| SkillLoadError::Io(error.to_string()))?;
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();

    let first = read_line_bytes(&mut reader, &mut line)?;
    if first == 0 || trim_line_ending(&line) != b"---" {
        return Err(SkillLoadError::MissingFrontmatter);
    }

    let mut frontmatter = Vec::new();
    loop {
        line.clear();
        let count = read_line_bytes(&mut reader, &mut line)?;
        if count == 0 {
            return Err(SkillLoadError::UnterminatedFrontmatter);
        }
        if trim_line_ending(&line) == b"---" {
            break;
        }
        if frontmatter.len().saturating_add(line.len()) > MAX_FRONTMATTER_BYTES {
            return Err(SkillLoadError::FrontmatterTooLarge);
        }
        frontmatter.extend_from_slice(&line);
    }

    String::from_utf8(frontmatter).map_err(|_| SkillLoadError::InvalidUtf8)
}

fn read_line_bytes(
    reader: &mut BufReader<File>,
    line: &mut Vec<u8>,
) -> Result<usize, SkillLoadError> {
    reader
        .read_until(b'\n', line)
        .map_err(|error| SkillLoadError::Io(error.to_string()))
}

fn trim_line_ending(mut line: &[u8]) -> &[u8] {
    if line.ends_with(b"\n") {
        line = &line[..line.len() - 1];
    }
    if line.ends_with(b"\r") {
        line = &line[..line.len() - 1];
    }
    line
}

fn validate_frontmatter(root: &Path, frontmatter: &Frontmatter) -> Result<(), SkillLoadError> {
    if !valid_skill_name(&frontmatter.name) {
        return Err(SkillLoadError::InvalidName);
    }

    let directory = root
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(SkillLoadError::InvalidName)?;
    if directory != frontmatter.name {
        return Err(SkillLoadError::NameDirectoryMismatch {
            name: frontmatter.name.clone(),
            directory: directory.to_owned(),
        });
    }

    let description_len = frontmatter.description.chars().count();
    if !(1..=1024).contains(&description_len) || frontmatter.description.trim().is_empty() {
        return Err(SkillLoadError::InvalidDescription);
    }

    if let Some(compatibility) = &frontmatter.compatibility {
        let len = compatibility.chars().count();
        if !(1..=500).contains(&len) || compatibility.trim().is_empty() {
            return Err(SkillLoadError::InvalidCompatibility);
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

fn activate_metadata(metadata: SkillMetadata) -> Result<ActivatedSkill, SkillLoadError> {
    let file_meta = fs::symlink_metadata(&metadata.skill_md)
        .map_err(|error| SkillLoadError::Io(error.to_string()))?;
    if file_meta.file_type().is_symlink() {
        return Err(SkillLoadError::SymlinkSkillFile);
    }
    if !file_meta.is_file() {
        return Err(SkillLoadError::MissingSkillFile);
    }
    let bytes =
        fs::read(&metadata.skill_md).map_err(|error| SkillLoadError::Io(error.to_string()))?;
    if bytes.len() as u64 > MAX_SKILL_FILE_BYTES {
        return Err(SkillLoadError::SkillFileTooLarge(bytes.len() as u64));
    }
    let source = String::from_utf8(bytes).map_err(|_| SkillLoadError::InvalidUtf8)?;
    let instructions = split_body(&source)?;
    Ok(ActivatedSkill {
        metadata,
        instructions,
    })
}

fn split_body(source: &str) -> Result<String, SkillLoadError> {
    let mut lines = source.split_inclusive('\n');
    let first = lines.next().ok_or(SkillLoadError::MissingFrontmatter)?;
    if first.trim_end_matches(['\r', '\n']) != "---" {
        return Err(SkillLoadError::MissingFrontmatter);
    }

    let mut found_end = false;
    let mut body = String::new();
    for line in lines {
        if !found_end {
            if line.trim_end_matches(['\r', '\n']) == "---" {
                found_end = true;
            }
            continue;
        }
        body.push_str(line);
    }
    if !found_end {
        return Err(SkillLoadError::UnterminatedFrontmatter);
    }
    Ok(body.trim_start_matches(['\r', '\n']).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_name_validation_matches_portable_subset() {
        for valid in ["weather", "code-review", "pdf2", "a"] {
            assert!(valid_skill_name(valid), "expected valid: {valid}");
        }
        for invalid in [
            "",
            "Weather",
            "-weather",
            "weather-",
            "weather--now",
            "weather_now",
        ] {
            assert!(!valid_skill_name(invalid), "expected invalid: {invalid}");
        }
        assert!(!valid_skill_name(&"a".repeat(65)));
    }
}
