use ocp_skill_provenance::{
    sha256_hex, ArtifactKind, AssessmentMethod, DistributionIntent, ImporterIdentity,
    LicenseAssessment, LicenseEvidence, LicenseEvidenceKind, PolicyDecision, ProvenanceError,
    ProvenanceRecord, RightsStatus, SourceKind, SourceProvenance, PROVENANCE_SCHEMA_V1,
};

fn github_source() -> SourceProvenance {
    SourceProvenance {
        kind: SourceKind::Github,
        origin: "https://github.com/example/skills/tree/0123456789abcdef0123456789abcdef01234567/weather".into(),
        repository: Some("https://github.com/example/skills".into()),
        source_path: Some("skills/weather".into()),
        commit: Some("0123456789abcdef0123456789abcdef01234567".into()),
        version: None,
        content_sha256: sha256_hex(b"weather-source-v1"),
        upstream_author: Some("Example Author".into()),
    }
}

fn evidence() -> Vec<LicenseEvidence> {
    vec![LicenseEvidence {
        kind: LicenseEvidenceKind::LicenseFile,
        locator: "LICENSE".into(),
        sha256: Some(sha256_hex(b"license text")),
    }]
}

fn rights(
    redistribution: RightsStatus,
    commercial_use: RightsStatus,
    modification: RightsStatus,
) -> LicenseAssessment {
    LicenseAssessment {
        declared_expression: Some("MIT".into()),
        redistribution,
        commercial_use,
        modification,
        method: AssessmentMethod::HumanReview,
        basis: "Reviewed upstream LICENSE at pinned commit.".into(),
        evidence: evidence(),
    }
}

fn record(license: LicenseAssessment) -> ProvenanceRecord {
    ProvenanceRecord {
        schema: PROVENANCE_SCHEMA_V1.into(),
        artifact_kind: ArtifactKind::AgentSkill,
        artifact_id: "weather".into(),
        artifact_version: Some("1.0.0".into()),
        source: github_source(),
        license,
        importer: ImporterIdentity {
            name: "ocp-skill-importer".into(),
            version: "0.1.0".into(),
        },
        transformations: vec![],
    }
}

#[test]
fn pinned_github_provenance_validates_and_round_trips() {
    let provenance = record(rights(
        RightsStatus::Allowed,
        RightsStatus::Allowed,
        RightsStatus::Allowed,
    ));
    provenance.validate().expect("valid provenance");

    let json = serde_json::to_string_pretty(&provenance).expect("serialize");
    let decoded: ProvenanceRecord = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(decoded, provenance);
}

#[test]
fn github_source_requires_repository_full_commit_and_content_digest() {
    let mut source = github_source();
    source.repository = None;
    assert_eq!(
        source.validate(),
        Err(ProvenanceError::GithubRepositoryRequired)
    );

    let mut source = github_source();
    source.commit = Some("deadbeef".into());
    assert_eq!(source.validate(), Err(ProvenanceError::InvalidGithubCommit));

    let mut source = github_source();
    source.content_sha256 = "ABC".into();
    assert_eq!(
        source.validate(),
        Err(ProvenanceError::InvalidContentDigest)
    );
}

#[test]
fn remote_sources_require_an_immutable_reference() {
    for kind in [
        SourceKind::AgentSkills,
        SourceKind::ClawHub,
        SourceKind::Hermes,
        SourceKind::Url,
    ] {
        let source = SourceProvenance {
            kind,
            origin: "https://example.test/item".into(),
            repository: None,
            source_path: None,
            commit: None,
            version: None,
            content_sha256: sha256_hex(b"snapshot"),
            upstream_author: None,
        };
        assert_eq!(
            source.validate(),
            Err(ProvenanceError::MissingImmutableReference),
            "kind={kind:?}"
        );
    }
}

#[test]
fn source_path_traversal_is_rejected() {
    let mut source = github_source();
    source.source_path = Some("skills/../../secrets".into());
    assert_eq!(source.validate(), Err(ProvenanceError::InvalidSourcePath));
}

#[test]
fn public_repo_and_declared_mit_do_not_self_authorize_store_distribution() {
    let assessment = LicenseAssessment {
        declared_expression: Some("MIT".into()),
        redistribution: RightsStatus::Unknown,
        commercial_use: RightsStatus::Unknown,
        modification: RightsStatus::Unknown,
        method: AssessmentMethod::Automated,
        basis: "License string observed in upstream metadata; rights not reviewed.".into(),
        evidence: evidence(),
    };

    assert_eq!(
        assessment.policy_for(DistributionIntent::MirrorFree),
        PolicyDecision::ReviewRequired
    );
    assert_eq!(
        assessment.policy_for(DistributionIntent::MirrorPaid),
        PolicyDecision::ReviewRequired
    );
    assert_eq!(
        assessment.policy_for(DistributionIntent::IndexOnly),
        PolicyDecision::Allow
    );
}

#[test]
fn missing_license_evidence_blocks_automatic_mirroring_even_when_statuses_say_allowed() {
    let mut assessment = rights(
        RightsStatus::Allowed,
        RightsStatus::Allowed,
        RightsStatus::Allowed,
    );
    assessment.evidence.clear();

    assert_eq!(
        assessment.policy_for(DistributionIntent::MirrorFree),
        PolicyDecision::ReviewRequired
    );
    assert_eq!(
        assessment.policy_for(DistributionIntent::AdaptedPaid),
        PolicyDecision::ReviewRequired
    );
}

#[test]
fn explicit_rights_allow_original_distribution_but_adaptation_needs_modification_rights() {
    let assessment = rights(
        RightsStatus::Allowed,
        RightsStatus::Allowed,
        RightsStatus::Disallowed,
    );

    assert_eq!(
        assessment.policy_for(DistributionIntent::MirrorFree),
        PolicyDecision::Allow
    );
    assert_eq!(
        assessment.policy_for(DistributionIntent::MirrorPaid),
        PolicyDecision::Allow
    );
    assert_eq!(
        assessment.policy_for(DistributionIntent::AdaptedFree),
        PolicyDecision::Deny
    );
    assert_eq!(
        assessment.policy_for(DistributionIntent::AdaptedPaid),
        PolicyDecision::Deny
    );
}

#[test]
fn disallowed_redistribution_denies_store_mirroring_but_keeps_index_and_local_import_candidates() {
    let assessment = rights(
        RightsStatus::Disallowed,
        RightsStatus::Unknown,
        RightsStatus::Unknown,
    );

    assert_eq!(
        assessment.policy_for(DistributionIntent::MirrorFree),
        PolicyDecision::Deny
    );
    assert_eq!(
        assessment.policy_for(DistributionIntent::MirrorPaid),
        PolicyDecision::Deny
    );
    assert_eq!(
        assessment.policy_for(DistributionIntent::IndexOnly),
        PolicyDecision::Allow
    );
    assert_eq!(
        assessment.policy_for(DistributionIntent::LocalImport),
        PolicyDecision::Allow
    );
}

#[test]
fn provenance_validation_requires_auditable_license_evidence_metadata() {
    let mut provenance = record(rights(
        RightsStatus::Allowed,
        RightsStatus::Allowed,
        RightsStatus::Allowed,
    ));
    provenance.license.basis.clear();
    assert_eq!(
        provenance.validate(),
        Err(ProvenanceError::EmptyLicenseBasis)
    );

    let mut provenance = record(rights(
        RightsStatus::Allowed,
        RightsStatus::Allowed,
        RightsStatus::Allowed,
    ));
    provenance.license.evidence[0].locator.clear();
    assert_eq!(
        provenance.validate(),
        Err(ProvenanceError::EmptyEvidenceLocator)
    );

    let mut provenance = record(rights(
        RightsStatus::Allowed,
        RightsStatus::Allowed,
        RightsStatus::Allowed,
    ));
    provenance.license.evidence[0].sha256 = Some("not-a-digest".into());
    assert_eq!(
        provenance.validate(),
        Err(ProvenanceError::InvalidEvidenceDigest)
    );
}

#[test]
fn provenance_schema_is_versioned_and_strict() {
    let mut provenance = record(rights(
        RightsStatus::Allowed,
        RightsStatus::Allowed,
        RightsStatus::Allowed,
    ));
    provenance.schema = "ocp.skill-provenance/999".into();
    assert!(matches!(
        provenance.validate(),
        Err(ProvenanceError::UnsupportedSchema(_))
    ));

    let json = serde_json::to_value(record(rights(
        RightsStatus::Allowed,
        RightsStatus::Allowed,
        RightsStatus::Allowed,
    )))
    .unwrap();
    let mut object = json.as_object().unwrap().clone();
    object.insert("unexpected".into(), serde_json::json!(true));
    assert!(serde_json::from_value::<ProvenanceRecord>(serde_json::Value::Object(object)).is_err());
}
