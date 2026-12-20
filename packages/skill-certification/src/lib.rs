//! OCP Phase 6.13 Store certification + signed package flow for Agent Skills.
//!
//! Certification consumes an already imported/OCP-owned Skill directory. It
//! re-validates Skill metadata, machine capabilities, provenance/license
//! policy, and a known security-gate attestation before producing a signed
//! immutable `.ocp` package. The package signature binds the Skill files,
//! provenance, OCP capability manifest, generated SECURITY_REPORT, and Store
//! metadata together.

#![forbid(unsafe_code)]

use ed25519_dalek::SigningKey;
use ocp_package_builder::{build, AssetInput, BuildRequest, PackageIdentity, PackageType};
use ocp_package_loader::{load, TrustStore};
use ocp_skill_capability::{
    risk_for, Access, BrowserAccess, CapabilityManifest, CapabilityRequest, ExecutionBackend,
    FilesystemScope, RiskClass,
};
use ocp_skill_importer::snapshot_sha256;
use ocp_skill_loader::load_metadata;
use ocp_skill_provenance::{ArtifactKind, DistributionIntent, PolicyDecision, ProvenanceRecord};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const SECURITY_REPORT_SCHEMA_V1: &str = "ocp.skill-security/1";
pub const STORE_METADATA_SCHEMA_V1: &str = "ocp.store-skill/1";
pub const REQUIRED_SECURITY_GATE: &str = "phase6.12-malicious-skill-v1";

const SECURITY_REPORT_FILE: &str = "SECURITY_REPORT.json";
const STORE_METADATA_FILE: &str = "STORE_METADATA.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PriceClass {
    Free,
    Paid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertificationRequest {
    pub version: String,
    pub publisher_id: String,
    pub key_id: String,
    pub price_class: PriceClass,
    /// Must be the exact OCP security gate version known by this certifier.
    pub security_gate_id: String,
    pub security_gate_passed: bool,
    /// Required when the resulting package exposes High/Critical capability
    /// or a privileged-worker execution backend.
    pub privileged_capabilities_reviewed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum StoreRisk {
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CapabilitySummary {
    pub highest_risk: StoreRisk,
    pub total_grants: usize,
    pub network: usize,
    pub filesystem: usize,
    pub memory: usize,
    pub browser: usize,
    pub mcp_tools: usize,
    pub process: usize,
    pub credentials: usize,
    pub clipboard_read: bool,
    pub clipboard_write: bool,
    pub computer_observe_screen: bool,
    pub computer_control_input: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SecurityGateReport {
    pub id: String,
    pub passed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DistributionReport {
    pub price_class: PriceClass,
    pub intent: String,
    pub decision: String,
    pub adapted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SecurityReport {
    pub schema: String,
    pub skill_id: String,
    pub version: String,
    pub certified_tree_sha256: String,
    pub upstream_source_sha256: String,
    pub provenance_sha256: String,
    pub capability_manifest_sha256: String,
    pub execution_backend: String,
    pub capability_summary: CapabilitySummary,
    pub privileged_capabilities_reviewed: bool,
    pub security_gate: SecurityGateReport,
    pub distribution: DistributionReport,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoreMetadata {
    pub schema: String,
    pub package_id: String,
    pub skill_id: String,
    pub version: String,
    pub certification: String,
    pub source_origin: String,
    pub source_commit: Option<String>,
    pub license: String,
    pub price_class: PriceClass,
    pub highest_risk: StoreRisk,
    pub security_report: String,
}

#[derive(Debug, Clone)]
pub struct CertificationOutcome {
    pub archive: Vec<u8>,
    pub archive_sha256: String,
    pub signed_digest: String,
    pub package_id: String,
    pub security_report: SecurityReport,
    pub store_metadata: StoreMetadata,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertificationError {
    Io(String),
    InvalidSkill(String),
    MissingCapabilityManifest,
    InvalidCapabilityManifest(String),
    MissingProvenance,
    InvalidProvenance(String),
    ProvenanceSkillMismatch,
    UnsupportedArtifactKind,
    MissingLicenseExpression,
    DistributionNotAllowed(PolicyDecision),
    SecurityGateMismatch,
    SecurityGateFailed,
    PrivilegedReviewRequired,
    ReservedGeneratedFile(String),
    SymlinkEntry(String),
    UnsafePackagePath(String),
    Build(String),
    SelfVerification(String),
}

impl fmt::Display for CertificationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for CertificationError {}

pub fn certify_skill(
    skill_root: impl AsRef<Path>,
    request: &CertificationRequest,
    signing_key: &SigningKey,
) -> Result<CertificationOutcome, CertificationError> {
    let root = skill_root.as_ref();
    reject_generated_files(root)?;

    let metadata =
        load_metadata(root).map_err(|error| CertificationError::InvalidSkill(error.to_string()))?;
    let capability_path = root.join("ocp.skill.json");
    if !capability_path.is_file() {
        return Err(CertificationError::MissingCapabilityManifest);
    }
    let capability_text = fs::read_to_string(&capability_path).map_err(io_error)?;
    let capability = CapabilityManifest::parse(&capability_text, &metadata.name)
        .map_err(|error| CertificationError::InvalidCapabilityManifest(error.to_string()))?;

    let provenance_path = root.join("provenance.json");
    if !provenance_path.is_file() {
        return Err(CertificationError::MissingProvenance);
    }
    let provenance_bytes = fs::read(&provenance_path).map_err(io_error)?;
    let provenance: ProvenanceRecord = serde_json::from_slice(&provenance_bytes)
        .map_err(|error| CertificationError::InvalidProvenance(error.to_string()))?;
    provenance
        .validate()
        .map_err(|error| CertificationError::InvalidProvenance(error.to_string()))?;
    if provenance.artifact_kind != ArtifactKind::AgentSkill {
        return Err(CertificationError::UnsupportedArtifactKind);
    }
    if provenance.artifact_id != metadata.name {
        return Err(CertificationError::ProvenanceSkillMismatch);
    }

    if request.security_gate_id != REQUIRED_SECURITY_GATE {
        return Err(CertificationError::SecurityGateMismatch);
    }
    if !request.security_gate_passed {
        return Err(CertificationError::SecurityGateFailed);
    }

    let adapted = !provenance.transformations.is_empty();
    let intent = distribution_intent(request.price_class, adapted);
    let decision = provenance.license.policy_for(intent);
    if decision != PolicyDecision::Allow {
        return Err(CertificationError::DistributionNotAllowed(decision));
    }
    let license = provenance
        .license
        .declared_expression
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .ok_or(CertificationError::MissingLicenseExpression)?
        .to_owned();

    let capability_summary = summarize_capabilities(&capability);
    if (capability_summary.highest_risk >= StoreRisk::High
        || capability.execution.backend == ExecutionBackend::PrivilegedWorker)
        && !request.privileged_capabilities_reviewed
    {
        return Err(CertificationError::PrivilegedReviewRequired);
    }

    let certified_tree_sha256 = snapshot_sha256(root)
        .map_err(|error| CertificationError::InvalidSkill(error.to_string()))?;
    let capability_manifest_sha256 = sha256_hex(capability_text.as_bytes());
    let provenance_sha256 = sha256_hex(&provenance_bytes);
    let execution_backend = execution_backend_name(capability.execution.backend).to_owned();

    let security_report = SecurityReport {
        schema: SECURITY_REPORT_SCHEMA_V1.into(),
        skill_id: metadata.name.clone(),
        version: request.version.clone(),
        certified_tree_sha256,
        upstream_source_sha256: provenance.source.content_sha256.clone(),
        provenance_sha256,
        capability_manifest_sha256,
        execution_backend,
        capability_summary: capability_summary.clone(),
        privileged_capabilities_reviewed: request.privileged_capabilities_reviewed,
        security_gate: SecurityGateReport {
            id: request.security_gate_id.clone(),
            passed: request.security_gate_passed,
        },
        distribution: DistributionReport {
            price_class: request.price_class,
            intent: distribution_intent_name(intent).into(),
            decision: "allow".into(),
            adapted,
        },
    };

    let package_id = format!("skill.{}", metadata.name);
    let store_metadata = StoreMetadata {
        schema: STORE_METADATA_SCHEMA_V1.into(),
        package_id: package_id.clone(),
        skill_id: metadata.name.clone(),
        version: request.version.clone(),
        certification: "ocp-certified".into(),
        source_origin: provenance.source.origin.clone(),
        source_commit: provenance.source.commit.clone(),
        license: license.clone(),
        price_class: request.price_class,
        highest_risk: capability_summary.highest_risk,
        security_report: format!("assets/{SECURITY_REPORT_FILE}"),
    };

    let mut assets = collect_skill_assets(root)?;
    assets.push(AssetInput {
        path: format!("assets/{SECURITY_REPORT_FILE}"),
        bytes: serde_json::to_vec_pretty(&security_report)
            .map_err(|error| CertificationError::Build(error.to_string()))?,
    });
    assets.push(AssetInput {
        path: format!("assets/{STORE_METADATA_FILE}"),
        bytes: serde_json::to_vec_pretty(&store_metadata)
            .map_err(|error| CertificationError::Build(error.to_string()))?,
    });
    assets.sort_by(|a, b| a.path.cmp(&b.path));
    let asset_paths = assets
        .iter()
        .map(|asset| asset.path.clone())
        .collect::<Vec<_>>();

    let archive = build(
        &BuildRequest {
            identity: PackageIdentity {
                id: package_id.clone(),
                package_type: PackageType::Skill,
                version: request.version.clone(),
                publisher_id: request.publisher_id.clone(),
                key_id: request.key_id.clone(),
                license,
                entry: "assets/skill/SKILL.md".into(),
            },
            asset_paths,
            assets,
        },
        signing_key,
    )
    .map_err(|error| CertificationError::Build(error.to_string()))?;

    let mut trust = TrustStore::new();
    trust.add_publisher_key(
        request.key_id.clone(),
        request.publisher_id.clone(),
        signing_key.verifying_key(),
    );
    let loaded = load(&archive, &trust)
        .map_err(|error| CertificationError::SelfVerification(error.to_string()))?;
    let signed_digest = loaded.manifest.signature.digest.clone();

    Ok(CertificationOutcome {
        archive_sha256: sha256_hex(&archive),
        archive,
        signed_digest,
        package_id,
        security_report,
        store_metadata,
    })
}

fn reject_generated_files(root: &Path) -> Result<(), CertificationError> {
    for name in [SECURITY_REPORT_FILE, STORE_METADATA_FILE] {
        if root.join(name).exists() {
            return Err(CertificationError::ReservedGeneratedFile(name.into()));
        }
    }
    Ok(())
}

fn distribution_intent(price: PriceClass, adapted: bool) -> DistributionIntent {
    match (price, adapted) {
        (PriceClass::Free, false) => DistributionIntent::MirrorFree,
        (PriceClass::Paid, false) => DistributionIntent::MirrorPaid,
        (PriceClass::Free, true) => DistributionIntent::AdaptedFree,
        (PriceClass::Paid, true) => DistributionIntent::AdaptedPaid,
    }
}

fn distribution_intent_name(intent: DistributionIntent) -> &'static str {
    match intent {
        DistributionIntent::IndexOnly => "index-only",
        DistributionIntent::LocalImport => "local-import",
        DistributionIntent::MirrorFree => "mirror-free",
        DistributionIntent::MirrorPaid => "mirror-paid",
        DistributionIntent::AdaptedFree => "adapted-free",
        DistributionIntent::AdaptedPaid => "adapted-paid",
    }
}

fn execution_backend_name(backend: ExecutionBackend) -> &'static str {
    match backend {
        ExecutionBackend::PromptOnly => "prompt-only",
        ExecutionBackend::Wasm => "wasm",
        ExecutionBackend::PrivilegedWorker => "privileged-worker",
    }
}

fn summarize_capabilities(manifest: &CapabilityManifest) -> CapabilitySummary {
    let caps = &manifest.capabilities;
    let mut risks = Vec::new();
    for grant in &caps.network {
        risks.push(risk_for(&CapabilityRequest::Network {
            host: grant.host.clone(),
            port: grant.port,
            protocol: grant.protocol,
        }));
    }
    for grant in &caps.filesystem {
        risks.push(risk_for(&CapabilityRequest::Filesystem {
            scope: grant.scope,
            access: grant.access,
        }));
    }
    for grant in &caps.memory {
        risks.push(risk_for(&CapabilityRequest::Memory {
            scope: grant.scope.clone(),
            access: grant.access,
        }));
    }
    if caps.clipboard.read {
        risks.push(risk_for(&CapabilityRequest::ClipboardRead));
    }
    if caps.clipboard.write {
        risks.push(risk_for(&CapabilityRequest::ClipboardWrite));
    }
    for grant in &caps.browser {
        risks.push(risk_for(&CapabilityRequest::Browser {
            origin: grant.origin.clone(),
            access: grant.access,
        }));
    }
    if caps.computer.observe_screen {
        risks.push(risk_for(&CapabilityRequest::ComputerObserveScreen));
    }
    if caps.computer.control_input {
        risks.push(risk_for(&CapabilityRequest::ComputerControlInput));
    }
    for grant in &caps.process {
        risks.push(risk_for(&CapabilityRequest::ProcessSpawn {
            command: grant.command.clone(),
        }));
    }
    let mut mcp_tools = 0usize;
    for grant in &caps.mcp {
        for tool in &grant.tools {
            mcp_tools += 1;
            risks.push(risk_for(&CapabilityRequest::McpTool {
                server: grant.server.clone(),
                tool: tool.clone(),
            }));
        }
    }
    for grant in &caps.credentials {
        risks.push(risk_for(&CapabilityRequest::CredentialUse {
            provider: grant.provider.clone(),
        }));
    }

    let highest_risk = risks
        .into_iter()
        .map(store_risk)
        .max()
        .unwrap_or(StoreRisk::Low);
    let total_grants = caps.network.len()
        + caps.filesystem.len()
        + caps.memory.len()
        + caps.browser.len()
        + caps.process.len()
        + mcp_tools
        + caps.credentials.len()
        + usize::from(caps.clipboard.read)
        + usize::from(caps.clipboard.write)
        + usize::from(caps.computer.observe_screen)
        + usize::from(caps.computer.control_input);

    CapabilitySummary {
        highest_risk,
        total_grants,
        network: caps.network.len(),
        filesystem: caps.filesystem.len(),
        memory: caps.memory.len(),
        browser: caps.browser.len(),
        mcp_tools,
        process: caps.process.len(),
        credentials: caps.credentials.len(),
        clipboard_read: caps.clipboard.read,
        clipboard_write: caps.clipboard.write,
        computer_observe_screen: caps.computer.observe_screen,
        computer_control_input: caps.computer.control_input,
    }
}

fn store_risk(risk: RiskClass) -> StoreRisk {
    match risk {
        RiskClass::Low => StoreRisk::Low,
        RiskClass::Medium => StoreRisk::Medium,
        RiskClass::High => StoreRisk::High,
        RiskClass::Critical => StoreRisk::Critical,
    }
}

fn collect_skill_assets(root: &Path) -> Result<Vec<AssetInput>, CertificationError> {
    let root_meta = fs::symlink_metadata(root).map_err(io_error)?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(CertificationError::UnsafePackagePath(
            root.display().to_string(),
        ));
    }
    let mut assets = Vec::new();
    collect_skill_assets_inner(root, root, &mut assets)?;
    Ok(assets)
}

fn collect_skill_assets_inner(
    root: &Path,
    current: &Path,
    assets: &mut Vec<AssetInput>,
) -> Result<(), CertificationError> {
    for entry in fs::read_dir(current).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(io_error)?;
        let relative = path
            .strip_prefix(root)
            .map_err(|_| CertificationError::UnsafePackagePath(path.display().to_string()))?;
        if meta.file_type().is_symlink() {
            return Err(CertificationError::SymlinkEntry(
                relative.to_string_lossy().into_owned(),
            ));
        }
        if meta.is_dir() {
            collect_skill_assets_inner(root, &path, assets)?;
            continue;
        }
        if !meta.is_file() || !safe_relative_package_path(relative) {
            return Err(CertificationError::UnsafePackagePath(
                relative.to_string_lossy().into_owned(),
            ));
        }
        let relative = slash_path(relative);
        assets.push(AssetInput {
            path: format!("assets/skill/{relative}"),
            bytes: fs::read(&path).map_err(io_error)?,
        });
    }
    Ok(())
}

fn safe_relative_package_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && !path.is_absolute()
        && path.components().all(|component| match component {
            Component::Normal(value) => value
                .to_str()
                .is_some_and(|part| !part.is_empty() && !part.starts_with('.')),
            _ => false,
        })
}

fn slash_path(path: &Path) -> String {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(value) => value.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn io_error(error: std::io::Error) -> CertificationError {
    CertificationError::Io(error.to_string())
}

// Keep imported names here as compile-time guards against silently changing
// the Phase 6 capability model in a way this certifier no longer summarizes.
#[allow(dead_code)]
fn _capability_model_guard(_: FilesystemScope, _: Access, _: BrowserAccess, _: PathBuf) {}
