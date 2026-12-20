//! OCP Phase 6 provenance + license policy model.
//!
//! This crate records where an imported Skill/Plugin came from and what
//! evidence supports its declared license. It deliberately does **not** infer
//! redistribution/commercial rights from a public repository or from a license
//! label alone. Store eligibility is derived only from an explicit rights
//! assessment backed by evidence.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;

pub const PROVENANCE_SCHEMA_V1: &str = "ocp.skill-provenance/1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ArtifactKind {
    AgentSkill,
    AgentPlugin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceKind {
    Github,
    AgentSkills,
    ClawHub,
    Hermes,
    CreatorUpload,
    LocalFolder,
    Url,
}

impl SourceKind {
    fn requires_immutable_reference(self) -> bool {
        matches!(
            self,
            Self::Github | Self::AgentSkills | Self::ClawHub | Self::Hermes | Self::Url
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceProvenance {
    pub kind: SourceKind,
    /// Human-navigable upstream URL or stable source identifier.
    pub origin: String,
    /// Repository URL when the source is backed by a repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// Relative path of the Skill/Plugin inside the upstream source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    /// Immutable VCS revision. GitHub imports use a full 40-character SHA-1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// Immutable registry/package version when a VCS commit is unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// SHA-256 of the exact imported source bytes/package snapshot.
    pub content_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_author: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LicenseEvidenceKind {
    SkillFrontmatter,
    PluginManifest,
    LicenseFile,
    RepositoryMetadata,
    RegistryMetadata,
    ManualReview,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LicenseEvidence {
    pub kind: LicenseEvidenceKind,
    /// Relative path or URL identifying the evidence.
    pub locator: String,
    /// SHA-256 of the exact evidence bytes when available. Remote evidence used
    /// for Store certification must be pinned by digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RightsStatus {
    Allowed,
    Disallowed,
    Unknown,
    ReviewRequired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AssessmentMethod {
    Automated,
    HumanReview,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LicenseAssessment {
    /// SPDX expression or upstream-declared license text. This is evidence, not
    /// an authorization grant by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_expression: Option<String>,
    pub redistribution: RightsStatus,
    pub commercial_use: RightsStatus,
    pub modification: RightsStatus,
    pub method: AssessmentMethod,
    /// Short auditable explanation for the assessment decision.
    pub basis: String,
    #[serde(default)]
    pub evidence: Vec<LicenseEvidence>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DistributionIntent {
    /// Store/index metadata only; OCP does not mirror upstream package bytes.
    IndexOnly,
    /// User-driven import directly from upstream; OCP does not mirror bytes.
    LocalImport,
    /// Mirror the original, unmodified package for free distribution.
    MirrorFree,
    /// Mirror the original, unmodified package as a paid Store item.
    MirrorPaid,
    /// Publish an OCP-adapted/modified package for free distribution.
    AdaptedFree,
    /// Publish an OCP-adapted/modified package as a paid Store item.
    AdaptedPaid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyDecision {
    Allow,
    ReviewRequired,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProvenanceRecord {
    pub schema: String,
    pub artifact_kind: ArtifactKind,
    pub artifact_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_version: Option<String>,
    pub source: SourceProvenance,
    pub license: LicenseAssessment,
    pub importer: ImporterIdentity,
    #[serde(default)]
    pub transformations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImporterIdentity {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProvenanceError {
    UnsupportedSchema(String),
    EmptyArtifactId,
    EmptyOrigin,
    InvalidSourcePath,
    MissingImmutableReference,
    GithubRepositoryRequired,
    InvalidGithubCommit,
    InvalidContentDigest,
    EmptyImporter,
    EmptyLicenseBasis,
    EmptyEvidenceLocator,
    InvalidEvidenceDigest,
}

impl fmt::Display for ProvenanceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedSchema(schema) => write!(f, "unsupported provenance schema: {schema}"),
            Self::EmptyArtifactId => write!(f, "artifact id must not be empty"),
            Self::EmptyOrigin => write!(f, "source origin must not be empty"),
            Self::InvalidSourcePath => write!(f, "source path must be a safe relative POSIX path"),
            Self::MissingImmutableReference => {
                write!(f, "remote source requires an immutable commit or version")
            }
            Self::GithubRepositoryRequired => write!(f, "GitHub source requires repository URL"),
            Self::InvalidGithubCommit => {
                write!(f, "GitHub source requires a full 40-character commit SHA")
            }
            Self::InvalidContentDigest => write!(f, "source content SHA-256 is invalid"),
            Self::EmptyImporter => write!(f, "importer name/version must not be empty"),
            Self::EmptyLicenseBasis => write!(f, "license assessment basis must not be empty"),
            Self::EmptyEvidenceLocator => write!(f, "license evidence locator must not be empty"),
            Self::InvalidEvidenceDigest => write!(f, "license evidence SHA-256 is invalid"),
        }
    }
}

impl std::error::Error for ProvenanceError {}

impl SourceProvenance {
    pub fn validate(&self) -> Result<(), ProvenanceError> {
        if self.origin.trim().is_empty() {
            return Err(ProvenanceError::EmptyOrigin);
        }
        if self
            .source_path
            .as_deref()
            .is_some_and(|path| !safe_relative_path(path))
        {
            return Err(ProvenanceError::InvalidSourcePath);
        }
        if !is_sha256(&self.content_sha256) {
            return Err(ProvenanceError::InvalidContentDigest);
        }

        if self.kind.requires_immutable_reference()
            && self.commit.as_deref().is_none_or(str::is_empty)
            && self.version.as_deref().is_none_or(str::is_empty)
        {
            return Err(ProvenanceError::MissingImmutableReference);
        }

        if self.kind == SourceKind::Github {
            if self.repository.as_deref().is_none_or(str::is_empty) {
                return Err(ProvenanceError::GithubRepositoryRequired);
            }
            let Some(commit) = self.commit.as_deref() else {
                return Err(ProvenanceError::InvalidGithubCommit);
            };
            if !is_lower_hex(commit, 40) {
                return Err(ProvenanceError::InvalidGithubCommit);
            }
        }
        Ok(())
    }
}

impl LicenseAssessment {
    pub fn validate(&self) -> Result<(), ProvenanceError> {
        if self.basis.trim().is_empty() {
            return Err(ProvenanceError::EmptyLicenseBasis);
        }
        for item in &self.evidence {
            if item.locator.trim().is_empty() {
                return Err(ProvenanceError::EmptyEvidenceLocator);
            }
            if item
                .sha256
                .as_deref()
                .is_some_and(|digest| !is_sha256(digest))
            {
                return Err(ProvenanceError::InvalidEvidenceDigest);
            }
        }
        Ok(())
    }

    /// Conservative Store policy. This is an OCP distribution gate, not a
    /// legal opinion. A public repository or a declared license string alone
    /// never upgrades Unknown rights to Allowed.
    #[must_use]
    pub fn policy_for(&self, intent: DistributionIntent) -> PolicyDecision {
        match intent {
            DistributionIntent::IndexOnly | DistributionIntent::LocalImport => {
                PolicyDecision::Allow
            }
            DistributionIntent::MirrorFree => combine_rights(
                &[self.redistribution, self.commercial_use],
                !self.evidence.is_empty(),
            ),
            DistributionIntent::MirrorPaid => combine_rights(
                &[self.redistribution, self.commercial_use],
                !self.evidence.is_empty(),
            ),
            DistributionIntent::AdaptedFree | DistributionIntent::AdaptedPaid => combine_rights(
                &[self.redistribution, self.commercial_use, self.modification],
                !self.evidence.is_empty(),
            ),
        }
    }
}

impl ProvenanceRecord {
    pub fn validate(&self) -> Result<(), ProvenanceError> {
        if self.schema != PROVENANCE_SCHEMA_V1 {
            return Err(ProvenanceError::UnsupportedSchema(self.schema.clone()));
        }
        if self.artifact_id.trim().is_empty() {
            return Err(ProvenanceError::EmptyArtifactId);
        }
        if self.importer.name.trim().is_empty() || self.importer.version.trim().is_empty() {
            return Err(ProvenanceError::EmptyImporter);
        }
        self.source.validate()?;
        self.license.validate()?;
        Ok(())
    }
}

#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn combine_rights(rights: &[RightsStatus], has_evidence: bool) -> PolicyDecision {
    if rights.contains(&RightsStatus::Disallowed) {
        return PolicyDecision::Deny;
    }
    if !has_evidence
        || rights
            .iter()
            .any(|status| matches!(status, RightsStatus::Unknown | RightsStatus::ReviewRequired))
    {
        return PolicyDecision::ReviewRequired;
    }
    PolicyDecision::Allow
}

fn safe_relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && path
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

fn is_sha256(value: &str) -> bool {
    is_lower_hex(value, 64)
}

fn is_lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_helper_is_stable() {
        assert_eq!(
            sha256_hex(b"ocp"),
            "07d3e64ced733d45d8db82c1709e83ecd3bb0e4fdc2593fdb0bf1831b524a60e"
        );
    }

    #[test]
    fn safe_relative_paths_reject_traversal_and_windows_paths() {
        assert!(safe_relative_path("skills/weather/SKILL.md"));
        assert!(!safe_relative_path("../SKILL.md"));
        assert!(!safe_relative_path("skills/../secret"));
        assert!(!safe_relative_path("C:\\secret"));
        assert!(!safe_relative_path("/etc/passwd"));
    }
}
