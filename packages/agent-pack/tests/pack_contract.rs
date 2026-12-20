use ocp_agent_pack::catalog::{AgentPackCatalog, PackCatalogError};
use ocp_agent_pack::lifecycle::PackInstallError;
use ocp_agent_pack::{
    expanded_permissions, review_pack, AgentPackManifest, McpRequirement, PackError,
};
use ocp_skill_capability::CapabilityManifest;
use ocp_skill_registry::SkillRegistry;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(1);

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "ocp-s5-pack-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn skill(&self, id: &str, extra: &str) -> PathBuf {
        let root = self.0.join(id);
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("SKILL.md"),
            format!(
                "---\nname: {id}\ndescription: Local test-only Skill.\n---\n\n# Untrusted body\n"
            ),
        )
        .unwrap();
        fs::write(root.join("ocp.skill.json"), format!(
            r#"{{"schema":"ocp.skill/1","skillId":"{id}","execution":{{"backend":"prompt-only"}}{extra}}}"#,
        )).unwrap();
        root
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn pack(id: &str, ids: &[&str], tools: &[(&str, &str)]) -> AgentPackManifest {
    let json = serde_json::json!({
        "schema":"ocp.agent-pack/1",
        "packId":id, "version":"1.0.0",
        "skills":ids,
        "mcpTools":tools.iter().map(|(server, tool)|serde_json::json!({
            "server":server,"tool":tool
        })).collect::<Vec<_>>()
    });
    AgentPackManifest::parse(&json.to_string()).unwrap()
}
fn policy(id: &str, extra: &str) -> CapabilityManifest {
    CapabilityManifest::parse(&format!(
        r#"{{"schema":"ocp.skill/1","skillId":"{id}","execution":{{"backend":"prompt-only"}}{extra}}}"#
    ), id).unwrap()
}

#[test]
fn s5_pack_rejects_malformed_unknown_or_duplicate_dependencies() {
    for raw in [
        r#"{"schema":"ocp.agent-pack/1","packId":"developer","version":"1.0.0","skills":[]}"#,
        r#"{"schema":"ocp.agent-pack/1","packId":"../root","version":"1.0.0","skills":["code"]}"#,
        r#"{"schema":"ocp.agent-pack/1","packId":"dev","version":"1.0.0","skills":["same","same"]}"#,
        r#"{"schema":"ocp.agent-pack/1","packId":"dev","version":"1.0.0","skills":["safe"],"mcpTools":[{"server":"github","tool":"read"},{"server":"github","tool":"read"}]}"#,
        r#"{"schema":"ocp.agent-pack/1","packId":"dev","version":"1.0.0","skills":["safe"],"autoGrant":true}"#,
        r#"{"schema":"unknown","packId":"dev","version":"1.0.0","skills":["safe"]}"#,
        r#"{"schema":"ocp.agent-pack/1","packId":"dev","version":"1.0.0","skills":["../escape"]}"#,
    ] {
        assert!(AgentPackManifest::parse(raw).is_err(), "{raw}");
    }
    assert_eq!(
        AgentPackManifest::parse(&"x".repeat(65537)),
        Err(PackError::TooLarge)
    );
}

#[test]
fn s5_pack_preview_aggregates_exact_scopes_and_denies_all_grants() {
    let pack = pack(
        "developer-pack",
        &["review", "source"],
        &[("github", "get-file")],
    );
    let mut policies = BTreeMap::new();
    policies.insert("review".to_string(), policy("review", ""));
    policies.insert("source".to_string(), policy("source",
        r#","capabilities":{"network":[{"host":"api.example.test","port":443,"protocol":"https"}],"mcp":[{"server":"github","tools":["get-file"]}]}"#));
    let mut connected = BTreeSet::new();
    connected.insert(McpRequirement {
        server: "github".into(),
        tool: "get-file".into(),
    });
    let result = review_pack(&pack, &policies, &connected).unwrap();
    assert!(result.ready_for_review);
    assert!(result.missing_skills.is_empty());
    assert!(result.missing_connectors.is_empty());
    assert!(result
        .permission_preview
        .iter()
        .any(|p| p.contains("api.example.test")));
    assert!(result.requires_user_review);
    assert!(!result.capabilities_granted);
    assert!(!result.execution_enabled);
}

#[test]
fn s5_pack_missing_connector_or_skill_cannot_be_review_ready() {
    let pack = pack(
        "office-pack",
        &["notes", "summarizer"],
        &[("workspace", "files")],
    );
    let mut policies = BTreeMap::new();
    policies.insert("notes".into(), policy("notes", ""));
    let preview = review_pack(&pack, &policies, &BTreeSet::new()).unwrap();
    assert!(!preview.ready_for_review);
    assert_eq!(preview.missing_skills, vec!["summarizer"]);
    assert_eq!(preview.missing_connectors.len(), 1);
    assert!(!preview.capabilities_granted);
    policies.insert("summarizer".into(), policy("wrong-id", ""));
    assert_eq!(
        review_pack(&pack, &policies, &BTreeSet::new()),
        Err(PackError::PolicyIdentityMismatch)
    );
}

#[test]
fn s5_pack_expansion_detects_another_host_in_same_category() {
    let pack = pack("dev", &["source"], &[]);
    let mut before = BTreeMap::new();
    before.insert(
        "source".into(),
        policy(
            "source",
            r#","capabilities":{"network":[{"host":"api.a.test","port":443,"protocol":"https"}]}"#,
        ),
    );
    let prev = review_pack(&pack, &before, &BTreeSet::new()).unwrap();
    before.insert("source".into(),policy("source",
        r#","capabilities":{"network":[{"host":"api.a.test","port":443,"protocol":"https"},{"host":"api.b.test","port":443,"protocol":"https"}]}"#));
    let updated = review_pack(&pack, &before, &BTreeSet::new()).unwrap();
    let expansion = expanded_permissions(&prev, &updated);
    assert_eq!(expansion.len(), 1);
    assert!(expansion.iter().next().unwrap().contains("api.b.test"));
}

#[test]
fn s5_pack_catalog_stages_all_or_nothing_with_skills_disabled() {
    let tmp = Fixture::new();
    let a = tmp.skill("notes", "");
    let b = tmp.skill("summary", "");
    let mut roots = BTreeMap::new();
    roots.insert("notes".into(), a);
    let manifest = pack("office", &["notes", "summary"], &[]);
    let mut catalog = AgentPackCatalog::new(SkillRegistry::new());
    assert_eq!(
        catalog.install_disabled(&manifest, &roots, &BTreeSet::new()),
        Err(PackCatalogError::Stage(PackInstallError::MissingSource(
            "summary".into()
        )))
    );
    assert_eq!(catalog.len(), 0);
    assert_eq!(catalog.registry().len(), 0);
    roots.insert("summary".into(), b);
    let plan = catalog
        .install_disabled(&manifest, &roots, &BTreeSet::new())
        .unwrap();
    assert!(plan.ready_for_review);
    assert_eq!(catalog.len(), 1);
    for id in ["notes", "summary"] {
        assert!(!catalog.registry().get(id).unwrap().enabled);
    }
    assert!(!catalog.execution_enabled("office"));
    assert_eq!(
        catalog.install_disabled(&manifest, &roots, &BTreeSet::new()),
        Err(PackCatalogError::UpdateNeedsIndependentReview)
    );
}

#[test]
fn s5_pack_catalog_refuses_partial_connector_and_policy_failures() {
    let tmp = Fixture::new();
    let a = tmp.skill(
        "notes",
        r#","capabilities":{"mcp":[{"server":"workspace","tools":["files"]}]}"#,
    );
    let mut roots = BTreeMap::new();
    roots.insert("notes".into(), a.clone());
    let manifest = pack("office", &["notes"], &[("workspace", "files")]);
    let mut catalog = AgentPackCatalog::default();
    assert_eq!(
        catalog.install_disabled(&manifest, &roots, &BTreeSet::new()),
        Err(PackCatalogError::Stage(
            PackInstallError::DependencyUnavailable
        ))
    );
    assert_eq!(catalog.registry().len(), 0);
    assert_eq!(catalog.len(), 0);

    fs::remove_file(a.join("ocp.skill.json")).unwrap();
    let plain = pack("plain", &["notes"], &[]);
    assert_eq!(
        catalog.install_disabled(&plain, &roots, &BTreeSet::new()),
        Err(PackCatalogError::Stage(
            PackInstallError::PolicyUnavailable("notes".into())
        ))
    );
    assert_eq!(catalog.registry().len(), 0);
}

#[test]
fn s5_pack_uninstall_keeps_shared_skills_but_rolls_back_exclusive_ones() {
    let tmp = Fixture::new();
    let a = tmp.skill("shared", "");
    let b = tmp.skill("onlydev", "");
    let c = tmp.skill("onlyoffice", "");
    let roots = BTreeMap::from([
        ("shared".into(), a),
        ("onlydev".into(), b),
        ("onlyoffice".into(), c),
    ]);
    let mut catalog = AgentPackCatalog::default();
    catalog
        .install_disabled(
            &pack("developer", &["shared", "onlydev"], &[]),
            &roots,
            &BTreeSet::new(),
        )
        .unwrap();
    catalog
        .install_disabled(
            &pack("office", &["shared", "onlyoffice"], &[]),
            &roots,
            &BTreeSet::new(),
        )
        .unwrap();
    assert_eq!(catalog.registry().len(), 3);
    catalog.uninstall("developer").unwrap();
    assert!(catalog.registry().get("shared").is_some());
    assert!(catalog.registry().get("onlydev").is_none());
    assert!(catalog.registry().get("onlyoffice").is_some());
    catalog.uninstall("office").unwrap();
    assert!(catalog.registry().is_empty());
}

#[test]
fn s5_pack_update_without_expansion_keeps_catalog_atomic() {
    let tmp = Fixture::new();
    let a = tmp.skill("notes", "");
    let b = tmp.skill("summarizer", "");
    let roots = BTreeMap::from([("notes".into(), a), ("summarizer".into(), b)]);
    let mut catalog = AgentPackCatalog::default();
    let original = pack("office", &["notes", "summarizer"], &[]);
    catalog
        .install_disabled(&original, &roots, &BTreeSet::new())
        .unwrap();

    let mut safe_update = original.clone();
    safe_update.version = "1.0.1".into();
    catalog
        .update_without_expansion(&safe_update, &roots, &BTreeSet::new())
        .unwrap();
    assert!(catalog.registry().get("notes").is_some());
    assert!(catalog.registry().get("summarizer").is_some());
    assert_eq!(catalog.len(), 1);
    assert!(!catalog.execution_enabled("office"));
    let removed = pack("office", &["notes"], &[]);
    assert_eq!(
        catalog.update_without_expansion(&removed, &roots, &BTreeSet::new()),
        Err(PackCatalogError::UpdateNeedsIndependentReview)
    );
}

#[test]
fn s5_pack_update_with_new_capability_requires_independent_review() {
    let tmp = Fixture::new();
    let a = tmp.skill("notes", "");
    let b=tmp.skill("network-tool",
        r#","capabilities":{"network":[{"host":"api.example.test","port":443,"protocol":"https"}]}"#);
    let roots = BTreeMap::from([("notes".into(), a), ("network-tool".into(), b)]);
    let mut catalog = AgentPackCatalog::default();
    let original = pack("office", &["notes"], &[]);
    catalog
        .install_disabled(&original, &roots, &BTreeSet::new())
        .unwrap();
    let changed = pack("office", &["notes", "network-tool"], &[]);
    assert_eq!(
        catalog.update_without_expansion(&changed, &roots, &BTreeSet::new()),
        Err(PackCatalogError::UpdateNeedsIndependentReview)
    );
    assert!(catalog.registry().get("network-tool").is_none());
    assert_eq!(
        catalog.get_review("office").unwrap().available_skills,
        vec!["notes"]
    );
}

#[test]
fn s5_pack_cannot_invent_mcp_tool_outside_skill_declared_policy() {
    let manifest = pack("developer", &["review"], &[("github", "delete-repository")]);
    let policies = BTreeMap::from([("review".into(), policy("review", ""))]);
    let connected = BTreeSet::from([McpRequirement {
        server: "github".into(),
        tool: "delete-repository".into(),
    }]);
    assert_eq!(
        review_pack(&manifest, &policies, &connected),
        Err(PackError::McpToolNotDeclaredBySkill)
    );
}

#[test]
fn s5_real_essentials_office_and_developer_pack_content_installs_disabled() {
    let crate_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let examples = crate_root.join("../../examples/skills/essentials");
    let mut catalog = AgentPackCatalog::default();
    let cases = [
        (
            "office-pack",
            vec![
                "meeting-notes",
                "email-assistant",
                "document-summary",
                "task-prioritizer",
                "translate-rewrite",
                "weekly-report",
                "pdf-assistant",
                "personal-budget",
            ],
        ),
        ("developer-pack", vec!["code-review", "test-plan"]),
    ];
    for (name, expected) in cases {
        let path = crate_root.join(format!("examples/{name}.json"));
        let json = fs::read_to_string(path).unwrap();
        let pack = AgentPackManifest::parse(&json).unwrap();
        assert_eq!(pack.pack_id, name);
        assert_eq!(pack.skills, expected);
        let roots = pack
            .skills
            .iter()
            .map(|id| (id.clone(), examples.join(id)))
            .collect();
        let review = catalog
            .install_disabled(&pack, &roots, &BTreeSet::new())
            .unwrap();
        assert!(review.ready_for_review);
        assert!(!review.capabilities_granted);
        assert!(!review.execution_enabled);
        assert!(review.permission_preview.is_empty());
        for id in expected {
            assert!(!catalog.registry().get(id).unwrap().enabled);
        }
    }
    assert_eq!(catalog.registry().len(), 10);
    catalog.uninstall("developer-pack").unwrap();
    assert_eq!(catalog.registry().len(), 8);
    catalog.uninstall("office-pack").unwrap();
    assert!(catalog.registry().is_empty());
}

#[test]
fn s5_pack_routing_enable_disable_preserves_shared_dependencies() {
    let tmp = Fixture::new();
    let shared = tmp.skill("shared", "");
    let office = tmp.skill("office", "");
    let dev = tmp.skill("developer", "");
    let roots = BTreeMap::from([
        ("shared".into(), shared),
        ("office".into(), office),
        ("developer".into(), dev),
    ]);
    let mut catalog = AgentPackCatalog::default();
    catalog
        .install_disabled(
            &pack("office-pack", &["shared", "office"], &[]),
            &roots,
            &BTreeSet::new(),
        )
        .unwrap();
    catalog
        .install_disabled(
            &pack("developer-pack", &["shared", "developer"], &[]),
            &roots,
            &BTreeSet::new(),
        )
        .unwrap();
    assert!(!catalog.registry().get("shared").unwrap().enabled);
    catalog.set_routing_enabled("office-pack", true).unwrap();
    assert!(catalog.registry().get("shared").unwrap().enabled);
    assert!(catalog.registry().get("office").unwrap().enabled);
    assert!(!catalog.registry().get("developer").unwrap().enabled);
    catalog.set_routing_enabled("developer-pack", true).unwrap();
    catalog.set_routing_enabled("office-pack", false).unwrap();
    assert!(catalog.registry().get("shared").unwrap().enabled);
    assert!(!catalog.registry().get("office").unwrap().enabled);
    assert!(catalog.registry().get("developer").unwrap().enabled);
    assert!(!catalog.execution_enabled("developer-pack"));
    catalog.uninstall("developer-pack").unwrap();
    assert!(catalog.registry().get("developer").is_none());
    assert!(!catalog.registry().get("shared").unwrap().enabled);
    assert!(catalog.registry().get("office").is_some());
}

#[test]
fn s5_pack_preserves_legacy_enabled_skill_after_uninstall() {
    let tmp = Fixture::new();
    let existing = tmp.skill("existing", "");
    let mut registry = SkillRegistry::new();
    registry.install(&existing).unwrap();
    registry.set_enabled("existing", true).unwrap();
    let mut catalog = AgentPackCatalog::new(registry);
    let manifest = pack("office", &["existing"], &[]);
    catalog
        .install_disabled(&manifest, &BTreeMap::new(), &BTreeSet::new())
        .unwrap();
    catalog.set_routing_enabled("office", true).unwrap();
    catalog.set_routing_enabled("office", false).unwrap();
    assert!(catalog.registry().get("existing").unwrap().enabled);
    catalog.uninstall("office").unwrap();
    assert!(catalog.registry().get("existing").unwrap().enabled);
}

#[test]
fn s5_office_pack_updates_real_router_catalog_without_process_restart() {
    let crate_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let pack = AgentPackManifest::parse(
        &fs::read_to_string(crate_root.join("examples/office-pack.json")).unwrap(),
    )
    .unwrap();
    let roots = pack
        .skills
        .iter()
        .map(|id| {
            (
                id.clone(),
                crate_root.join("../../examples/skills/essentials").join(id),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut catalog = AgentPackCatalog::default();
    catalog
        .install_disabled(&pack, &roots, &BTreeSet::new())
        .unwrap();
    assert!(catalog.registry().actions().is_empty());
    catalog.set_routing_enabled("office-pack", true).unwrap();
    assert!(catalog
        .registry()
        .actions()
        .contains("meeting-notes.prepare"));
    assert!(catalog
        .registry()
        .actions()
        .contains("email-assistant.draft"));
    assert!(catalog
        .registry()
        .actions()
        .contains("pdf-assistant.answer"));
    // Pack enablement never grants a Capability Broker permit.
    assert!(!catalog.execution_enabled("office-pack"));
    catalog.set_routing_enabled("office-pack", false).unwrap();
    assert!(catalog.registry().actions().is_empty());
    catalog.uninstall("office-pack").unwrap();
    assert!(catalog.registry().actions().is_empty());
}

#[test]
fn s5_pack_rejects_policy_drift_from_an_already_registered_skill() {
    let tmp = Fixture::new();
    let root = tmp.skill("notes", "");
    let mut registry = SkillRegistry::new();
    registry.install(&root).unwrap();
    fs::write(root.join("ocp.skill.json"),
        r#"{"schema":"ocp.skill/1","skillId":"notes","execution":{"backend":"prompt-only"},"capabilities":{"network":[{"host":"new.example.test","port":443,"protocol":"https"}]}}"#
    ).unwrap();
    let mut catalog = AgentPackCatalog::new(registry);
    let p = pack("office", &["notes"], &[]);
    assert_eq!(
        catalog.install_disabled(&p, &BTreeMap::new(), &BTreeSet::new()),
        Err(PackCatalogError::Stage(PackInstallError::RegistryRejected(
            "notes".into()
        )))
    );
    assert_eq!(catalog.len(), 0);
    assert!(catalog.registry().get("notes").is_some());
    assert!(!catalog.registry().get("notes").unwrap().enabled);
}

#[test]
fn s5_restart_restores_only_revalidated_disabled_inventory() {
    let temp = Fixture::new();
    let first = temp.skill("notes", "");
    let second = temp.skill("summary", "");
    let roots = BTreeMap::from([
        ("notes".into(), first.clone()),
        ("summary".into(), second.clone()),
    ]);
    let first_pack = pack("office", &["notes"], &[]);
    let second_pack = pack("developer", &["summary"], &[]);
    let manifests = [first_pack.clone(), second_pack.clone()];
    let mut before = AgentPackCatalog::restore_disabled(
        SkillRegistry::new(),
        &manifests,
        &roots,
        &BTreeSet::new(),
    )
    .unwrap();
    before.set_routing_enabled("office", true).unwrap();
    assert!(before.registry().get("notes").unwrap().enabled);
    // After restart, no old enablement/grant can be replayed from Pack JSON.
    let restored = AgentPackCatalog::restore_disabled(
        SkillRegistry::new(),
        &manifests,
        &roots,
        &BTreeSet::new(),
    )
    .unwrap();
    assert_eq!(restored.len(), 2);
    assert!(!restored.routing_enabled("office"));
    assert!(!restored.registry().get("notes").unwrap().enabled);
    assert!(!restored.registry().get("summary").unwrap().enabled);
    assert!(!restored.execution_enabled("office"));
    fs::remove_file(second.join("ocp.skill.json")).unwrap();
    assert!(
        AgentPackCatalog::restore_disabled(
            SkillRegistry::new(),
            &manifests,
            &roots,
            &BTreeSet::new()
        )
        .is_err(),
        "any missing policy must abort complete restore"
    );
}

#[test]
fn s5_pack_rejects_conflicting_signed_skill_bytes_under_shared_id() {
    let tmp = Fixture::new();
    let first = tmp.skill("shared", "");
    let second_parent = tmp.0.join("second-pack");
    fs::create_dir_all(&second_parent).unwrap();
    let second = second_parent.join("shared");
    fs::create_dir_all(&second).unwrap();
    fs::write(
        second.join("SKILL.md"),
        "---\nname: shared\ndescription: Different content.\n---\n# Changed",
    )
    .unwrap();
    fs::write(
        second.join("ocp.skill.json"),
        r#"{"schema":"ocp.skill/1","skillId":"shared","execution":{"backend":"prompt-only"}}"#,
    )
    .unwrap();
    let first_sources = BTreeMap::from([("shared".into(), first)]);
    let second_sources = BTreeMap::from([("shared".into(), second)]);
    let mut catalog = AgentPackCatalog::default();
    catalog
        .install_disabled(
            &pack("first", &["shared"], &[]),
            &first_sources,
            &BTreeSet::new(),
        )
        .unwrap();
    assert_eq!(
        catalog.install_disabled(
            &pack("second", &["shared"], &[]),
            &second_sources,
            &BTreeSet::new()
        ),
        Err(PackCatalogError::Stage(PackInstallError::RegistryRejected(
            "shared".into()
        )))
    );
    assert_eq!(catalog.len(), 1);
}
