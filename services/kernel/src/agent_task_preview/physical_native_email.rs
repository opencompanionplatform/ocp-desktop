//! QA-only *real* Cloud verified owner -> typed Task -> packaged Electron MAIN
//! user decision -> Kernel receipt -> SQLCipher simulated email, NO providers.
//! Deliberately ignored; never included in the normal product executable.
//! The launcher production integration and human independent signoff remain OPEN.
use super::*;
use crate::agent_desktop_pin;
use ocp_agent_action_review::{os_keystore::open_for_verified_windows_principal, ReviewStatus};
use ocp_agent_task_store::InMemoryTaskKeyStore;
use ocp_ipc::{
    desktop_pin::{self, HostDesktopPinPublisher},
    host_bootstrap::TrustedBootstrapProcess,
};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

struct QaElectron(Child);
impl Drop for QaElectron {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        agent_desktop_pin::clear_disposable_qa_pin();
    }
}

fn reviewed_qa_electron() -> PathBuf {
    let bundle =
        PathBuf::from(std::env::var_os("OCP_SPRINT2_QA_BUNDLE").expect("QA bundle path missing"));
    let marker = std::fs::read_to_string(bundle.join("QA-DO-NOT-DEPLOY.txt"))
        .expect("missing do-not-deploy marker");
    let info: Value = serde_json::from_slice(
        &std::fs::read(bundle.join("BUILD-INFO.json")).expect("QA build info missing"),
    )
    .expect("QA build info invalid");
    assert!(marker.contains("QA"), "refusing non-QA Electron artifact");
    assert_eq!(info["qaOnly"], true);
    assert_eq!(info["publishable"], false);
    assert_eq!(info["realEmailExecutor"], "disabled");
    assert_eq!(info["physicalConsentAccepted"], false);
    assert!(info["version"]
        .as_str()
        .is_some_and(|v| v.contains("sprint2qa.5")));
    let original_local = std::env::var_os("LOCALAPPDATA").expect("no Windows per-user profile");
    assert!(
        !Path::new(&original_local)
            .join("Programs")
            .join("Open Companion Platform")
            .join("ocp-launcher.exe")
            .exists(),
        "refusing physical test under installed OCP user"
    );
    let app = bundle.join("desktop-shell").join("OCP.exe");
    assert!(app.is_file(), "real packaged Electron MAIN missing");
    app
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires OCP-QA, real disposable Cloud bearer over stdin, packaged Electron human gesture"]
async fn real_cloud_native_receipt_sqlcipher_physical_e2e() {
    assert_eq!(
        std::env::var("OCP_QA_TEST_ACCOUNT_CONFIRMED").as_deref(),
        Ok("1")
    );
    assert_eq!(
        std::env::var("OCP_AGENT_NATIVE_APPROVAL_EXPERIMENTAL").as_deref(),
        Ok("1")
    );
    let expected = std::env::var("OCP_SPRINT2_EXPECTED_CHOICE").expect("QA expected result unset");
    assert!(matches!(
        expected.as_str(),
        "deny" | "allow-once" | "timeout" | "revoke-during" | "crash-dialog"
    ));
    // No user id or bearer in environment, argv, logs, SQLCipher proposal or file.
    let mut bearer = Zeroizing::new(Vec::<u8>::new());
    std::io::stdin()
        .lock()
        .take(16_386)
        .read_to_end(&mut bearer)
        .expect("Cloud token stdin unavailable");
    while matches!(bearer.last(), Some(b'\r' | b'\n')) {
        bearer.pop();
    }
    assert!((16..=16_384).contains(&bearer.len()), "Cloud token missing");
    eprintln!("SPRINT2_QA_STAGE=REAL_CLOUD_HTTPS_VERIFY");
    let owner = {
        let token = Zeroizing::new(bearer.to_vec());
        tokio::task::spawn_blocking(move || {
            crate::agent_live_gate::verify_disposable_cloud_for_private_pipe(&token)
        })
        .await
        .expect("Cloud verifier worker failed")
        .expect("Kernel rejected real Cloud /v1/me")
    };
    // Explicitly discard bearer before starting any Electron process.
    drop(bearer);
    eprintln!("SPRINT2_QA_REAL_CLOUD_VERIFIED=PASS");
    let app = reviewed_qa_electron();
    let temp = tempfile::tempdir().unwrap();
    let kernel = TrustedBootstrapProcess::from_os_process(std::process::id())
        .expect("Kernel cannot pin own Windows SID");
    let sid = kernel.owner_sid().to_owned();
    let epoch = Uuid::new_v4();
    let lease =
        VerifiedTaskLease::after_cloud_verification(&owner, &sid, epoch, Duration::from_secs(100))
            .expect("failed Cloud-owner/SID lease");
    let mut keys = InMemoryTaskKeyStore::new();
    let task_db = temp.path().join("cloud-verified-task.db");
    let dispatcher = KernelLeasedTaskDispatcher::open_verified(
        Arc::clone(&lease),
        &owner,
        &sid,
        epoch,
        &task_db,
        &mut keys,
    )
    .expect("verified encrypted task store unavailable");
    let identity = PreviewIdentity {
        lease: Arc::clone(&lease),
        owner: owner.clone(),
        sid: sid.clone(),
        epoch,
    };
    let mut executor = PreviewTaskExecutor::from_verified(identity.clone()).unwrap();
    executor.dispatcher = Some(dispatcher);
    let task = executor.process(AgentTaskRequest::Create {
        goal: "OCP Sprint 2 real Cloud native mock approval physical QA".into(),
        idempotency_key: format!("qa-task-{}", Uuid::new_v4()),
    });
    assert!(task.ok, "Cloud verified Task denied");
    let task_id =
        Uuid::parse_str(task.payload.as_ref().unwrap()["taskId"].as_str().unwrap()).unwrap();
    eprintln!("SPRINT2_QA_REAL_TASK_LEASE=PASS");

    let pipe = format!("ocp-native-review-{}", Uuid::new_v4().simple());
    let pin_pipe = format!("ocp-agent-desktop-pin-{}", Uuid::new_v4().simple());
    let parent_dir = app.parent().expect("Electron bundle parent");
    let child = Command::new(&app)
        .arg("--ocp-open=home")
        .arg(format!("--ocp-native-approval-pipe={pipe}"))
        .env("OCP_AGENT_NATIVE_APPROVAL_EXPERIMENTAL", "1")
        .env("OCP_UPDATE_AUTOMATIC_CHECKS", "0")
        .current_dir(parent_dir)
        .spawn()
        .expect("failed to start QA Electron");
    let mut guard = QaElectron(child);
    let desktop = TrustedBootstrapProcess::from_os_process(guard.0.id())
        .expect("real Electron Windows PID/SID unavailable");
    let publisher = HostDesktopPinPublisher::bind(&pin_pipe).unwrap();
    let (sent, proof) = tokio::join!(
        publisher.publish_once(&kernel, &kernel, &desktop, &pipe, Duration::from_secs(8)),
        desktop_pin::receive_once(&pin_pipe, &kernel, &kernel, Duration::from_secs(8)),
    );
    sent.expect("trusted desktop pin not published");
    assert!(agent_desktop_pin::install_disposable_os_verified_qa_pin(
        proof.expect("OS Desktop proof missing"),
        kernel
    ));
    eprintln!("SPRINT2_QA_REAL_ELECTRON_PID_SID_PIN=PASS");
    eprintln!("SPRINT2_QA_EXPECTED_CHOICE={expected}");
    match expected.as_str() {
        "allow-once" => eprintln!("SPRINT2_QA_OPERATOR=CLICK ALLOW ONCE; no external delivery"),
        "deny" => eprintln!("SPRINT2_QA_OPERATOR=CLICK DENY; must not create receipt"),
        "revoke-during" => eprintln!("SPRINT2_QA_OPERATOR=DO NOT CLICK; Kernel will revoke Task lease during the dialog"),
        "crash-dialog" => eprintln!("SPRINT2_QA_OPERATOR=DO NOT CLICK; the QA test will terminate Electron during the dialog"),
        _ => {
            eprintln!("SPRINT2_QA_OPERATOR=DO NOT CLICK OR PRESS ENTER; let native dialog timeout")
        }
    }

    let offer = executor.process(AgentTaskRequest::ProposeAction {
        task_id,
        capability: "email.send".into(),
        action: "email.send".into(),
        resource: "mailbox:mock-only".into(),
        parameters: json!({
            "to": "qa@example.invalid",
            "subject": "OCP SPRINT2 REAL CLOUD / NATIVE MOCK QA ONLY",
            "body": "This is a synthetic local receipt test. No mail was sent.",
            "simulationOnly": true
        }),
        reason: "QA synthetic offline approval, no provider".into(),
        idempotency_key: format!("qa-physical-{}", Uuid::new_v4()),
        expires_at: (Utc::now() + chrono::Duration::minutes(2)).to_rfc3339(),
    });
    assert!(offer.ok, "Kernel refused verified mock proposal");
    let snapshot = offer.payload.expect("proposal missing");
    let id = Uuid::parse_str(snapshot["proposalId"].as_str().unwrap()).unwrap();
    assert_eq!(snapshot["risk"], "R2");
    eprintln!("SPRINT2_QA_KERNEL_MOCK_PROPOSAL=PASS");
    let begun = Instant::now();
    let mut status = String::new();
    while begun.elapsed() < Duration::from_secs(40) {
        if expected == "revoke-during" && begun.elapsed() > Duration::from_millis(2000) {
            // Actual Kernel Task lease revocation while Electron dialog is
            // still open; do not let a late click grant any approval.
            lease.revoke_now();
            std::thread::sleep(Duration::from_millis(800));
            status = "revoked".into();
            break;
        }
        if expected == "crash-dialog" && begun.elapsed() > Duration::from_millis(2000) {
            // Kill the real QA Electron process while Kernel awaits its choice.
            // EOF/peer death must leave the SQLCipher approval inert.
            guard.0.kill().expect("could not crash QA Electron");
            let _ = guard.0.wait();
            std::thread::sleep(Duration::from_millis(800));
            status = "interrupted".into();
            break;
        }
        let result = executor.process(AgentTaskRequest::GetActionReview { proposal_id: id });
        assert!(result.ok, "Kernel owner-scoped audit query rejected");
        let value = result.payload.unwrap();
        assert_eq!(value["canApproveFromAgentPipe"], false);
        assert_eq!(value["externalDelivery"], false);
        let next = value["status"].as_str().unwrap_or_default();
        if next == "succeeded" || next == "denied" {
            status = next.into();
            break;
        }
        if expected == "timeout" && begun.elapsed() > Duration::from_secs(29) {
            status = next.into();
            break;
        }
        std::thread::sleep(Duration::from_millis(110));
    }

    let ledger = open_for_verified_windows_principal(&owner, &sid)
        .expect("Action review Windows OS key or SQLCipher inaccessible");
    let audit = ledger.audit(id).expect("encrypted audit unavailable");
    let events: Vec<&str> = audit.iter().map(|entry| entry.event.as_str()).collect();
    match expected.as_str() {
        "allow-once" => {
            assert_eq!(status, "succeeded");
            assert_eq!(ledger.status(id).unwrap(), ReviewStatus::Succeeded);
            assert_eq!(events, ["proposed", "approved", "claimed", "succeeded"]);
            eprintln!("SPRINT2_QA_KERNEL_RECEIPT=PASS");
            eprintln!("SPRINT2_QA_MOCK_RESULT=SUCCEEDED_OFFLINE_ONLY");
        }
        "revoke-during" => {
            assert_eq!(status, "revoked");
            assert_eq!(ledger.status(id).unwrap(), ReviewStatus::Pending);
            assert_eq!(
                events,
                ["proposed"],
                "Revoked gesture cannot mint a receipt"
            );
            assert!(
                !executor
                    .process(AgentTaskRequest::GetActionReview { proposal_id: id })
                    .ok
            );
            eprintln!("SPRINT2_QA_KERNEL_RECEIPT=NOT_MINTED_EXPECTED_REVOKE");
        }
        "crash-dialog" => {
            assert_eq!(status, "interrupted");
            assert_eq!(ledger.status(id).unwrap(), ReviewStatus::Pending);
            assert_eq!(events, ["proposed"], "Dead Electron cannot mint a receipt");
            eprintln!("SPRINT2_QA_KERNEL_RECEIPT=NOT_MINTED_EXPECTED_CRASH");
        }
        "deny" => {
            assert_eq!(status, "denied");
            assert_eq!(ledger.status(id).unwrap(), ReviewStatus::Denied);
            assert_eq!(events, ["proposed", "deny"]);
            eprintln!("SPRINT2_QA_KERNEL_RECEIPT=NOT_MINTED_EXPECTED_DENY");
        }
        _ => {
            assert_eq!(status, "pending", "Timeout should be inert/pending");
            assert_eq!(ledger.status(id).unwrap(), ReviewStatus::Pending);
            assert_eq!(
                events,
                ["proposed"],
                "Timed-out consent must not create receipt"
            );
            eprintln!("SPRINT2_QA_KERNEL_RECEIPT=NOT_MINTED_EXPECTED_TIMEOUT");
        }
    }
    eprintln!("SPRINT2_QA_SQLCIPHER_AUDIT=PASS");
    eprintln!("SPRINT2_QA_EXTERNAL_DELIVERY=FALSE");
    eprintln!("SPRINT2_QA_OPERATOR_CASE=PASS_{expected}");
    // Recovery is read-only; a restart never retries the effect automatically.
    if expected == "revoke-during" {
        eprintln!("SPRINT2_QA_READ_ONLY_RESTART=SKIP_REVOKED_SESSION");
        eprintln!("SPRINT2_QA_REVOKED_LEASE=PASS");
        return;
    }
    drop(executor);
    let mut reopened = PreviewTaskExecutor::from_verified(identity).unwrap();
    reopened.dispatcher = Some(
        KernelLeasedTaskDispatcher::open_verified(
            Arc::clone(&lease),
            &owner,
            &sid,
            epoch,
            &task_db,
            &mut keys,
        )
        .unwrap(),
    );
    let recovered = reopened.process(AgentTaskRequest::GetActionReview { proposal_id: id });
    assert!(recovered.ok, "read-only restart audit recovery failed");
    let data = recovered.payload.unwrap();
    assert_eq!(
        data["status"],
        if expected == "crash-dialog" {
            "pending"
        } else {
            status.as_str()
        }
    );
    assert_eq!(data["canResumeExecutionAfterRestart"], false);
    // Physical replay probe: repeated recovery reads MUST NOT claim a second
    // receipt or append new SQLCipher audit events. No new proposal is minted.
    let events_before_replay: Vec<String> = ledger
        .audit(id)
        .unwrap()
        .iter()
        .map(|event| event.event.clone())
        .collect();
    for _ in 0..3 {
        let again = reopened.process(AgentTaskRequest::GetActionReview { proposal_id: id });
        assert!(again.ok, "idempotent audit read denied");
        let snapshot = again.payload.unwrap();
        assert_eq!(snapshot["status"], data["status"]);
        assert_eq!(snapshot["canResumeExecutionAfterRestart"], false);
        assert_eq!(snapshot["canApproveFromAgentPipe"], false);
        assert_eq!(snapshot["externalDelivery"], false);
    }
    let events_after_replay: Vec<String> = ledger
        .audit(id)
        .unwrap()
        .iter()
        .map(|event| event.event.clone())
        .collect();
    assert_eq!(
        events_before_replay, events_after_replay,
        "read-only restart must never append a new receipt or effect"
    );
    eprintln!("SPRINT2_QA_RESTART_READ_ONLY_REPLAY=PASS");
    eprintln!("SPRINT2_QA_READ_ONLY_RESTART=PASS");
    lease.revoke_now();
    assert!(
        !reopened
            .process(AgentTaskRequest::GetActionReview { proposal_id: id })
            .ok
    );
    eprintln!("SPRINT2_QA_REVOKED_LEASE=PASS");
    drop(ledger);
    drop(reopened);
    let _ = guard.0.try_wait(); // Drop owns child cleanup and QA desktop pin.
}
