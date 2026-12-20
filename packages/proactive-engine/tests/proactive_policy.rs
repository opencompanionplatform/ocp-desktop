use ocp_proactive_engine::{
    PrivacyProjection, ProactiveContext, ProactiveEngine, ProactivePolicy, ProactivePreferences,
    QuietHours, SuppressionReason, PREFERENCES_SCHEMA,
};
use ocp_shared_types::Envelope;
use ocp_trigger_registry::{TriggerMode, TriggerRegistration, TriggerRegistry};
use serde_json::{json, to_value};

fn registry(mode: TriggerMode) -> TriggerRegistry {
    let mut registry = TriggerRegistry::new();
    registry
        .register(TriggerRegistration {
            skill_id: "meeting-notes".into(),
            action_id: "prepare".into(),
            event_type: "ocp.activity.state-changed".into(),
            mode,
        })
        .unwrap();
    registry
}

fn event() -> Envelope {
    Envelope::new(
        "ocp.activity.state-changed",
        "activity-watcher",
        json!({
            "meetingTitle": "Secret project",
            "participants": ["alice@example.invalid"],
            "rawTranscript": "must never enter suggestion"
        }),
    )
    .unwrap()
}

#[test]
fn default_policy_is_fail_closed() {
    let mut engine = ProactiveEngine::new(ProactivePolicy::default()).unwrap();
    let result = engine
        .evaluate(
            &event(),
            &registry(TriggerMode::Suggest),
            ProactiveContext::available(1_000, 600),
        )
        .unwrap();

    assert!(result.suggestions.is_empty());
    assert_eq!(result.suppressed.len(), 1);
    assert_eq!(
        result.suppressed[0].reason,
        SuppressionReason::ProactiveDisabled
    );
}

#[test]
fn opt_in_emits_metadata_only_suggestion_without_watcher_payload() {
    let mut policy = ProactivePolicy::opt_in(["meeting-notes"]);
    policy.cooldown_ms = 0;
    let mut engine = ProactiveEngine::new(policy).unwrap();
    let source = event();

    let result = engine
        .evaluate(
            &source,
            &registry(TriggerMode::Suggest),
            ProactiveContext::available(2_000, 600),
        )
        .unwrap();

    assert_eq!(result.suggestions.len(), 1);
    let suggestion = &result.suggestions[0];
    assert_eq!(suggestion.observed_event_id, source.id);
    assert_eq!(suggestion.skill_id, "meeting-notes");
    assert_eq!(suggestion.action_id, "prepare");
    assert_eq!(
        suggestion.privacy_projection,
        PrivacyProjection::MetadataOnly
    );

    let serialized = to_value(suggestion).unwrap().to_string();
    assert!(!serialized.contains("Secret project"));
    assert!(!serialized.contains("alice@example.invalid"));
    assert!(!serialized.contains("rawTranscript"));
}

#[test]
fn skill_requires_explicit_consent_even_when_global_proactive_is_enabled() {
    let mut policy = ProactivePolicy::opt_in(["another-skill"]);
    policy.cooldown_ms = 0;
    let mut engine = ProactiveEngine::new(policy).unwrap();

    let result = engine
        .evaluate(
            &event(),
            &registry(TriggerMode::Suggest),
            ProactiveContext::available(3_000, 600),
        )
        .unwrap();

    assert!(result.suggestions.is_empty());
    assert_eq!(
        result.suppressed[0].reason,
        SuppressionReason::SkillNotConsented
    );
}

#[test]
fn quiet_hours_support_cross_midnight_window() {
    let mut policy = ProactivePolicy::opt_in(["meeting-notes"]);
    policy.quiet_hours = Some(QuietHours::new(22 * 60, 7 * 60).unwrap());
    policy.cooldown_ms = 0;

    for minute in [23 * 60, 6 * 60] {
        let mut engine = ProactiveEngine::new(policy.clone()).unwrap();
        let result = engine
            .evaluate(
                &event(),
                &registry(TriggerMode::Suggest),
                ProactiveContext::available(4_000, minute),
            )
            .unwrap();
        assert_eq!(result.suppressed[0].reason, SuppressionReason::QuietHours);
    }

    let mut engine = ProactiveEngine::new(policy).unwrap();
    let result = engine
        .evaluate(
            &event(),
            &registry(TriggerMode::Suggest),
            ProactiveContext::available(4_000, 12 * 60),
        )
        .unwrap();
    assert_eq!(result.suggestions.len(), 1);
}

#[test]
fn dnd_and_locked_session_suppress_before_presentation() {
    let mut policy = ProactivePolicy::opt_in(["meeting-notes"]);
    policy.cooldown_ms = 0;

    let mut dnd = ProactiveEngine::new(policy.clone()).unwrap();
    let dnd_result = dnd
        .evaluate(
            &event(),
            &registry(TriggerMode::Suggest),
            ProactiveContext {
                now_ms: 5_000,
                local_minute_of_day: 600,
                do_not_disturb: true,
                session_locked: false,
            },
        )
        .unwrap();
    assert_eq!(
        dnd_result.suppressed[0].reason,
        SuppressionReason::DoNotDisturb
    );

    let mut locked = ProactiveEngine::new(policy).unwrap();
    let locked_result = locked
        .evaluate(
            &event(),
            &registry(TriggerMode::Suggest),
            ProactiveContext {
                now_ms: 5_000,
                local_minute_of_day: 600,
                do_not_disturb: false,
                session_locked: true,
            },
        )
        .unwrap();
    assert_eq!(
        locked_result.suppressed[0].reason,
        SuppressionReason::SessionLocked
    );
}

#[test]
fn duplicate_event_id_is_deduped_before_any_second_offer() {
    let mut policy = ProactivePolicy::opt_in(["meeting-notes"]);
    policy.cooldown_ms = 0;
    let mut engine = ProactiveEngine::new(policy).unwrap();
    let event = event();
    let registry = registry(TriggerMode::Suggest);
    let context = ProactiveContext::available(6_000, 600);

    assert_eq!(
        engine
            .evaluate(&event, &registry, context)
            .unwrap()
            .suggestions
            .len(),
        1
    );
    let duplicate = engine.evaluate(&event, &registry, context).unwrap();
    assert!(duplicate.duplicate_event);
    assert!(duplicate.suggestions.is_empty());
}

#[test]
fn cooldown_applies_across_distinct_event_ids_for_same_skill_action() {
    let mut policy = ProactivePolicy::opt_in(["meeting-notes"]);
    policy.cooldown_ms = 60_000;
    let mut engine = ProactiveEngine::new(policy).unwrap();
    let registry = registry(TriggerMode::Suggest);

    assert_eq!(
        engine
            .evaluate(
                &event(),
                &registry,
                ProactiveContext::available(10_000, 600)
            )
            .unwrap()
            .suggestions
            .len(),
        1
    );
    let cooled = engine
        .evaluate(
            &event(),
            &registry,
            ProactiveContext::available(20_000, 600),
        )
        .unwrap();
    assert_eq!(cooled.suppressed[0].reason, SuppressionReason::Cooldown);

    let ready = engine
        .evaluate(
            &event(),
            &registry,
            ProactiveContext::available(70_000, 600),
        )
        .unwrap();
    assert_eq!(ready.suggestions.len(), 1);
}

#[test]
fn automatic_safe_metadata_is_never_automatic_in_sprint3_v1() {
    let mut policy = ProactivePolicy::opt_in(["meeting-notes"]);
    policy.cooldown_ms = 0;
    let mut engine = ProactiveEngine::new(policy).unwrap();

    let result = engine
        .evaluate(
            &event(),
            &registry(TriggerMode::AutomaticSafe),
            ProactiveContext::available(8_000, 600),
        )
        .unwrap();

    assert!(result.suggestions.is_empty());
    assert_eq!(
        result.suppressed[0].reason,
        SuppressionReason::AutomaticExecutionBlocked
    );
}

#[test]
fn preferences_round_trip_preserves_consent_and_quiet_controls() {
    let mut policy = ProactivePolicy::opt_in(["meeting-notes", "weekly-report"]);
    policy.quiet_hours = Some(QuietHours::new(22 * 60, 7 * 60).unwrap());
    policy.cooldown_ms = 90_000;
    policy.max_seen_events = 128;

    let preferences = ProactivePreferences::from_policy(&policy);
    assert_eq!(preferences.schema, PREFERENCES_SCHEMA);
    let json = serde_json::to_string(&preferences).unwrap();
    let decoded: ProactivePreferences = serde_json::from_str(&json).unwrap();
    let restored = decoded.into_policy().unwrap();

    assert_eq!(restored, policy);
}

#[test]
fn preferences_fail_closed_on_unknown_schema_or_invalid_quiet_hours() {
    let mut preferences = ProactivePreferences::from_policy(&ProactivePolicy::default());
    preferences.schema = "ocp.proactive-preferences/999".into();
    assert!(preferences.into_policy().is_err());

    let malformed = r#"{
      "schema":"ocp.proactive-preferences/1",
      "enabled":true,
      "allowedSkillIds":["meeting-notes"],
      "quietHours":{"startMinute":1440,"endMinute":60},
      "cooldownMs":1000,
      "suppressWhenDoNotDisturb":true,
      "suppressWhenSessionLocked":true,
      "maxSeenEvents":32
    }"#;
    let decoded: ProactivePreferences = serde_json::from_str(malformed).unwrap();
    assert!(decoded.into_policy().is_err());
}

#[test]
fn dedupe_memory_is_bounded() {
    let mut policy = ProactivePolicy::opt_in(["meeting-notes"]);
    policy.cooldown_ms = 0;
    policy.max_seen_events = 2;
    let mut engine = ProactiveEngine::new(policy).unwrap();
    let registry = registry(TriggerMode::Suggest);

    let first = event();
    engine
        .evaluate(&first, &registry, ProactiveContext::available(1, 600))
        .unwrap();
    engine
        .evaluate(&event(), &registry, ProactiveContext::available(2, 600))
        .unwrap();
    engine
        .evaluate(&event(), &registry, ProactiveContext::available(3, 600))
        .unwrap();

    let replay_after_eviction = engine
        .evaluate(&first, &registry, ProactiveContext::available(4, 600))
        .unwrap();
    assert!(!replay_after_eviction.duplicate_event);
    assert_eq!(replay_after_eviction.suggestions.len(), 1);
}
