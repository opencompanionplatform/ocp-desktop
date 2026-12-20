//! Real Electron MAIN Windows dialog *physical* QA probe.
//! SYNTHETIC offer only. Does not mint a Kernel receipt, access Cloud, or send mail.
//! Run from a dedicated Windows QA user account with an explicit verified
//! nonpublishable QA portable bundle. A human should click the native dialog.
//! This tool cannot attest that a human (rather than automation) clicked it.

#[cfg(not(all(windows, feature = "agent-native-approval")))]
fn main() {
    eprintln!("Requires Windows and explicit agent-native-approval feature");
    std::process::exit(2);
}

#[cfg(all(windows, feature = "agent-native-approval"))]
fn main() {
    if let Err(error) = physical_test() {
        eprintln!("QA_NATIVE_ELECTRON_DIALOG=NOT_ACCEPTED: {error}");
        std::process::exit(1);
    }
}

#[cfg(all(windows, feature = "agent-native-approval"))]
fn physical_test() -> Result<(), Box<dyn std::error::Error>> {
    use chrono::Utc;
    use ocp_ipc::{
        host_bootstrap::TrustedBootstrapProcess,
        native_action_approval::{new_nonce, NativeApprovalListener, NativeApprovalOffer},
    };
    use std::{
        env, fs,
        path::{Path, PathBuf},
        process::{Child, Command},
        time::{Duration, Instant},
    };
    use uuid::Uuid;

    if env::var("OCP_QA_TEST_ACCOUNT_CONFIRMED").ok().as_deref() != Some("1") {
        return Err("Disposable QA Windows user not confirmed".into());
    }
    let args: Vec<String> = env::args().collect();
    if args.len() != 4 || args[1] != "--bundle" {
        return Err(
            "usage: native_review_physical --bundle PATH allow-once|deny|cancel-task|timeout"
                .into(),
        );
    }
    let expect = args[3].as_str();
    if !matches!(expect, "allow-once" | "deny" | "cancel-task" | "timeout") {
        return Err("unexpected native choice".into());
    }
    let bundle = PathBuf::from(&args[2]).canonicalize()?;
    if !bundle
        .to_string_lossy()
        .to_ascii_lowercase()
        .contains("sprint2qa")
    {
        return Err("refusing non-QA bundle".into());
    }
    let marker = fs::read_to_string(bundle.join("QA-DO-NOT-DEPLOY.txt"))?;
    let info: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(bundle.join("BUILD-INFO.json"))?)?;
    if !marker.contains("QA")
        || info["qaOnly"] != true
        || info["publishable"] != false
        || info["realEmailExecutor"] != "disabled"
        || info["physicalConsentAccepted"] != false
        || !info["version"]
            .as_str()
            .is_some_and(|s| s.contains("sprint2qa"))
    {
        return Err("unsafe or non-QA bundle".into());
    }
    let app = bundle.join("desktop-shell").join("OCP.exe");
    if !app.is_file() {
        return Err("QA Electron Main missing".into());
    }
    // A QA user account must have no normal installed OCP under its profile.
    let local = env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA unavailable")?;
    if Path::new(&local)
        .join("Programs")
        .join("Open Companion Platform")
        .join("ocp-launcher.exe")
        .exists()
    {
        return Err("refusing user profile with a production OCP installation".into());
    }

    struct KillChild(Child);
    impl Drop for KillChild {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let pipe = format!("ocp-native-review-{}", Uuid::new_v4().simple());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let _entered = runtime.enter();
    let listener = NativeApprovalListener::bind(&pipe)?;
    drop(_entered);
    // Real packaged Electron executable, NOT a fake Node fixture. A preexisting
    // OCP primary may absorb this arg and exit; OS PID pin will then reject it.
    let child = Command::new(&app)
        .arg("--ocp-open=home")
        .arg(format!("--ocp-native-approval-pipe={pipe}"))
        .env("OCP_AGENT_NATIVE_APPROVAL_EXPERIMENTAL", "1")
        .current_dir(bundle.join("desktop-shell"))
        .spawn()?;
    let guard = KillChild(child);
    let pinned = TrustedBootstrapProcess::from_os_process(guard.0.id())?;
    if pinned.process_id() != guard.0.id() {
        return Err("OS Electron PID mismatch".into());
    }
    let proposal_id = Uuid::new_v4();
    let offer = NativeApprovalOffer {
        schema: "ocp.native-approval/1".into(),
        nonce: new_nonce()?,
        proposal_id: proposal_id.to_string(),
        fingerprint: "fd".repeat(32), // synthetic transport test digest; NOT a real ActionProposal hash
        task_id: Uuid::new_v4().to_string(),
        risk: "R2".into(),
        action: "email.send".into(),
        target: "qa@example.invalid".into(),
        subject: "SPRINT 2 QA ONLY — simulated, never delivered".into(),
        reason: format!("QA PHYSICAL TEST: expected {expect}; synthetic OS dialog only"),
        policy_version: "ocp.action-policy/1".into(),
        expires_at: (Utc::now() + chrono::Duration::minutes(2)).to_rfc3339(),
    };
    eprintln!("QA_NATIVE_DIALOG_ACTION=MOCK_ONLY; no SMTP/Gmail/Graph, no Kernel receipt");
    eprintln!("QA_NATIVE_DIALOG_EXPECTED_CHOICE={expect}");
    eprintln!("QA_NATIVE_DIALOG_PROPOSAL_ID={proposal_id}");
    match expect {
        "timeout" => eprintln!(
            "QA_NATIVE_DIALOG_OPERATOR=DO NOT CLICK, PRESS ENTER, OR TOUCH THE DIALOG. Leave it open for 30 seconds."
        ),
        "deny" => eprintln!(
            "QA_NATIVE_DIALOG_OPERATOR=Click the button labeled DENY, not Allow once. DO NOT press Enter."
        ),
        "allow-once" => eprintln!(
            "QA_NATIVE_DIALOG_OPERATOR=Click the button labeled ALLOW ONCE (MOCK ONLY)."
        ),
        _ => eprintln!(
            "QA_NATIVE_DIALOG_OPERATOR=Click the button labeled CANCEL TASK."
        ),
    }
    // A timeout is a first-class fail-closed test, NOT a successful approval.
    // Only the genuine OS-pinned Electron peer can return a dialog choice.
    let decision_started = Instant::now();
    let outcome = runtime.block_on(listener.decide_once(&pinned, &offer, Duration::from_secs(30)));
    let elapsed_millis = decision_started.elapsed().as_millis();
    let (observed, timed_out) = match outcome {
        Ok(answer) => (Some(answer.choice), false),
        Err(error) if error.kind() == std::io::ErrorKind::TimedOut => (None, true),
        Err(error) => return Err(error.into()),
    };
    eprintln!(
        "QA_NATIVE_DIALOG_ACTUAL_CHOICE={} QA_NATIVE_DIALOG_TIMED_OUT={} ELAPSED_MS={elapsed_millis}",
        observed.as_deref().unwrap_or("none"), timed_out
    );
    let matched = if expect == "timeout" {
        timed_out && observed.is_none()
    } else {
        observed.as_deref() == Some(expect) && !timed_out
    };
    let proof = serde_json::json!({
        "schema":"ocp.sprint2.native-electron-qa/2",
        "qaOnly":true,
        "bundleVersion": info["version"],
        "timestamp":Utc::now().to_rfc3339(),
        "actualWindowsElectronPid":pinned.process_id(),
        "offerProposalId":proposal_id,
        "expectedChoice":expect,
        "observedChoice":observed,
        "timedOut":timed_out,
        "decisionElapsedMs":elapsed_millis,
        "osPinnedExchangeMatched":matched && !timed_out,
        "expectedNegativeTimeoutObserved":matched && timed_out,
        "humanGestureCryptographicallyAttested":false,
        "kernelReceiptMinted":false,
        "emailDeliveredExternally":false,
        "cloudLoginProved":false,
        "sprint2ProductionExit":"OPEN"
    });
    let evidence_dir = bundle.join("QA-EVIDENCE");
    fs::create_dir_all(&evidence_dir)?;
    let proof_path = evidence_dir.join(format!(
        "native-electron-{}-{}.json",
        expect,
        Uuid::new_v4().simple()
    ));
    fs::write(&proof_path, serde_json::to_vec_pretty(&proof)?)?;
    eprintln!("QA_NATIVE_DIALOG_EVIDENCE={}", proof_path.display());
    if !matched {
        return Err("OS-native choice/timeout mismatch: no PASS recorded".into());
    }
    println!("QA_NATIVE_ELECTRON_PINNED_DIALOG=PASS (OS wire + native dialog; requires supervised human attestation)");
    Ok(())
}
