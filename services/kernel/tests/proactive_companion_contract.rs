#![cfg(feature = "proactive-companion-v1")]

use ocp_kernel::proactive_companion::{
    KernelProactiveCompanion, PREFERENCES_EVENT_TYPE, PROACTIVE_EVENT_TYPE,
};
use ocp_proactive_engine::{ProactiveContext, ProactivePolicy};
use ocp_shared_types::Envelope;
use serde_json::json;

fn activity(secret: &str) -> Envelope {
    Envelope::new(
        "ocp.activity.state-changed",
        "activity-context",
        json!({
            "previousState":"Focused",
            "newState":"Meeting",
            "privateWindowTitle":secret,
            "evidence":["sensitive-source-detail"]
        }),
    )
    .unwrap()
}

#[test]
fn meeting_notes_never_triggers_for_non_meeting_state_changes() {
    let mut policy = ProactivePolicy::opt_in(["meeting-notes"]);
    policy.cooldown_ms = 0;
    let mut host = KernelProactiveCompanion::with_policy_and_default_triggers(policy).unwrap();
    for non_meeting in ["Coding", "Reading", "Away", "ListeningToMusic"] {
        let state_change = Envelope::new(
            "ocp.activity.state-changed",
            "activity-context",
            json!({
                "previousState": "Meeting",
                "newState": non_meeting,
                "evidence": ["private information must not leak"]
            }),
        )
        .unwrap();
        let result = host
            .evaluate(&state_change, ProactiveContext::available(1, 600))
            .unwrap();
        assert!(
            result.is_empty(),
            "offered Meeting Notes when state={non_meeting}"
        );
    }
    let meeting = activity("private meeting title");
    assert_eq!(
        host.evaluate(&meeting, ProactiveContext::available(2, 600))
            .unwrap()
            .len(),
        1,
        "non-meeting events must not consume the meeting cooldown"
    );
}

#[test]
fn meeting_notes_rejects_untrusted_activity_source_and_missing_state() {
    let mut policy = ProactivePolicy::opt_in(["meeting-notes"]);
    policy.cooldown_ms = 0;
    let mut host = KernelProactiveCompanion::with_policy_and_default_triggers(policy).unwrap();
    for (source, data) in [
        ("other-plugin", json!({"newState":"Meeting"})),
        ("activity-context", json!({"someOtherField":"Meeting"})),
        ("activity-context", json!({"newState":"meeting"})),
    ] {
        let state_change = Envelope::new("ocp.activity.state-changed", source, data).unwrap();
        assert!(host
            .evaluate(&state_change, ProactiveContext::available(1, 600))
            .unwrap()
            .is_empty());
    }
}

#[test]
fn compiled_feature_remains_silent_until_user_policy_opt_in() {
    let mut host = KernelProactiveCompanion::disabled_with_default_triggers().unwrap();
    let out = host
        .evaluate(
            &activity("Secret Meeting"),
            ProactiveContext::available(1_000, 600),
        )
        .unwrap();
    assert!(out.is_empty());
}

#[test]
fn opted_in_meeting_notes_emits_metadata_only_user_choice_event() {
    let mut policy = ProactivePolicy::opt_in(["meeting-notes"]);
    policy.cooldown_ms = 0;
    let mut host = KernelProactiveCompanion::with_policy_and_default_triggers(policy).unwrap();
    let source = activity("Secret Meeting");

    let out = host
        .evaluate(&source, ProactiveContext::available(2_000, 600))
        .unwrap();

    assert_eq!(out.len(), 1);
    let event = &out[0];
    assert_eq!(event.event_type, PROACTIVE_EVENT_TYPE);
    assert_eq!(event.correlation_id, Some(source.id));
    assert_eq!(event.data["skillId"], "meeting-notes");
    assert_eq!(event.data["actionId"], "prepare");
    assert_eq!(event.data["requiresUserChoice"], true);
    assert_eq!(event.data["privacyProjection"], "metadata-only");

    let serialized = serde_json::to_string(event).unwrap();
    assert!(!serialized.contains("Secret Meeting"));
    assert!(!serialized.contains("sensitive-source-detail"));
}

#[test]
fn authenticated_runtime_preferences_enable_only_consented_skill() {
    let mut host = KernelProactiveCompanion::disabled_with_default_triggers().unwrap();
    let update = Envelope::new(
        PREFERENCES_EVENT_TYPE,
        "runtime",
        json!({
            "schema":"ocp.proactive-preferences/1",
            "enabled":true,
            "allowedSkillIds":["meeting-notes"],
            "quietHoursEnabled":false,
            "quietStartMinute":1320,
            "quietEndMinute":420,
            "cooldownMinutes":30,
            "suppressWhenDoNotDisturb":true,
            "suppressWhenSessionLocked":true
        }),
    )
    .unwrap();

    host.apply_runtime_preferences(&update).unwrap();
    assert!(host.policy().enabled);
    assert!(host.policy().allowed_skill_ids.contains("meeting-notes"));
    assert_eq!(host.policy().cooldown_ms, 30 * 60 * 1000);

    let out = host
        .evaluate(&activity("private"), ProactiveContext::available(1, 600))
        .unwrap();
    assert_eq!(out.len(), 1);
}

#[test]
fn runtime_preferences_reject_foreign_source_or_unknown_fields() {
    let mut host = KernelProactiveCompanion::disabled_with_default_triggers().unwrap();
    let foreign = Envelope::new(
        PREFERENCES_EVENT_TYPE,
        "plugin.untrusted",
        json!({
            "schema":"ocp.proactive-preferences/1",
            "enabled":true,
            "allowedSkillIds":["meeting-notes"],
            "quietHoursEnabled":false,
            "quietStartMinute":1320,
            "quietEndMinute":420,
            "cooldownMinutes":30,
            "suppressWhenDoNotDisturb":true,
            "suppressWhenSessionLocked":true
        }),
    )
    .unwrap();
    assert!(host.apply_runtime_preferences(&foreign).is_err());
    assert!(!host.policy().enabled);

    let injected = Envelope::new(
        PREFERENCES_EVENT_TYPE,
        "runtime",
        json!({
            "schema":"ocp.proactive-preferences/1",
            "enabled":true,
            "allowedSkillIds":["meeting-notes"],
            "quietHoursEnabled":false,
            "quietStartMinute":1320,
            "quietEndMinute":420,
            "cooldownMinutes":30,
            "suppressWhenDoNotDisturb":true,
            "suppressWhenSessionLocked":true,
            "execute":"now"
        }),
    )
    .unwrap();
    assert!(host.apply_runtime_preferences(&injected).is_err());
    assert!(!host.policy().enabled);
}

#[test]
fn dnd_and_lock_controls_suppress_kernel_output() {
    let mut policy = ProactivePolicy::opt_in(["meeting-notes"]);
    policy.cooldown_ms = 0;

    let mut dnd =
        KernelProactiveCompanion::with_policy_and_default_triggers(policy.clone()).unwrap();
    dnd.set_do_not_disturb(true);
    assert!(dnd
        .evaluate(
            &activity("private"),
            ProactiveContext {
                now_ms: 1,
                local_minute_of_day: 600,
                do_not_disturb: true,
                session_locked: false,
            },
        )
        .unwrap()
        .is_empty());

    let mut locked = KernelProactiveCompanion::with_policy_and_default_triggers(policy).unwrap();
    locked.set_session_locked(true);
    assert!(locked
        .evaluate(
            &activity("private"),
            ProactiveContext {
                now_ms: 1,
                local_minute_of_day: 600,
                do_not_disturb: false,
                session_locked: true,
            },
        )
        .unwrap()
        .is_empty());
}
