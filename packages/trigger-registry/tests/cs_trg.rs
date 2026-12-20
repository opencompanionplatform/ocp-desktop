//! CS-TRG — TRIGGER_REGISTRY_API conformance for Sprint 0.5B.

use ocp_trigger_registry::{
    TriggerMode, TriggerRegistration, TriggerRegistry, TriggerRegistryError,
};

fn reg(skill: &str, action: &str, event: &str, mode: TriggerMode) -> TriggerRegistration {
    TriggerRegistration {
        skill_id: skill.to_owned(),
        action_id: action.to_owned(),
        event_type: event.to_owned(),
        mode,
    }
}

#[test]
fn multiple_skills_can_subscribe_to_same_event_in_deterministic_order() {
    let mut registry = TriggerRegistry::new();
    registry
        .register(reg(
            "z-skill",
            "prepare",
            "ocp.activity.state-changed",
            TriggerMode::Suggest,
        ))
        .expect("z");
    registry
        .register(reg(
            "a-skill",
            "notify",
            "ocp.activity.state-changed",
            TriggerMode::Suggest,
        ))
        .expect("a");

    let resolved = registry.resolve("ocp.activity.state-changed");
    let ids: Vec<_> = resolved
        .iter()
        .map(|trigger| (trigger.skill_id.as_str(), trigger.action_id.as_str()))
        .collect();

    assert_eq!(ids, vec![("a-skill", "notify"), ("z-skill", "prepare")]);
}

#[test]
fn unknown_event_resolves_to_empty_set() {
    let registry = TriggerRegistry::new();
    assert!(registry.resolve("ocp.activity.state-changed").is_empty());
}

#[test]
fn duplicate_registration_is_rejected() {
    let mut registry = TriggerRegistry::new();
    let trigger = reg(
        "meeting-notes",
        "prepare",
        "ocp.activity.state-changed",
        TriggerMode::Suggest,
    );
    registry.register(trigger.clone()).expect("first");
    let error = registry.register(trigger).expect_err("duplicate must fail");
    assert!(matches!(
        error,
        TriggerRegistryError::DuplicateRegistration { .. }
    ));
}

#[test]
fn malformed_event_type_is_rejected() {
    let mut registry = TriggerRegistry::new();
    let error = registry
        .register(reg(
            "meeting-notes",
            "prepare",
            "calendar.meeting-soon",
            TriggerMode::Suggest,
        ))
        .expect_err("EVENT_API grammar must be enforced");

    assert!(matches!(error, TriggerRegistryError::InvalidEventType(_)));
}

#[test]
fn empty_skill_or_action_id_is_rejected() {
    let mut registry = TriggerRegistry::new();

    assert!(matches!(
        registry.register(reg(
            "",
            "prepare",
            "ocp.activity.state-changed",
            TriggerMode::Suggest
        )),
        Err(TriggerRegistryError::EmptySkillId)
    ));

    assert!(matches!(
        registry.register(reg(
            "meeting-notes",
            " ",
            "ocp.activity.state-changed",
            TriggerMode::Suggest
        )),
        Err(TriggerRegistryError::EmptyActionId)
    ));
}

#[test]
fn unregister_one_registration_leaves_other_subscribers() {
    let mut registry = TriggerRegistry::new();
    registry
        .register(reg(
            "meeting-notes",
            "prepare",
            "ocp.activity.state-changed",
            TriggerMode::Suggest,
        ))
        .expect("meeting");
    registry
        .register(reg(
            "activity-helper",
            "explain",
            "ocp.activity.state-changed",
            TriggerMode::AutomaticSafe,
        ))
        .expect("helper");

    assert!(registry.unregister("meeting-notes", "prepare", "ocp.activity.state-changed"));

    let resolved = registry.resolve("ocp.activity.state-changed");
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].skill_id, "activity-helper");
}

#[test]
fn unregister_skill_removes_all_owned_triggers_only() {
    let mut registry = TriggerRegistry::new();
    for event in ["ocp.activity.state-changed", "ocp.runtime.input-captured"] {
        registry
            .register(reg("meeting-notes", "prepare", event, TriggerMode::Suggest))
            .expect("meeting registration");
    }
    registry
        .register(reg(
            "other-skill",
            "observe",
            "ocp.activity.state-changed",
            TriggerMode::Suggest,
        ))
        .expect("other");

    assert_eq!(registry.unregister_skill("meeting-notes"), 2);
    assert_eq!(registry.resolve("ocp.activity.state-changed").len(), 1);
    assert!(registry.resolve("ocp.runtime.input-captured").is_empty());
}

#[test]
fn automatic_safe_mode_is_metadata_not_execution() {
    let mut registry = TriggerRegistry::new();
    registry
        .register(reg(
            "safe-helper",
            "prepare",
            "ocp.activity.state-changed",
            TriggerMode::AutomaticSafe,
        ))
        .expect("registration");

    let resolved = registry.resolve("ocp.activity.state-changed");
    assert_eq!(resolved[0].mode, TriggerMode::AutomaticSafe);
    // The Registry only returns metadata; there is deliberately no execute API.
}
