//! CS-WATCH — WATCHER_API conformance for Sprint 0.5B.

use ocp_event_bus::InProcessBus;
use ocp_shared_types::Envelope;
use ocp_watcher_api::{EventBusSink, Watcher, WatcherError, WatcherEventSink, WatcherState};
use serde_json::json;

struct FixtureWatcher {
    state: WatcherState,
    sink: EventBusSink,
}

impl FixtureWatcher {
    fn new(sink: EventBusSink) -> Self {
        Self {
            state: WatcherState::Stopped,
            sink,
        }
    }
}

impl Watcher for FixtureWatcher {
    fn id(&self) -> &str {
        "fixture-activity-watcher"
    }

    fn state(&self) -> WatcherState {
        self.state
    }

    fn start(&mut self) -> Result<(), WatcherError> {
        self.state = WatcherState::Running;
        let event = Envelope::new(
            "ocp.activity.state-changed",
            self.id(),
            json!({
                "from": "Idle",
                "to": "Meeting",
                "confidence": 1.0,
                "evidence": ["fixture"]
            }),
        )
        .expect("valid fixture envelope");
        self.sink.emit(event)?;
        Ok(())
    }

    fn stop(&mut self) -> Result<(), WatcherError> {
        self.state = WatcherState::Stopped;
        Ok(())
    }
}

#[test]
fn fixture_watcher_emits_through_existing_event_bus() {
    let bus = InProcessBus::new();
    let rx = bus.subscribe("ocp.activity.state-changed");
    let sink = EventBusSink::new(bus);
    let mut watcher = FixtureWatcher::new(sink);

    assert_eq!(watcher.state(), WatcherState::Stopped);
    watcher.start().expect("watcher start");
    assert_eq!(watcher.state(), WatcherState::Running);

    let event = rx.try_recv().expect("event delivered through existing bus");
    assert_eq!(event.event_type, "ocp.activity.state-changed");
    assert_eq!(event.source, "fixture-activity-watcher");
    assert_eq!(event.data["to"], "Meeting");

    watcher.stop().expect("watcher stop");
    assert_eq!(watcher.state(), WatcherState::Stopped);
}

#[test]
fn invalid_watcher_envelope_is_rejected_before_delivery() {
    let bus = InProcessBus::new();
    let rx = bus.subscribe("ocp.activity.state-changed");
    let sink = EventBusSink::new(bus);

    let mut event = Envelope::new(
        "ocp.activity.state-changed",
        "fixture-activity-watcher",
        json!({
            "from": "Idle",
            "to": "Meeting",
            "confidence": 1.0,
            "evidence": ["fixture"]
        }),
    )
    .expect("valid fixture envelope");
    event.version = "broken".to_owned();

    let error = sink.emit(event).expect_err("invalid envelope must fail");
    assert!(matches!(error, WatcherError::EventRejected(_)));
    assert!(
        rx.try_recv().is_err(),
        "invalid event must not be delivered"
    );
}

#[test]
fn event_bus_sink_reports_delivery_count_without_executing_consumers_itself() {
    let bus = InProcessBus::new();
    let _one = bus.subscribe("ocp.activity.state-changed");
    let _two = bus.subscribe("ocp.activity.");
    let sink = EventBusSink::new(bus);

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
    .expect("valid fixture envelope");

    assert_eq!(sink.emit(event).expect("publish"), 2);
}

#[test]
fn degraded_is_explicit_watcher_state() {
    assert_ne!(WatcherState::Degraded, WatcherState::Running);
    assert_ne!(WatcherState::Degraded, WatcherState::Stopped);
}
