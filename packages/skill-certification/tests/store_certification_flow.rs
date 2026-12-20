use ed25519_dalek::SigningKey;
use ocp_local_packages::{InstallOutcome, Installer, RevocationStatus};
use ocp_package_loader::{load, PackageType as LoadedType, TrustStore};
use ocp_package_registry::{RegistryStorage, SqliteRegistry};
use ocp_skill_certification::{
    certify_skill, CertificationError, CertificationRequest, PriceClass, StoreRisk,
    REQUIRED_SECURITY_GATE,
};
use ocp_skill_provenance::{
    ArtifactKind, AssessmentMethod, ImporterIdentity, LicenseAssessment, LicenseEvidence,
    LicenseEvidenceKind, ProvenanceRecord, RightsStatus, SourceKind, SourceProvenance,
    PROVENANCE_SCHEMA_V1,
};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

fn key() -> SigningKey {
    SigningKey::from_bytes(&[31; 32])
}

fn request(price_class: PriceClass) -> CertificationRequest {
    CertificationRequest {
        version: "1.0.0".into(),
        publisher_id: "ocp.store".into(),
        key_id: "ed25519:ocp-store-test".into(),
        price_class,
        security_gate_id: REQUIRED_SECURITY_GATE.into(),
        security_gate_passed: true,
        privileged_capabilities_reviewed: false,
    }
}

fn allowed_license() -> LicenseAssessment {
    LicenseAssessment {
        declared_expression: Some("Apache-2.0".into()),
        redistribution: RightsStatus::Allowed,
        commercial_use: RightsStatus::Allowed,
        modification: RightsStatus::Allowed,
        method: AssessmentMethod::HumanReview,
        basis: "Pinned license evidence reviewed for Store fixture.".into(),
        evidence: vec![LicenseEvidence {
            kind: LicenseEvidenceKind::LicenseFile,
            locator: "LICENSE".into(),
            sha256: Some("a".repeat(64)),
        }],
    }
}

fn provenance(skill_id: &str, license: LicenseAssessment, adapted: bool) -> ProvenanceRecord {
    ProvenanceRecord {
        schema: PROVENANCE_SCHEMA_V1.into(),
        artifact_kind: ArtifactKind::AgentSkill,
        artifact_id: skill_id.into(),
        artifact_version: Some("1.0.0".into()),
        source: SourceProvenance {
            kind: SourceKind::Github,
            origin: "https://github.com/example/skills/tree/1111111111111111111111111111111111111111/demo-skill".into(),
            repository: Some("https://github.com/example/skills".into()),
            source_path: Some("demo-skill".into()),
            commit: Some("1".repeat(40)),
            version: None,
            content_sha256: "b".repeat(64),
            upstream_author: Some("Example".into()),
        },
        license,
        importer: ImporterIdentity {
            name: "ocp-skill-importer".into(),
            version: "0.1.0".into(),
        },
        transformations: if adapted {
            vec!["frontmatter:version->metadata:upstream.version".into()]
        } else {
            Vec::new()
        },
    }
}

struct SkillFixture {
    _temp: TempDir,
    root: PathBuf,
}

impl SkillFixture {
    fn path(&self) -> &Path {
        &self.root
    }
}

fn fixture_root(license: LicenseAssessment, adapted: bool, capability_json: &str) -> SkillFixture {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("demo-skill");
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("SKILL.md"),
        "---\nname: demo-skill\ndescription: Store certification fixture.\n---\n\nUse the fixture as prompt guidance only.\n",
    )
    .unwrap();
    fs::write(root.join("ocp.skill.json"), capability_json).unwrap();
    fs::write(
        root.join("provenance.json"),
        serde_json::to_vec_pretty(&provenance("demo-skill", license, adapted)).unwrap(),
    )
    .unwrap();
    fs::create_dir(root.join("references")).unwrap();
    fs::write(root.join("references/guide.md"), "Reference text\n").unwrap();
    SkillFixture { _temp: temp, root }
}

fn zero_capability_manifest() -> &'static str {
    r#"{
      "schema":"ocp.skill/1",
      "skillId":"demo-skill",
      "execution":{"backend":"prompt-only"},
      "limits":{"memoryMb":32,"timeoutMs":3000,"maxOutputBytes":65536,"maxConcurrency":1,"maxEventsPerSecond":10}
    }"#
}

fn trust(signing_key: &SigningKey) -> TrustStore {
    let mut trust = TrustStore::new();
    trust.add_publisher_key(
        "ed25519:ocp-store-test".into(),
        "ocp.store".into(),
        signing_key.verifying_key(),
    );
    trust
}

#[test]
fn certification_builds_deterministic_signed_skill_package_with_bound_reports() {
    let fixture = fixture_root(allowed_license(), true, zero_capability_manifest());
    let signing_key = key();
    let first = certify_skill(fixture.path(), &request(PriceClass::Free), &signing_key).unwrap();
    let second = certify_skill(fixture.path(), &request(PriceClass::Free), &signing_key).unwrap();

    assert_eq!(
        first.archive, second.archive,
        "certified package must be byte-stable"
    );
    assert_eq!(first.package_id, "skill.demo-skill");
    assert_eq!(first.security_report.distribution.intent, "adapted-free");
    assert_eq!(first.security_report.capability_summary.total_grants, 0);
    assert_eq!(first.store_metadata.certification, "ocp-certified");
    assert_eq!(first.store_metadata.highest_risk, StoreRisk::Low);

    let loaded = load(&first.archive, &trust(&signing_key)).unwrap();
    assert!(matches!(loaded.manifest.package_type, LoadedType::Skill));
    assert_eq!(loaded.manifest.id, "skill.demo-skill");
    assert_eq!(loaded.manifest.entry, "assets/skill/SKILL.md");
    let paths = loaded
        .manifest
        .assets
        .iter()
        .map(|asset| asset.path.as_str())
        .collect::<BTreeSet<_>>();
    assert!(paths.contains("assets/SECURITY_REPORT.json"));
    assert!(paths.contains("assets/STORE_METADATA.json"));
    assert!(paths.contains("assets/skill/provenance.json"));
    assert!(paths.contains("assets/skill/ocp.skill.json"));
}

#[test]
fn certified_skill_publishes_to_registry_and_installs_through_standard_ocp_flow() {
    let fixture = fixture_root(allowed_license(), false, zero_capability_manifest());
    let signing_key = key();
    let certified =
        certify_skill(fixture.path(), &request(PriceClass::Free), &signing_key).unwrap();
    let trust = trust(&signing_key);

    let mut registry = SqliteRegistry::open_in_memory().unwrap();
    let published = registry.publish(&certified.archive, &trust).unwrap();
    assert_eq!(published.package_type, "skill");
    assert_eq!(published.id, "skill.demo-skill");
    assert_eq!(
        registry
            .download(&published.id, &published.version)
            .unwrap(),
        certified.archive
    );

    let install_root = tempfile::tempdir().unwrap();
    let mut installer = Installer::open(install_root.path()).unwrap();
    assert_eq!(
        installer
            .install(
                &certified.archive,
                &trust,
                &RevocationStatus::Fresh(BTreeSet::new())
            )
            .unwrap(),
        InstallOutcome::Installed
    );
    let loaded = installer
        .load(
            "skill.demo-skill",
            &trust,
            &RevocationStatus::Fresh(BTreeSet::new()),
        )
        .unwrap();
    assert!(matches!(
        loaded.package.manifest.package_type,
        LoadedType::Skill
    ));
}

#[test]
fn tampering_any_packaged_skill_content_breaks_store_signature_verification() {
    let fixture = fixture_root(allowed_license(), true, zero_capability_manifest());
    let signing_key = key();
    let certified =
        certify_skill(fixture.path(), &request(PriceClass::Free), &signing_key).unwrap();
    let mut tampered = certified.archive.clone();
    let needle = b"Use the fixture as prompt guidance only.";
    let offset = tampered
        .windows(needle.len())
        .position(|window| window == needle)
        .expect("stored SKILL.md bytes exist in deterministic archive");
    tampered[offset] ^= 0x01;
    assert!(load(&tampered, &trust(&signing_key)).is_err());
}

#[test]
fn store_certification_fails_closed_when_license_rights_are_not_verified() {
    let mut unknown = allowed_license();
    unknown.redistribution = RightsStatus::Unknown;
    unknown.evidence.clear();
    let fixture = fixture_root(unknown, true, zero_capability_manifest());
    let error = certify_skill(fixture.path(), &request(PriceClass::Paid), &key()).unwrap_err();
    assert!(matches!(
        error,
        CertificationError::DistributionNotAllowed(
            ocp_skill_provenance::PolicyDecision::ReviewRequired
        )
    ));
}

#[test]
fn high_risk_capability_requires_explicit_privileged_review_before_certification() {
    let high_risk = r#"{
      "schema":"ocp.skill/1",
      "skillId":"demo-skill",
      "execution":{"backend":"prompt-only"},
      "capabilities":{"mcp":[{"server":"serena","tools":["find_symbol"]}]}
    }"#;
    let fixture = fixture_root(allowed_license(), false, high_risk);
    let signing_key = key();
    let error =
        certify_skill(fixture.path(), &request(PriceClass::Free), &signing_key).unwrap_err();
    assert_eq!(error, CertificationError::PrivilegedReviewRequired);

    let mut reviewed = request(PriceClass::Free);
    reviewed.privileged_capabilities_reviewed = true;
    let certified = certify_skill(fixture.path(), &reviewed, &signing_key).unwrap();
    assert_eq!(certified.store_metadata.highest_risk, StoreRisk::High);
    assert!(certified.security_report.privileged_capabilities_reviewed);
}

#[test]
fn unknown_or_failed_security_gate_cannot_mint_ocp_certified_package() {
    let fixture = fixture_root(allowed_license(), false, zero_capability_manifest());
    let mut wrong = request(PriceClass::Free);
    wrong.security_gate_id = "phase6.99-made-up".into();
    assert_eq!(
        certify_skill(fixture.path(), &wrong, &key()).unwrap_err(),
        CertificationError::SecurityGateMismatch
    );

    let mut failed = request(PriceClass::Free);
    failed.security_gate_passed = false;
    assert_eq!(
        certify_skill(fixture.path(), &failed, &key()).unwrap_err(),
        CertificationError::SecurityGateFailed
    );
}

#[test]
fn provenance_identity_and_generated_report_files_are_not_trusted_from_source() {
    let fixture = fixture_root(allowed_license(), false, zero_capability_manifest());
    let mut bad = provenance("other-skill", allowed_license(), false);
    fs::write(
        fixture.path().join("provenance.json"),
        serde_json::to_vec_pretty(&bad).unwrap(),
    )
    .unwrap();
    assert_eq!(
        certify_skill(fixture.path(), &request(PriceClass::Free), &key()).unwrap_err(),
        CertificationError::ProvenanceSkillMismatch
    );

    bad.artifact_id = "demo-skill".into();
    fs::write(
        fixture.path().join("provenance.json"),
        serde_json::to_vec_pretty(&bad).unwrap(),
    )
    .unwrap();
    fs::write(
        fixture.path().join("SECURITY_REPORT.json"),
        "{\"passed\":true}",
    )
    .unwrap();
    assert_eq!(
        certify_skill(fixture.path(), &request(PriceClass::Free), &key()).unwrap_err(),
        CertificationError::ReservedGeneratedFile("SECURITY_REPORT.json".into())
    );
}

#[allow(dead_code)]
fn _assert_path_is_used(_: &Path) {}
