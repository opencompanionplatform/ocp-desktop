use ocp_calculator_skill_demo::{demo_skill_root, CalculatorOp, CalculatorRuntime};
use ocp_skill_broker::{BrokerDecision, CapabilityBroker};
use ocp_skill_capability::{CapabilityManifest, CapabilityRequest, NetworkProtocol};
use ocp_skill_loader::SkillCatalog;
use std::fs;

fn load_manifest() -> CapabilityManifest {
    let root = demo_skill_root();
    let json = fs::read_to_string(root.join("ocp.skill.json")).expect("read capability manifest");
    CapabilityManifest::parse(&json, "calculator").expect("valid calculator capability manifest")
}

#[test]
fn calculator_agent_skill_discovers_and_activates_progressively() {
    let root = demo_skill_root();
    let report = SkillCatalog::discover([&root]);
    assert!(
        report.rejected.is_empty(),
        "unexpected rejections: {:?}",
        report.rejected
    );
    assert_eq!(report.skills.len(), 1);
    assert_eq!(report.skills[0].name, "calculator");
    assert!(report.skills[0].description.contains("integer arithmetic"));

    let catalog = SkillCatalog::from_report(&report).expect("catalog");
    let activated = catalog.activate("calculator").expect("activate calculator");
    assert!(activated
        .instructions
        .contains("deterministic integer arithmetic"));
    assert!(activated.instructions.contains("Do not request network"));
}

#[test]
fn calculator_manifest_has_zero_external_capabilities_and_broker_denies_network() {
    let manifest = load_manifest();
    assert!(manifest.capabilities.network.is_empty());
    assert!(manifest.capabilities.filesystem.is_empty());
    assert!(manifest.capabilities.mcp.is_empty());
    assert!(manifest.capabilities.credentials.is_empty());
    assert!(!manifest.capabilities.clipboard.read);
    assert!(!manifest.capabilities.clipboard.write);
    assert!(!manifest.capabilities.computer.observe_screen);
    assert!(!manifest.capabilities.computer.control_input);

    let mut broker = CapabilityBroker::new();
    broker
        .register_manifest(manifest)
        .expect("register calculator policy");
    let decision = broker.authorize(
        "calculator",
        CapabilityRequest::Network {
            host: "example.com".into(),
            port: 443,
            protocol: NetworkProtocol::Https,
        },
    );
    assert!(matches!(decision, BrokerDecision::Denied(_)));
}

#[test]
fn calculator_runs_in_direct_wasmtime_with_no_host_imports() {
    let manifest = load_manifest();
    let runtime =
        CalculatorRuntime::prepare(&demo_skill_root(), &manifest).expect("prepare runtime");

    assert_eq!(runtime.calculate(CalculatorOp::Add, 20, 22).unwrap(), 42);
    assert_eq!(
        runtime.calculate(CalculatorOp::Subtract, 50, 8).unwrap(),
        42
    );
    assert_eq!(runtime.calculate(CalculatorOp::Multiply, 6, 7).unwrap(), 42);
    assert_eq!(runtime.calculate(CalculatorOp::Divide, 84, 2).unwrap(), 42);
}

#[test]
fn calculator_division_by_zero_is_an_execution_error_not_a_guess() {
    let manifest = load_manifest();
    let runtime =
        CalculatorRuntime::prepare(&demo_skill_root(), &manifest).expect("prepare runtime");
    let error = runtime
        .calculate(CalculatorOp::Divide, 1, 0)
        .expect_err("division by zero must trap");
    assert!(error.to_string().contains("trapped"));
}

#[test]
fn calculator_module_is_reusable_across_many_isolated_calls() {
    let manifest = load_manifest();
    let runtime =
        CalculatorRuntime::prepare(&demo_skill_root(), &manifest).expect("prepare runtime");

    for value in 0..1_000_i64 {
        assert_eq!(
            runtime.calculate(CalculatorOp::Add, value, 1).unwrap(),
            value + 1
        );
    }
}
