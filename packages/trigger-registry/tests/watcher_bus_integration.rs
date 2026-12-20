//! Sprint 0.5B integration: Watcher sink -> existing Event Bus -> Trigger Registry.

use ocp_event_bus::InProcessBus;
use ocp_shared_types::Envelope;
use ocp_trigger_registry::{TriggerMode, TriggerRegistration, TriggerRegistry};
use ocp_watcher_api::{EventBusSink, WatcherEventSink};
use serde_json::json;

#[test]
fn watcher_event_reaches_bus_then_resolves_registered_skill_trigger() {
    let bus = InProcessBus::new();
    let rx = bus.subscribe("ocp.activity.state-changed");
    let sink = EventBusSink::new(bus);

    let mut registry = TriggerRegistry::new();
    registry
        .register(TriggerRegistration {
            skill_id: "meeting-notes".to_owned(),
            action_id: "prepare".to_owned(),
            event_type: "ocp.activity.state-changed".to_owned(),
            mode: TriggerMode::Suggest,
        })
        .expect("valid trigger registration");

    let event = Envelope::new(
        "ocp.activity.state-changed",
        "fixture-activity-watcher",
        json!({
            "from": "Idle",
            "to": "Meeting",
            "confidence": 1.0,
            "evidence": ["fixture"]
        }),
    )
    .expect("valid event");

    assert_eq!(sink.emit(event).expect("watcher publish"), 1);

    let received = rx
        .try_recv()
        .expect("bus subscriber receives watcher event");
    let matches = registry.resolve(&received.event_type);

    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].skill_id, "meeting-notes");
    assert_eq!(matches[0].action_id, "prepare");
    assert_eq!(matches[0].mode, TriggerMode::Suggest);
}
