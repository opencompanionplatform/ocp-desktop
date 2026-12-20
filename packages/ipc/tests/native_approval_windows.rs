#![cfg(all(windows, feature = "agent-native-approval"))]
use interprocess::local_socket::tokio::Stream;
use interprocess::local_socket::traits::tokio::Stream as _;
use interprocess::local_socket::{prelude::*, GenericFilePath};
use ocp_ipc::{
    host_bootstrap::TrustedBootstrapProcess,
    native_action_approval::{NativeApprovalChoice, NativeApprovalListener, NativeApprovalOffer},
};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn offer() -> NativeApprovalOffer {
    NativeApprovalOffer {
        schema: "ocp.native-approval/1".into(),
        nonce: "01".repeat(32),
        proposal_id: uuid::Uuid::new_v4().to_string(),
        fingerprint: "02".repeat(32),
        task_id: uuid::Uuid::new_v4().to_string(),
        risk: "R2".into(),
        action: "email.send".into(),
        target: "qa@example.invalid".into(),
        subject: "Synthetic".into(),
        reason: "Review before simulated send".into(),
        policy_version: "ocp.action-policy/1".into(),
        expires_at: (chrono::Utc::now() + chrono::Duration::minutes(2)).to_rfc3339(),
    }
}
fn path(name: &str) -> interprocess::local_socket::Name<'static> {
    format!(r"\\.\pipe\{name}")
        .to_fs_name::<GenericFilePath>()
        .unwrap()
        .into_owned()
}

#[tokio::test]
async fn actual_windows_pipe_checks_os_peer_before_accepting_bound_choice() {
    let name = format!("ocp-native-review-{}", uuid::Uuid::new_v4().simple());
    let listener = NativeApprovalListener::bind(&name).unwrap();
    let expected = TrustedBootstrapProcess::from_os_process(std::process::id()).unwrap();
    let offer = offer();
    let outgoing = offer.clone();
    let server = async {
        listener
            .decide_once(&expected, &offer, Duration::from_secs(4))
            .await
    };
    let client = async {
        let mut stream = Stream::connect(path(&name)).await.unwrap();
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).await.unwrap();
        let count = u32::from_be_bytes(header) as usize;
        assert!(count > 0 && count < 4096);
        let mut bytes = vec![0u8; count];
        stream.read_exact(&mut bytes).await.unwrap();
        let parsed: NativeApprovalOffer = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed, outgoing);
        let answer = NativeApprovalChoice {
            schema: "ocp.native-choice/1".into(),
            nonce: parsed.nonce.clone(),
            fingerprint: parsed.fingerprint.clone(),
            proposal_id: parsed.proposal_id.clone(),
            choice: "deny".into(),
        };
        let message = serde_json::to_vec(&answer).unwrap();
        stream
            .write_all(&(message.len() as u32).to_be_bytes())
            .await
            .unwrap();
        stream.write_all(&message).await.unwrap();
        stream.flush().await.unwrap();
    };
    let (outcome, _) = tokio::join!(server, client);
    assert_eq!(outcome.unwrap().choice, "deny");
}

#[tokio::test]
async fn wrong_pinned_process_does_not_receive_approval_payload() {
    let name = format!("ocp-native-review-{}", uuid::Uuid::new_v4().simple());
    let listener = NativeApprovalListener::bind(&name).unwrap();
    let real = TrustedBootstrapProcess::from_os_process(std::process::id()).unwrap();
    let forged = TrustedBootstrapProcess::from_evidence(
        std::process::id().saturating_add(1),
        real.process_start_time(),
        real.owner_sid(),
    )
    .unwrap();
    let offer = offer();
    let server = async {
        listener
            .decide_once(&forged, &offer, Duration::from_secs(4))
            .await
    };
    let client = async {
        let mut stream = Stream::connect(path(&name)).await.unwrap();
        let mut b = [0u8; 1];
        // Unauthorized process must not see even the JSON frame length.
        assert!(stream.read_exact(&mut b).await.is_err());
    };
    let (outcome, _) = tokio::join!(server, client);
    assert!(outcome.is_err());
}

#[tokio::test]
async fn pinned_real_node_process_uses_separate_native_pipe_protocol() {
    let name = format!("ocp-native-review-{}", uuid::Uuid::new_v4().simple());
    let listener = NativeApprovalListener::bind(&name).unwrap();
    let child = std::process::Command::new("node")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/native_approval_client_fixture.cjs"
        ))
        .arg(&name)
        .spawn()
        .expect("Node test runtime required");
    let expected = TrustedBootstrapProcess::from_os_process(child.id())
        .expect("captured real OS process PID/start/SID");
    let result = listener
        .decide_once(&expected, &offer(), Duration::from_secs(5))
        .await;
    let exit = child.wait_with_output().unwrap();
    assert!(
        exit.status.success(),
        "Node test client rejected actual Kernel wire"
    );
    assert_eq!(result.unwrap().choice, "deny");
}
