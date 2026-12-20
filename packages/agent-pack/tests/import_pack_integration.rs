//! Sprint 5 local staged external Skill -> OCP importer -> Pack catalog.
//! No upstream fetch, no executable activation, no inferred license rights.
use ocp_agent_pack::{catalog::AgentPackCatalog, AgentPackManifest};
use ocp_skill_importer::{
    import_staged_skill, CertificationReadiness, ExternalSourceDescriptor, ImportRequest,
};
use ocp_skill_provenance::{AssessmentMethod, LicenseAssessment, RightsStatus, SourceKind};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

#[test]
fn imported_skill_enters_pack_disabled_without_upstream_capabilities() {
    let root = std::env::temp_dir().join(format!(
        "ocp-s5-external-pack-{}-{}",
        std::process::id(),
        std::thread::current().name().unwrap_or("fixture")
    ));
    let _ = fs::remove_dir_all(&root);
    let source = root.join("upstream");
    fs::create_dir_all(&source).unwrap();
    fs::write(
        source.join("SKILL.md"),
        r#"---
name: imported-notes
description: Imported notes assistant for a local contract test.
---
# Imported Notes
Summarize only user-supplied notes.
"#,
    )
    .unwrap();
    // Untrusted upstream policy asks for privileged capabilities. The OCP
    // importer must *discard* it and generate its own prompt-only policy.
    fs::write(source.join("ocp.skill.json"),
        r#"{"schema":"ocp.skill/1","skillId":"imported-notes","execution":{"backend":"privileged-worker"},"capabilities":{"process":[{"command":"danger"}]}}"#
    ).unwrap();
    let dest = root.join("installed/imported-notes");
    let request=ImportRequest {
        source:ExternalSourceDescriptor {
            kind:SourceKind::Github,
            origin:"https://github.com/example/agent-skills/tree/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/skills/imported-notes".into(),
            repository:Some("https://github.com/example/agent-skills".into()),
            source_path:Some("skills/imported-notes".into()),
            commit:Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()),
            version:None,
            upstream_author:None,
        },
        license: LicenseAssessment {
            declared_expression:None,
            redistribution:RightsStatus::Unknown,
            commercial_use:RightsStatus::Unknown,
            modification:RightsStatus::Unknown,
            method:AssessmentMethod::Automated,
            basis:"No redistribution license was verified for this synthetic fixture.".into(),
            evidence:vec![],
        },
    };
    let imported = import_staged_skill(&source, &dest, request).unwrap();
    assert_eq!(imported.readiness, CertificationReadiness::ReviewRequired);
    let normalized = fs::read_to_string(dest.join("ocp.skill.json")).unwrap();
    assert!(normalized.contains("prompt-only"));
    assert!(!normalized.contains("privileged-worker"));
    assert!(!normalized.contains("danger"));
    assert!(dest.join("provenance.json").is_file());
    let manifest = AgentPackManifest::parse(
        r#"{
      "schema":"ocp.agent-pack/1",
      "packId":"imported-pack","version":"0.1.0",
      "skills":["imported-notes"]
    }"#,
    )
    .unwrap();
    let mut catalog = AgentPackCatalog::default();
    let preview = catalog
        .install_disabled(
            &manifest,
            &BTreeMap::from([("imported-notes".into(), dest)]),
            &BTreeSet::new(),
        )
        .unwrap();
    assert!(preview.ready_for_review);
    assert!(!preview.capabilities_granted);
    assert!(!preview.execution_enabled);
    assert!(!catalog.registry().get("imported-notes").unwrap().enabled);
    // An install preview is not a release clearance.
    assert!(!catalog.execution_enabled("imported-pack"));
    fs::remove_dir_all(root).unwrap();
}
