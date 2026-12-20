//! S1.1N real cross-process Agent runtime SID/PID/start pin + transport revoke.
#![cfg(all(windows, feature = "agent-peer-async"))]

use ocp_ipc::agent_async::{
    begin_pending_agent_session, AsyncAgentListener, TrustedKernelProcess, TrustedRuntimeProcess,
};
use ocp_ipc::host_bootstrap::TrustedBootstrapProcess;
use std::{
    io::ErrorKind,
    process::{Command, Stdio},
    time::Duration,
};
use uuid::Uuid;

const HANDSHAKE: &str = "s11n-disposable-private-sec040-token-0123456789012345";
const BEARER: &[u8] = b"s11n-disposable-cloud-bearer-not-real";

#[test]
fn agent_runtime_child_helper() {
    let Ok(pipe) = std::env::var("OCP_S11N_CHILD_AGENT_PIPE") else {
        return;
    };
    let parent = TrustedBootstrapProcess::parent_of_current().unwrap();
    let kernel = TrustedKernelProcess::from_host_launch(
        parent.process_id(),
        parent.process_start_time(),
        parent.owner_sid(),
    )
    .unwrap();
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    executor.block_on(async {
        let session =
            begin_pending_agent_session(&pipe, &kernel, HANDSHAKE, BEARER, Duration::from_secs(4))
                .await
                .expect("real child must authenticate actual parent OS process");
        session
            .revoke_transport(Duration::from_secs(4))
            .await
            .expect("real child must receive transport receipt");
    });
}

fn new_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn spawn_child(pipe: &str) -> std::process::Child {
    Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("agent_runtime_child_helper")
        .arg("--nocapture")
        .env("OCP_S11N_CHILD_AGENT_PIPE", pipe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

#[test]
fn s11n_real_windows_child_pinned_credential_and_transport_revoke_ack() {
    let pipe = format!("ocp-s11n-agent-child-{}", Uuid::new_v4());
    let executor = new_runtime();
    let server = {
        let _entered = executor.enter();
        AsyncAgentListener::bind(&pipe, Duration::from_secs(4)).unwrap()
    };
    let mut child = spawn_child(&pipe);
    let os = TrustedBootstrapProcess::from_os_process(child.id()).unwrap();
    let pin = TrustedRuntimeProcess::from_host_launch(
        os.process_id(),
        os.process_start_time(),
        os.owner_sid(),
    )
    .unwrap();
    let result = executor.block_on(async {
        let accepted = server
            .accept_credential_for_runtime(HANDSHAKE, &pin)
            .await?;
        assert_eq!(accepted.peer().process_id(), child.id());
        assert_eq!(accepted.credential_bytes(), BEARER);
        accepted
            .acknowledge_transport_revocation(Duration::from_secs(4))
            .await
    });
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().unwrap();
    assert!(
        result.is_ok(),
        "real child OS process proof and receipt must pass"
    );
    assert!(
        status.success(),
        "child must have received signed-off transport receipt"
    );
}

#[test]
fn s11n_real_windows_child_wrong_start_pin_denied_before_credential() {
    let pipe = format!("ocp-s11n-agent-reject-{}", Uuid::new_v4());
    let executor = new_runtime();
    let server = {
        let _entered = executor.enter();
        AsyncAgentListener::bind(&pipe, Duration::from_secs(4)).unwrap()
    };
    let mut child = spawn_child(&pipe);
    let os = TrustedBootstrapProcess::from_os_process(child.id()).unwrap();
    let wrong = TrustedRuntimeProcess::from_host_launch(
        os.process_id(),
        os.process_start_time() + 1,
        os.owner_sid(),
    )
    .unwrap();
    let result = executor.block_on(server.accept_credential_for_runtime(HANDSHAKE, &wrong));
    assert!(
        matches!(result, Err(ref error) if error.kind() == ErrorKind::PermissionDenied),
        "process substitution must be rejected before Hello ACK"
    );
    let status = child.wait().unwrap();
    assert!(
        !status.success(),
        "mis-pinned child must not receive any credential ACK"
    );
}
