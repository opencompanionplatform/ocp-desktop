//! S1.1N Host -> Kernel second OS process pin transport.
#![cfg(all(windows, feature = "agent-peer-async"))]

use ocp_ipc::{
    host_bootstrap::TrustedBootstrapProcess,
    runtime_pin::{receive_once, HostRuntimePinPublisher},
};
use std::{
    io::ErrorKind,
    process::{Command, Stdio},
    time::Duration,
};
use uuid::Uuid;

#[test]
fn kernel_pin_child_helper() {
    let Ok(pipe) = std::env::var("OCP_S11N_KERNEL_PIN_PIPE") else {
        return;
    };
    let launcher = TrustedBootstrapProcess::parent_of_current().unwrap();
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let pinned = executor
        .block_on(receive_once(&pipe, &launcher, Duration::from_secs(4)))
        .expect("only authenticated Launcher may provide live Runtime pin");
    assert_eq!(pinned.process_id(), launcher.process_id());
    assert_eq!(pinned.process_start_time(), launcher.process_start_time());
    assert_eq!(pinned.owner_sid(), launcher.owner_sid());
}

fn spawn_kernel_child(pipe: &str) -> std::process::Child {
    Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("kernel_pin_child_helper")
        .arg("--nocapture")
        .env("OCP_S11N_KERNEL_PIN_PIPE", pipe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

#[test]
fn s11n_real_launcher_to_kernel_process_pin_acceptance() {
    let pipe = format!("ocp-s11n-runtime-pin-{}", Uuid::new_v4());
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let publisher = {
        let _entered = executor.enter();
        HostRuntimePinPublisher::bind(&pipe).unwrap()
    };
    let mut kernel_child = spawn_kernel_child(&pipe);
    let kernel = TrustedBootstrapProcess::from_os_process(kernel_child.id()).unwrap();
    let runtime = TrustedBootstrapProcess::from_os_process(std::process::id()).unwrap();
    let sent = executor.block_on(publisher.publish_once(&kernel, &runtime, Duration::from_secs(4)));
    if sent.is_err() {
        let _ = kernel_child.kill();
    }
    assert!(
        sent.is_ok(),
        "private pin must be delivered by real Launcher OS process"
    );
    assert!(
        kernel_child.wait().unwrap().success(),
        "real Kernel child must verify the host and live Runtime evidence"
    );
}

#[test]
fn s11n_runtime_pin_rejects_recycled_process_creation_time() {
    let pipe = format!("ocp-s11n-runtime-pin-recycled-{}", Uuid::new_v4());
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let publisher = {
        let _entered = executor.enter();
        HostRuntimePinPublisher::bind(&pipe).unwrap()
    };
    let mut kernel_child = spawn_kernel_child(&pipe);
    let kernel = TrustedBootstrapProcess::from_os_process(kernel_child.id()).unwrap();
    let real = TrustedBootstrapProcess::from_os_process(std::process::id()).unwrap();
    let wrong = TrustedBootstrapProcess::from_evidence(
        real.process_id(),
        real.process_start_time() + 1,
        real.owner_sid(),
    )
    .unwrap();
    let sent = executor.block_on(publisher.publish_once(&kernel, &wrong, Duration::from_secs(4)));
    assert!(matches!(sent, Err(ref e) if e.kind() == ErrorKind::PermissionDenied));
    assert!(
        !kernel_child.wait().unwrap().success(),
        "Host must deny substituted Runtime PID/start before sending evidence"
    );
}
