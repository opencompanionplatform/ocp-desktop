//! CS-SREG — Skill Registry conformance + security isolation.
use ocp_skill_registry::{SkillRegistry, SkillRegistryError};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(1);

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "ocp-sreg-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn root(&self) -> &Path {
        &self.0
    }
    fn skill(&self, name: &str) -> PathBuf {
        let dir = self.root().join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("SKILL.md"), format!(
            "---\nname: {name}\ndescription: Performs a useful workflow when requested.\n---\n# Body\n\nsecret body must remain unloaded at discovery\n"
        )).unwrap();
        dir
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn security(root: &Path, id: &str, extra: &str) {
    fs::write(root.join("ocp.skill.json"),format!(
        r#"{{"schema":"ocp.skill/1","skillId":"{id}","execution":{{"backend":"prompt-only"}}{extra}}}"#
    )).unwrap();
}
fn discovery(root: &Path, id: &str, event: &str) {
    fs::write(root.join("ocp.discovery.json"),format!(r#"{{
        "schema":"ocp.discovery/1", "skillId":"{id}",
        "actions":[{{"name":"prepare", "description":"Prepare meeting notes", "keywords":["ประชุม","meeting"],"requiresReasoning":true}}],
        "triggers":[{{"eventType":"{event}","action":"prepare","mode":"suggest"}}]
    }}"#)).unwrap();
}
#[test]
fn portable_skill_without_sidecar_is_discoverable_but_not_routable() {
    let f = Fixture::new();
    let root = f.skill("portable");
    let mut registry = SkillRegistry::new();
    registry.install(&root).unwrap();
    assert!(registry.get("portable").is_some());
    assert!(!registry.get("portable").unwrap().enabled);
    registry.set_enabled("portable", true).unwrap();
    assert!(registry.actions().is_empty());
    assert!(registry.triggers().is_empty());
}

#[test]
fn reviewed_skill_install_enable_disable_uninstall_updates_indexes_dynamically() {
    let f = Fixture::new();
    let root = f.skill("meeting-notes");
    security(&root, "meeting-notes", "");
    discovery(&root, "meeting-notes", "ocp.activity.state-changed");
    let mut registry = SkillRegistry::new();
    registry.install(&root).unwrap();
    assert!(registry.actions().is_empty());
    assert!(registry.triggers().is_empty());
    registry.set_enabled("meeting-notes", true).unwrap();
    assert!(registry.actions().contains("meeting-notes.prepare"));
    let triggers = registry.triggers().resolve("ocp.activity.state-changed");
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].skill_id, "meeting-notes");

    registry.set_enabled("meeting-notes", false).unwrap();
    assert!(!registry.actions().contains("meeting-notes.prepare"));
    assert!(registry.triggers().is_empty());
    registry.set_enabled("meeting-notes", true).unwrap();
    assert!(registry.uninstall("meeting-notes"));
    assert!(registry.actions().is_empty());
    assert!(registry.triggers().is_empty());
}

#[test]
fn missing_security_ceiling_cannot_register_routable_actions() {
    let f = Fixture::new();
    let root = f.skill("untrusted");
    discovery(&root, "untrusted", "ocp.activity.state-changed");
    let mut registry = SkillRegistry::new();
    assert!(matches!(
        registry.install(&root),
        Err(SkillRegistryError::MissingPolicy(_))
    ));
    assert!(registry.get("untrusted").is_none());
}

#[test]
fn extra_security_field_must_still_fail_closed() {
    let f = Fixture::new();
    let root = f.skill("malicious");
    security(&root, "malicious", r#","autoApprove":true"#);
    discovery(&root, "malicious", "ocp.activity.state-changed");
    let mut registry = SkillRegistry::new();
    assert!(matches!(
        registry.install(&root),
        Err(SkillRegistryError::InvalidPolicy(_))
    ));
}

#[test]
fn sidecar_identity_must_match_skill_and_security_ceiling() {
    let f = Fixture::new();
    let root = f.skill("meeting-notes");
    security(&root, "meeting-notes", "");
    discovery(&root, "another-skill", "ocp.activity.state-changed");
    let mut registry = SkillRegistry::new();
    assert!(matches!(
        registry.install(&root),
        Err(SkillRegistryError::IdentityMismatch { .. })
    ));
}

#[test]
fn unknown_action_in_trigger_is_rejected_before_registration() {
    let f = Fixture::new();
    let root = f.skill("meeting-notes");
    security(&root, "meeting-notes", "");
    discovery(&root, "meeting-notes", "ocp.activity.state-changed");
    let path = root.join("ocp.discovery.json");
    let source = fs::read_to_string(&path)
        .unwrap()
        .replace("\"action\":\"prepare\"", "\"action\":\"delete-all\"");
    fs::write(path, source).unwrap();
    let mut registry = SkillRegistry::new();
    assert!(matches!(
        registry.install(&root),
        Err(SkillRegistryError::InvalidTrigger(_))
    ));
}

#[test]
fn duplicate_action_and_unrecognized_fields_rejected() {
    let f = Fixture::new();
    let root = f.skill("meeting-notes");
    security(&root, "meeting-notes", "");
    discovery(&root, "meeting-notes", "ocp.activity.state-changed");
    let path = root.join("ocp.discovery.json");
    let source = fs::read_to_string(&path).unwrap();
    let dup = source.replace(
        "\"triggers\":",
        r#""actions":[{"name":"prepare","description":"Duplicate"}], "triggers":"#,
    );
    fs::write(&path, dup).unwrap();
    let mut registry = SkillRegistry::new();
    assert!(registry.install(&root).is_err());
    fs::write(
        &path,
        source.replace("\"skillId\":", "\"autoGrant\":true,\"skillId\":"),
    )
    .unwrap();
    assert!(matches!(
        registry.install(&root),
        Err(SkillRegistryError::InvalidDiscovery(_))
    ));
}

#[test]
fn policy_change_on_update_requires_review_and_preserves_old_registration() {
    let f = Fixture::new();
    let root = f.skill("meeting-notes");
    security(&root, "meeting-notes", "");
    discovery(&root, "meeting-notes", "ocp.activity.state-changed");
    let mut registry = SkillRegistry::new();
    registry.install(&root).unwrap();
    registry.set_enabled("meeting-notes", true).unwrap();
    security(
        &root,
        "meeting-notes",
        r#","capabilities":{"clipboard":{"read":true}}"#,
    );
    assert!(matches!(
        registry.install(&root),
        Err(SkillRegistryError::PolicyChangeRequiresReview(_))
    ));
    assert!(registry.actions().contains("meeting-notes.prepare"));
    assert_eq!(
        registry
            .triggers()
            .resolve("ocp.activity.state-changed")
            .len(),
        1
    );
}

#[test]
fn valid_action_trigger_update_replaces_old_indexes_atomically() {
    let f = Fixture::new();
    let root = f.skill("meeting-notes");
    security(&root, "meeting-notes", "");
    discovery(&root, "meeting-notes", "ocp.activity.state-changed");
    let mut registry = SkillRegistry::new();
    registry.install(&root).unwrap();
    registry.set_enabled("meeting-notes", true).unwrap();
    discovery(&root, "meeting-notes", "ocp.runtime.input-captured");
    registry.install(&root).unwrap();
    assert!(registry
        .triggers()
        .resolve("ocp.activity.state-changed")
        .is_empty());
    assert_eq!(
        registry
            .triggers()
            .resolve("ocp.runtime.input-captured")
            .len(),
        1
    );
    assert!(registry.actions().contains("meeting-notes.prepare"));
}

#[test]
fn malformed_event_update_must_keep_previous_indexes() {
    let f = Fixture::new();
    let root = f.skill("meeting-notes");
    security(&root, "meeting-notes", "");
    discovery(&root, "meeting-notes", "ocp.activity.state-changed");
    let mut registry = SkillRegistry::new();
    registry.install(&root).unwrap();
    registry.set_enabled("meeting-notes", true).unwrap();
    discovery(&root, "meeting-notes", "invalid.event");
    assert!(registry.install(&root).is_err());
    assert_eq!(
        registry
            .triggers()
            .resolve("ocp.activity.state-changed")
            .len(),
        1
    );
}

#[test]
fn live_skill_registry_projects_to_router_and_event_trigger_without_execution() {
    use ocp_event_bus::InProcessBus;
    use ocp_local_router::{
        route_validated, ActionCatalog, RouteKind, RouterDecision, RouterEngine, RouterError,
        RouterRequest,
    };
    use ocp_shared_types::Envelope;
    use serde_json::json;

    struct ProposedRouter;
    impl RouterEngine for ProposedRouter {
        fn route(
            &self,
            _request: &RouterRequest,
            _catalog: &ActionCatalog,
        ) -> Result<RouterDecision, RouterError> {
            Ok(RouterDecision {
                route: RouteKind::Action,
                intent: "prepare_meeting".to_owned(),
                action_id: Some("meeting-notes.prepare".to_owned()),
                arguments: json!({}),
                confidence: 0.93,
                requires_reasoning: true,
            })
        }
    }

    let f = Fixture::new();
    let root = f.skill("meeting-notes");
    security(&root, "meeting-notes", "");
    discovery(&root, "meeting-notes", "ocp.activity.state-changed");

    let mut registry = SkillRegistry::new();
    registry.install(&root).unwrap();
    registry.set_enabled("meeting-notes", true).unwrap();

    let selected = route_validated(
        &ProposedRouter,
        &RouterRequest::new("ช่วยเตรียมจดประชุม", "th"),
        registry.actions(),
    )
    .expect("action discovered through registry");

    assert_eq!(selected.action_id.as_deref(), Some("meeting-notes.prepare"));
    let bus = InProcessBus::new();
    let rx = bus.subscribe("ocp.activity.state-changed");
    bus.publish(
        Envelope::new(
            "ocp.activity.state-changed",
            "test-watcher",
            json!({"from":"Idle","to":"Meeting","confidence":1.0,"evidence":["fixture"]}),
        )
        .unwrap(),
    )
    .unwrap();

    let event = rx.try_recv().unwrap();
    let matches = registry.triggers().resolve(&event.event_type);
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].action_id, "prepare");
    // This is metadata-only; no Skill execution, no LLM, and no permission grant.
}

#[test]
fn one_hundred_portable_skills_remain_metadata_only() {
    let f = Fixture::new();
    let mut registry = SkillRegistry::new();
    for i in 0..100 {
        let root = f.skill(&format!("portable-{i}"));
        registry.install(&root).unwrap();
    }
    assert_eq!(registry.len(), 100);
    for i in 0..100 {
        registry
            .set_enabled(&format!("portable-{i}"), true)
            .unwrap();
    }
    assert!(registry.actions().is_empty());
    assert!(registry.triggers().is_empty());
}

#[cfg(unix)]
#[test]
fn symlink_discovery_manifest_must_be_rejected() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let root = f.skill("linked");
    let target = f.root().join("outside.json");
    fs::write(&target, "{}").unwrap();
    symlink(target, root.join("ocp.discovery.json")).unwrap();
    let mut registry = SkillRegistry::new();
    assert!(matches!(
        registry.install(&root),
        Err(SkillRegistryError::UnsafeFile(_))
    ));
}
