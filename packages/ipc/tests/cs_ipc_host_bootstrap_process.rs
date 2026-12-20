//! Windows cross-process Host bootstrap physical regression. No live Cloud credential.
#![cfg(all(windows, feature = "agent-peer-async"))]

use ocp_ipc::host_bootstrap::{
    receive_once, BootstrapAudience, HostBootstrapPayload, HostBootstrapPublisher,
    TrustedBootstrapProcess,
};
use std::{
    process::{Command, Stdio},
    time::Duration,
};
use uuid::Uuid;

const SYNTHETIC: &str = "disposable_0123456789abcdef0123456789abcdef1234567890";

#[test]
fn bootstrap_child_helper() {
    let Ok(pipe) = std::env::var("OCP_S11M_TEST_BOOT_PIPE") else {
        return;
    };
    let host = TrustedBootstrapProcess::parent_of_current().expect("real OS parent");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let result = runtime
        .block_on(receive_once(
            &pipe,
            &host,
            BootstrapAudience::RuntimeNativeExtension,
            Duration::from_secs(5),
        ))
        .expect("child must receive one valid bootstrap");
    assert_eq!(result.sec040(), SYNTHETIC);
    assert_eq!(result.agent_pipe(), "s11m-private-cross-process");
    let identity = result.agent_server().expect("pinned Kernel identity");
    assert_eq!(identity.process_id(), std::process::id());
}

#[test]
fn physical_host_to_real_child_private_pipe_no_stdin() {
    let name = format!("ocp-s11m-xprocess-{}", Uuid::new_v4());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let publisher = {
        let _entered = runtime.enter();
        HostBootstrapPublisher::bind(&name).unwrap()
    };
    let mut child = Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("bootstrap_child_helper")
        .arg("--nocapture")
        .env("OCP_S11M_TEST_BOOT_PIPE", &name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let process = TrustedBootstrapProcess::from_os_process(child.id()).unwrap();
    let packet = HostBootstrapPayload::new(
        BootstrapAudience::RuntimeNativeExtension,
        "s11m-private-cross-process",
        SYNTHETIC,
    )
    .unwrap()
    .with_agent_server(&process);
    let outcome =
        runtime.block_on(publisher.publish_once(&process, &packet, Duration::from_secs(6)));
    if outcome.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().unwrap();
    assert!(
        outcome.is_ok(),
        "authenticated parent-to-child bootstrap must succeed"
    );
    assert!(
        status.success(),
        "real child must verify and consume the packet"
    );
}

#[test]
fn physical_host_denies_wrong_child_start_before_any_secret_frame() {
    let name = format!("ocp-s11m-xprocess-denied-{}", Uuid::new_v4());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let publisher = {
        let _entered = runtime.enter();
        HostBootstrapPublisher::bind(&name).unwrap()
    };
    let mut child = Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("bootstrap_child_helper")
        .arg("--nocapture")
        .env("OCP_S11M_TEST_BOOT_PIPE", &name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let real_child = TrustedBootstrapProcess::from_os_process(child.id()).unwrap();
    let wrong = TrustedBootstrapProcess::from_evidence(
        real_child.process_id(),
        real_child.process_start_time().saturating_add(1),
        real_child.owner_sid(),
    )
    .unwrap();
    let packet = HostBootstrapPayload::new(
        BootstrapAudience::RuntimeNativeExtension,
        "s11m-private-cross-process",
        SYNTHETIC,
    )
    .unwrap()
    .with_agent_server(&real_child);
    let sent = runtime.block_on(publisher.publish_once(&wrong, &packet, Duration::from_secs(5)));
    assert!(
        sent.is_err(),
        "process start mismatch must deny before token write"
    );
    let status = child.wait().unwrap();
    assert!(
        !status.success(),
        "wrong child pin must never receive Host bootstrap"
    );
}

#[test]
fn physical_host_denies_wrong_child_sid_before_any_secret_frame() {
    let name = format!("ocp-s11m-xprocess-sid-denied-{}", Uuid::new_v4());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let publisher = {
        let _entered = runtime.enter();
        HostBootstrapPublisher::bind(&name).unwrap()
    };
    let mut child = Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("bootstrap_child_helper")
        .arg("--nocapture")
        .env("OCP_S11M_TEST_BOOT_PIPE", &name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let actual = TrustedBootstrapProcess::from_os_process(child.id()).unwrap();
    let forged = TrustedBootstrapProcess::from_evidence(
        actual.process_id(),
        actual.process_start_time(),
        "S-1-5-21-11111-22222-33333-44444",
    )
    .unwrap();
    let packet = HostBootstrapPayload::new(
        BootstrapAudience::RuntimeNativeExtension,
        "s11m-private-cross-process",
        SYNTHETIC,
    )
    .unwrap()
    .with_agent_server(&actual);
    let outcome =
        runtime.block_on(publisher.publish_once(&forged, &packet, Duration::from_secs(5)));
    assert!(
        outcome.is_err(),
        "Windows token-owner SID mismatch must fail closed"
    );
    assert!(
        !child.wait().unwrap().success(),
        "child must not receive credential"
    );
}
