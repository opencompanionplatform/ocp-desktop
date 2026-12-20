#![cfg(all(windows, feature = "agent-native-approval"))]
use ocp_ipc::{
    desktop_pin::{receive_once, HostDesktopPinPublisher},
    host_bootstrap::TrustedBootstrapProcess,
};
use std::{process::Command, time::Duration};

#[tokio::test]
async fn launcher_os_child_pin_round_trip_and_crash_revocation() {
    // Separate OS child process, no simulated PID, and NO mail actions.
    let mut child = Command::new("node")
        .args(["-e", "setTimeout(()=>{},4500)"])
        .spawn()
        .unwrap();
    let runtime = TrustedBootstrapProcess::from_os_process(std::process::id()).unwrap();
    let kernel = runtime.clone();
    let launcher = runtime.clone();
    let desktop = TrustedBootstrapProcess::from_os_process(child.id()).unwrap();
    let label = format!("ocp-agent-desktop-pin-{}", uuid::Uuid::new_v4().simple());
    let review_pipe = format!("ocp-native-review-{}", uuid::Uuid::new_v4().simple());
    let publisher = HostDesktopPinPublisher::bind(&label).unwrap();
    let send = publisher.publish_once(
        &kernel,
        &runtime,
        &desktop,
        &review_pipe,
        Duration::from_secs(4),
    );
    let receive = receive_once(&label, &launcher, &runtime, Duration::from_secs(4));
    let (sent, received) = tokio::join!(send, receive);
    sent.unwrap();
    let pinned = received.unwrap();
    assert_eq!(pinned.process().process_id(), child.id());
    assert_eq!(pinned.approval_pipe(), review_pipe);
    assert!(pinned.still_verified_child_of(&runtime));
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(!pinned.still_verified_child_of(&runtime));
}

#[tokio::test]
async fn launcher_refuses_unrelated_parent_pid_even_when_sid_matches() {
    let mut child = Command::new("node")
        .args(["-e", "setTimeout(()=>{},4500)"])
        .spawn()
        .unwrap();
    let self_proof = TrustedBootstrapProcess::from_os_process(std::process::id()).unwrap();
    let wrong_runtime = TrustedBootstrapProcess::from_evidence(
        std::process::id().saturating_add(88),
        self_proof.process_start_time(),
        self_proof.owner_sid(),
    )
    .unwrap();
    let desktop = TrustedBootstrapProcess::from_os_process(child.id()).unwrap();
    let label = format!("ocp-agent-desktop-pin-{}", uuid::Uuid::new_v4().simple());
    let pubr = HostDesktopPinPublisher::bind(&label).unwrap();
    assert!(pubr
        .publish_once(
            &self_proof,
            &wrong_runtime,
            &desktop,
            &format!("ocp-native-review-{}", uuid::Uuid::new_v4().simple()),
            Duration::from_secs(2)
        )
        .await
        .is_err());
    child.kill().unwrap();
    child.wait().unwrap();
}

#[tokio::test]
async fn launcher_ack_requires_successful_kernel_registry_acceptance() {
    use ocp_ipc::desktop_pin::receive_once_with_accept;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    let mut child = Command::new("node")
        .args(["-e", "setTimeout(()=>{},4500)"])
        .spawn()
        .unwrap();
    let runtime = TrustedBootstrapProcess::from_os_process(std::process::id()).unwrap();
    let desktop = TrustedBootstrapProcess::from_os_process(child.id()).unwrap();
    let label = format!("ocp-agent-desktop-pin-{}", uuid::Uuid::new_v4().simple());
    let review_pipe = format!("ocp-native-review-{}", uuid::Uuid::new_v4().simple());
    let accepted = Arc::new(AtomicBool::new(false));
    let accepted_copy = Arc::clone(&accepted);
    let publisher = HostDesktopPinPublisher::bind(&label).unwrap();
    let send = publisher.publish_once(
        &runtime,
        &runtime,
        &desktop,
        &review_pipe,
        Duration::from_secs(4),
    );
    let receive = receive_once_with_accept(
        &label,
        &runtime,
        &runtime,
        Duration::from_secs(4),
        |proof| {
            assert!(proof.still_verified_child_of(&runtime));
            accepted_copy.store(true, Ordering::SeqCst);
            Ok(())
        },
    );
    let (sent, received) = tokio::join!(send, receive);
    sent.expect("Launcher must receive ACK following store");
    received.expect("Kernel proof must be accepted");
    assert!(
        accepted.load(Ordering::SeqCst),
        "ACK cannot precede the store callback"
    );
    child.kill().unwrap();
    child.wait().unwrap();
}

#[tokio::test]
async fn launcher_denied_when_kernel_refuses_registry_acceptance() {
    use ocp_ipc::desktop_pin::receive_once_with_accept;
    let mut child = Command::new("node")
        .args(["-e", "setTimeout(()=>{},4500)"])
        .spawn()
        .unwrap();
    let runtime = TrustedBootstrapProcess::from_os_process(std::process::id()).unwrap();
    let desktop = TrustedBootstrapProcess::from_os_process(child.id()).unwrap();
    let label = format!("ocp-agent-desktop-pin-{}", uuid::Uuid::new_v4().simple());
    let review_pipe = format!("ocp-native-review-{}", uuid::Uuid::new_v4().simple());
    let publisher = HostDesktopPinPublisher::bind(&label).unwrap();
    let send = publisher.publish_once(
        &runtime,
        &runtime,
        &desktop,
        &review_pipe,
        Duration::from_secs(4),
    );
    let receive =
        receive_once_with_accept(&label, &runtime, &runtime, Duration::from_secs(4), |_| {
            Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
        });
    let (sent, received) = tokio::join!(send, receive);
    assert!(
        received.is_err(),
        "Kernel must refuse unsuccessful registry commit"
    );
    assert!(
        sent.is_err(),
        "Launcher must reject a missing post-storage ACK"
    );
    child.kill().unwrap();
    child.wait().unwrap();
}
