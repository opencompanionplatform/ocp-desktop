//! Sprint 0.5F scoped *Rust in-process* performance harness.
//!
//! This is NOT the OCP Desktop E2E path or an LLM benchmark. No model is run.
//! To capture per-stage working-set, run Invoke-OcpSprint05fBenchmark.ps1.
//! The benchmark excludes desktop/Godot/IPC/rendering, so don't label its
//! timings as Character bubble-visible time.
use ocp_character_identity::{compile_identity, CharacterIdentityCache};
use ocp_character_presenter::{
    semantic_from_activity_event, CharacterPresenter, Locale, PresentationRequest, SemanticNotice,
};
use ocp_event_bus::InProcessBus;
use ocp_local_router::{FastGate, FastGateDecision};
use ocp_shared_types::Envelope;
use ocp_skill_registry::SkillRegistry;
use ocp_trigger_registry::{TriggerMode, TriggerRegistration, TriggerRegistry};
use ocp_watcher_api::{EventBusSink, WatcherEventSink};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::hint::black_box;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SAMPLES: usize = 15_000;
const WARMUP: usize = 500;
const SOUL: &str = r#"{
    "schema":"soul/1",
    "identity":{"name":"Nene","descriptions":{"th":"เพื่อนคู่ใจ","en":"Friendly companion"}},
    "traits":{"warmth":0.95,"formality":0.2}
}"#;
const EVENT_TYPE: &str = "ocp.activity.state-changed";

fn stage(name: &str, hold: Duration) {
    println!("STAGE={name}");
    std::io::stdout().flush().expect("flush stage");
    thread::sleep(hold);
}

fn percentile(sorted_ns: &[u64], quantile: f64) -> f64 {
    let index = (((sorted_ns.len() - 1) as f64) * quantile).ceil() as usize;
    sorted_ns[index] as f64 / 1_000_000.0
}

fn measure(name: &str, mut f: impl FnMut()) -> Value {
    for _ in 0..WARMUP {
        f();
    }
    let mut samples = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let start = Instant::now();
        f();
        samples.push(start.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64);
    }
    samples.sort_unstable();
    json!({
        "name": name,
        "unit": "milliseconds",
        "samples": SAMPLES,
        "p50": percentile(&samples, 0.5),
        "p95": percentile(&samples, 0.95),
        "p99": percentile(&samples, 0.99),
        "max": samples[samples.len()-1] as f64 / 1_000_000.0
    })
}

fn fixture_event() -> Envelope {
    Envelope::new(
        EVENT_TYPE,
        "sprint05f-fixture",
        json!({"from":"Idle","to":"Meeting","confidence":1.0,"evidence":["benchmark"]}),
    )
    .expect("valid registered fixture")
}

/// Scoped temp packages with no writes in OCP install/Store/profile folders.
struct TempPackages(PathBuf);
impl TempPackages {
    fn new() -> Self {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("ocp-sprint05f-{}-{timestamp}", std::process::id()));
        fs::create_dir_all(&root).expect("create fixture parent");
        Self(root)
    }
    fn root(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempPackages {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn populate_100_skills(registry: &mut SkillRegistry, root: &Path) {
    for i in 0..100 {
        let name = format!("perf-fixture-{i}");
        let directory = root.join(&name);
        fs::create_dir_all(&directory).expect("fixture package");
        fs::write(
            directory.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Fixture Skill for bounded registry measurement.\n---\n\n# {name}\nThis is inert test metadata.\n"),
        )
        .expect("fixture SKILL.md");
        fs::write(
            directory.join("ocp.skill.json"),
            format!(r#"{{"schema":"ocp.skill/1","skillId":"{name}","execution":{{"backend":"prompt-only"}}}}"#),
        )
        .expect("security fixture");
        fs::write(
            directory.join("ocp.discovery.json"),
            format!(
                r#"{{"schema":"ocp.discovery/1","skillId":"{name}","actions":[{{"name":"prepare","description":"Prepare fixture data"}}],"triggers":[{{"eventType":"ocp.activity.state-changed","action":"prepare","mode":"suggest"}}]}}"#
            ),
        )
        .expect("discovery fixture");
        registry.install(&directory).expect("valid fixture install");
        registry.set_enabled(&name, true).expect("enable metadata");
    }
    assert_eq!(registry.len(), 100);
    assert_eq!(registry.actions().len(), 100);
    assert_eq!(registry.triggers().len(), 100);
}

fn main() {
    let hold_ms: u64 = std::env::args()
        .skip_while(|arg| arg != "--hold-ms")
        .nth(1)
        .and_then(|arg| arg.parse().ok())
        .unwrap_or(3500)
        .clamp(200, 10_000);
    let hold = Duration::from_millis(hold_ms);

    // Idle process memory: all benchmark libraries linked, no Skill instances
    // or model/LLM processes resident yet.
    stage("BASELINE_READY", hold);

    let mut measurements = Vec::new();
    let mut gate = FastGate::new();
    gate.register_alias("หยุดพูด", "voice.stop", BTreeMap::new())
        .expect("register Fast Gate alias");
    measurements.push(measure("fast_gate_exact_thai", || {
        let result = gate.route(black_box("  หยุดพูด  "));
        assert!(matches!(result, FastGateDecision::Matched { .. }));
        black_box(result);
    }));
    measurements.push(measure("fast_gate_miss", || {
        black_box(gate.route(black_box("เปิดตัวช่วยจดประชุม")));
    }));

    let identity = compile_identity(Some(SOUL), None).expect("compile identity");
    let presenter = CharacterPresenter::new();
    let request = PresentationRequest {
        character_id: "nene".to_owned(),
        locale: Locale::Thai,
        notice: SemanticNotice::MeetingSoon {
            minutes: 10,
            title: Some("OCP Weekly".to_owned()),
        },
    };
    measurements.push(measure("presenter_thai_bubble", || {
        black_box(
            presenter
                .render("nene", &identity, &request)
                .expect("presentation"),
        );
    }));
    measurements.push(measure("identity_json_compile_cold_no_io", || {
        black_box(compile_identity(Some(SOUL), None).expect("identity"));
    }));
    let mut cache = CharacterIdentityCache::new();
    cache
        .update("nene", Some(SOUL), None)
        .expect("warm identity");
    measurements.push(measure("identity_cache_hit", || {
        black_box(cache.update("nene", Some(SOUL), None).expect("cache hit"));
    }));

    let mut triggers = TriggerRegistry::new();
    triggers
        .register(TriggerRegistration {
            skill_id: "meeting-notes".to_owned(),
            action_id: "prepare".to_owned(),
            event_type: EVENT_TYPE.to_owned(),
            mode: TriggerMode::Suggest,
        })
        .expect("valid trigger");

    let bus = InProcessBus::new();
    let receiver = bus.subscribe(EVENT_TYPE);
    let sink = EventBusSink::new(bus);
    measurements.push(measure("watcher_bus_trigger_presenter_sync", || {
        // Measures only producer -> existing in-process event bus -> receive ->
        // trigger index -> semantic mapping -> Rust presenter. No OS watcher,
        // frontend IPC, bubble drawing or native UI included.
        assert_eq!(sink.emit(fixture_event()).expect("emit"), 1);
        let event = receiver.try_recv().expect("subscribe");
        assert_eq!(triggers.resolve(&event.event_type).len(), 1);
        let notice = semantic_from_activity_event(&event).expect("known activity");
        let request = PresentationRequest {
            character_id: "nene".to_owned(),
            locale: Locale::Thai,
            notice,
        };
        black_box(
            presenter
                .render("nene", &identity, &request)
                .expect("bubble data"),
        );
    }));

    let fixtures = TempPackages::new();
    let mut registry = SkillRegistry::new();
    populate_100_skills(&mut registry, fixtures.root());
    stage("SKILLS100_READY", hold);

    measurements.push(measure("registry_action_lookup_100", || {
        black_box(registry.actions().contains("perf-fixture-75.prepare"));
    }));
    measurements.push(measure("registry_trigger_lookup_100", || {
        black_box(registry.triggers().resolve(EVENT_TYPE));
    }));

    println!(
        "RESULT_JSON={}",
        json!({
            "schema": "ocp.sprint05f.benchmark/1",
            "host_arch": std::env::consts::ARCH,
            "mode": "rust-in-process-release",
            "samples_per_operation": SAMPLES,
            "warmup_per_operation": WARMUP,
            "linked_library_baseline_is_not_full_ocp": true,
            "skill_packages": 100,
            "identity_cache_capacity": 32,
            "measurements": measurements
        })
    );
    std::io::stdout().flush().expect("result flush");
    drop(registry);
    stage("SKILLS_DROPPED", hold);
}
