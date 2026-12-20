//! S1.1M disposable private-pipe bootstrap tests. Synthetic secrets only.
#![cfg(all(windows, feature = "agent-peer-async"))]

use ocp_ipc::host_bootstrap::{
    receive_once, BootstrapAudience, HostBootstrapPayload, HostBootstrapPublisher,
    TrustedBootstrapProcess,
};
use std::time::Duration;
use uuid::Uuid;

const TEST_SECRET: &str = "S11M_234567890abcdefghijkABCDEFGHIJK987654321";
const DEADLINE: Duration = Duration::from_secs(2);

#[tokio::test(flavor = "current_thread")]
async fn kernel_bootstrap_single_use_with_real_windows_process_checks() {
    let host = TrustedBootstrapProcess::from_os_process(std::process::id()).unwrap();
    let child = TrustedBootstrapProcess::from_os_process(std::process::id()).unwrap();
    let name = format!("ocp-s11m-bootstrap-{}", Uuid::new_v4());
    let publisher = HostBootstrapPublisher::bind(&name).unwrap();
    let payload = HostBootstrapPayload::new(
        BootstrapAudience::Kernel,
        "ocp-agent-dedicated-1234",
        TEST_SECRET,
    )
    .unwrap();
    let (sent, received) = tokio::join!(
        publisher.publish_once(&child, &payload, DEADLINE),
        receive_once(&name, &host, BootstrapAudience::Kernel, DEADLINE),
    );
    sent.unwrap();
    let accepted = received.unwrap();
    assert_eq!(accepted.audience(), BootstrapAudience::Kernel);
    assert_eq!(accepted.agent_pipe(), "ocp-agent-dedicated-1234");
    assert_eq!(accepted.sec040(), TEST_SECRET);
    // The publisher was consumed by publish_once: no path for a second publish.
    assert!(receive_once(
        &name,
        &host,
        BootstrapAudience::Kernel,
        Duration::from_millis(300)
    )
    .await
    .is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn wrong_audience_is_denied_without_returning_secret() {
    let host = TrustedBootstrapProcess::from_os_process(std::process::id()).unwrap();
    let child = TrustedBootstrapProcess::from_os_process(std::process::id()).unwrap();
    let name = format!("ocp-s11m-audience-{}", Uuid::new_v4());
    let publisher = HostBootstrapPublisher::bind(&name).unwrap();
    let payload = HostBootstrapPayload::new(
        BootstrapAudience::Kernel,
        "ocp-agent-dedicated-5678",
        TEST_SECRET,
    )
    .unwrap();
    let (sent, received) = tokio::join!(
        publisher.publish_once(&child, &payload, DEADLINE),
        receive_once(
            &name,
            &host,
            BootstrapAudience::RuntimeNativeExtension,
            DEADLINE
        ),
    );
    sent.unwrap();
    assert!(received.is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn peer_pid_mismatch_rejects_before_secret_is_sent() {
    let host = TrustedBootstrapProcess::from_os_process(std::process::id()).unwrap();
    let wrong_child = TrustedBootstrapProcess::from_evidence(
        std::process::id().saturating_add(7),
        123,
        "S-1-5-21-1000",
    )
    .unwrap();
    let name = format!("ocp-s11m-peer-{}", Uuid::new_v4());
    let publisher = HostBootstrapPublisher::bind(&name).unwrap();
    let payload = HostBootstrapPayload::new(
        BootstrapAudience::Kernel,
        "ocp-agent-dedicated-9012",
        TEST_SECRET,
    )
    .unwrap();
    let (sent, received) = tokio::join!(
        publisher.publish_once(&wrong_child, &payload, DEADLINE),
        receive_once(&name, &host, BootstrapAudience::Kernel, DEADLINE),
    );
    assert!(sent.is_err());
    assert!(received.is_err());
}

#[test]
fn reject_weak_bootstrap_payloads() {
    assert!(HostBootstrapPayload::new(BootstrapAudience::Kernel, "pipe", "weak").is_err());
    assert!(
        HostBootstrapPayload::new(BootstrapAudience::Kernel, "pipe\nspoof", TEST_SECRET).is_err()
    );
    assert!(TrustedBootstrapProcess::from_evidence(0, 42, "S-1-5-21-1000").is_err());
    assert!(TrustedBootstrapProcess::from_evidence(42, 0, "S-1-5-21-1000").is_err());
}
