use ocp_event_bus::InProcessBus;
use ocp_proactive_engine::{ProactiveContext, ProactiveEngine, ProactivePolicy};
use ocp_shared_types::Envelope;
use ocp_trigger_registry::{TriggerMode, TriggerRegistration, TriggerRegistry};
use ocp_watcher_api::{EventBusSink, WatcherEventSink};
use serde_json::json;

#[test]
fn watcher_bus_trigger_fast_gate_produces_consent_bound_suggestion_only() {
    let bus = InProcessBus::new();
    let rx = bus.subscribe("ocp.activity.state-changed");
    let sink = EventBusSink::new(bus);

    let mut registry = TriggerRegistry::new();
    registry
        .register(TriggerRegistration {
            skill_id: "meeting-notes".into(),
            action_id: "prepare".into(),
            event_type: "ocp.activity.state-changed".into(),
            mode: TriggerMode::Suggest,
        })
        .unwrap();

    let mut policy = ProactivePolicy::opt_in(["meeting-notes"]);
    policy.cooldown_ms = 0;
    let mut engine = ProactiveEngine::new(policy).unwrap();

    let event = Envelope::new(
        "ocp.activity.state-changed",
        "fixture-activity-watcher",
        json!({
            "from": "Idle",
            "to": "Meeting",
            "privateWindowTitle": "Never project this"
        }),
    )
    .unwrap();
    sink.emit(event).unwrap();

    let received = rx.try_recv().unwrap();
    let result = engine
        .evaluate(
            &received,
            &registry,
            ProactiveContext::available(1_000, 9 * 60),
        )
        .unwrap();

    assert_eq!(result.trigger_count, 1);
    assert_eq!(result.suggestions.len(), 1);
    assert_eq!(result.suggestions[0].skill_id, "meeting-notes");
    assert_eq!(result.suggestions[0].action_id, "prepare");
}
