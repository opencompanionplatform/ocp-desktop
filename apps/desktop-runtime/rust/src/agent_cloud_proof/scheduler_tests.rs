use super::*;

#[test]
fn local_start_and_shutdown_diagnostics_have_fixed_non_disclosing_labels() {
    assert_eq!(FailureStage::StartActive.label(), "START_ALREADY_ACTIVE");
    assert_eq!(FailureStage::StartInput.label(), "START_INPUT_REJECTED");
    assert_eq!(FailureStage::StartMailbox.label(), "START_MAILBOX_REJECTED");
    assert_eq!(FailureStage::StartPeer.label(), "START_PEER_REJECTED");
    assert_eq!(
        FailureStage::StartCleanup.label(),
        "START_PREVIOUS_STOP_UNCONFIRMED"
    );
    assert_eq!(FailureStage::StartThread.label(), "START_THREAD_FAILED");
    assert_eq!(FailureStage::ShutdownAck.label(), "SHUTDOWN_ACK_FAILED");
}

#[test]
fn twenty_explicit_enable_disable_cycles_reuse_native_object_not_authority() {
    use ocp_ipc::{
        agent_async::AsyncAgentListener,
        host_bootstrap::{BootstrapAudience, TrustedBootstrapProcess},
    };
    let peer = TrustedBootstrapProcess::from_os_process(std::process::id()).unwrap();
    let pipe = format!("ocp-s4-reenable-fixture-{}", Uuid::new_v4());
    let boot = HostBootstrapPayload::new(
        BootstrapAudience::RuntimeNativeExtension,
        &pipe,
        "disposable-sec040-reenable-fixture",
    )
    .unwrap()
    .with_agent_server(&peer);
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let listener = AsyncAgentListener::bind(&pipe, Duration::from_secs(5)).unwrap();
            ready_tx.send(()).unwrap();
            for _ in 0..20 {
                let accepted = listener.accept_credential("disposable-sec040-reenable-fixture").await.unwrap();
                assert_eq!(accepted.credential_bytes(), b"disposable-not-real-native-cloud-token");
                // Synthetic Cloud only; actual peer/SEC-040/Native worker/framing.
                let verified = accepted.confirm_verified().await.unwrap();
                let mut operations = 0;
                verified.serve_task_preview(Duration::from_secs(10), |request| {
                    operations += 1;
                    match request {
                        AgentTaskRequest::Scheduler(SchedulerRequest::Enable { .. }) if operations == 1 =>
                            AgentTaskReply::ok(serde_json::json!({"schema":"ocp.agent-scheduler-reply/1","kind":"session","enabled":true})),
                        AgentTaskRequest::Scheduler(SchedulerRequest::Disable { .. }) if operations == 2 =>
                            AgentTaskReply::ok(serde_json::json!({"schema":"ocp.agent-scheduler-reply/1","kind":"session","enabled":false})),
                        _ => panic!("unexpected automatic or duplicate operation"),
                    }
                }, || Ok(())).await.unwrap();
                assert_eq!(operations, 2);
            }
        });
    });
    ready_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let mut agent = NativeAgentCloudProof::new();
    for cycle in 0..20 {
        agent
            .start_scheduler(
                &boot,
                Zeroizing::new("disposable-not-real-native-cloud-token".into()),
                3,
                Uuid::new_v4(),
            )
            .unwrap();
        assert_eq!(
            await_result(&mut agent)["reply"]["enabled"],
            true,
            "cycle {cycle}"
        );
        assert!(agent.scheduler_submit(
            3,
            Uuid::new_v4(),
            r#"{"schema":"ocp.agent-scheduler-command/1","type":"scheduler-disable"}"#
        ));
        assert_eq!(
            await_result(&mut agent)["reply"]["enabled"],
            false,
            "cycle {cycle}"
        );
        // No caller cleanup/restart between cycles: exercise production start.
    }
    assert!(agent.revoke());
    server.join().unwrap();
}

#[test]
fn scheduler_window_is_180_seconds_with_bounded_kernel_drain_margin() {
    assert_eq!(SESSION_BOUND, Duration::from_secs(180));
    assert_eq!(
        wire::SCHEDULER_VERIFIED_BOUND,
        SESSION_BOUND + Duration::from_secs(4)
    );
    assert!(wire::SCHEDULER_VERIFIED_BOUND < Duration::from_secs(300));
    assert_eq!(OP_BOUND, Duration::from_secs(4));
}

#[test]
#[ignore = "180-second real-time disposable Windows pipe expiry test"]
fn full_180_second_session_expires_without_reconnect_or_automatic_work() {
    let started = std::time::Instant::now();
    let (mut agent, server, calls) = native_fixture(SESSION_BOUND);
    assert_eq!(await_result(&mut agent)["reply"]["enabled"], true);
    for second in [40, 175] {
        std::thread::sleep(Duration::from_secs(second).saturating_sub(started.elapsed()));
        assert!(agent.scheduler_submit(3, Uuid::new_v4(), r#"{"schema":"ocp.agent-scheduler-command/1","type":"scheduler-list","afterJobId":null,"limit":32}"#));
        assert_eq!(await_result(&mut agent)["reply"]["kind"], "page");
        eprintln!("SCHEDULER_180S_FIXTURE_READ_AT={second}");
    }
    std::thread::sleep(Duration::from_secs(181).saturating_sub(started.elapsed()));
    assert!(agent.state() != ProofState::Verified);
    assert!(!agent.scheduler_submit(3, Uuid::new_v4(), r#"{"schema":"ocp.agent-scheduler-command/1","type":"scheduler-list","afterJobId":null,"limit":32}"#));
    assert!(agent.take_scheduler_result(3).is_none());
    assert!(agent.revoke());
    server.join().unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        3,
        "Enable and two explicit reads only; no automatic renewal/work"
    );
}

#[test]
fn diagnostic_labels_are_fixed_stage_codes_not_untrusted_error_text() {
    assert_eq!(
        FailureStage::PeerHandshake.label(),
        "PRIVATE_PEER_HANDSHAKE"
    );
    assert_eq!(
        FailureStage::CloudVerification.label(),
        "CLOUD_VERIFICATION"
    );
    assert_eq!(FailureStage::KernelReply.label(), "KERNEL_REQUEST_OR_REPLY");
}

#[test]
#[ignore = "requires the actual Godot Scheduler smoke producer log"]
fn actual_godot_file_json_list_wire_passes_native_strict_parser() {
    let path = std::env::var("OCP_S4_GODOT_WIRE_LOG").expect("explicit producer log required");
    let log = std::fs::read_to_string(path).expect("read disposable fixture producer log");
    let raw = log
        .lines()
        .find_map(|line| line.strip_prefix("SPRINT4_GODOT_NORMALIZED_LIST_WIRE="))
        .expect("actual Godot fixture marker required");
    assert!(matches!(
        wire::parse_request(raw.as_bytes()).expect("Godot must preserve frozen integer field"),
        SchedulerRequest::List {
            limit: 32,
            after_job_id: None,
            ..
        }
    ));
    assert!(wire::parse_request(br#"{"schema":"ocp.agent-scheduler-command/1","type":"scheduler-list","afterJobId":null,"limit":32.0}"#).is_err(), "Native float rejection remains strict");
}

#[test]
fn mailbox_is_inert_and_only_one_request_can_be_outstanding() {
    let mut mailbox = Mailbox::new(7);
    assert!(mailbox.take(7).is_none());
    let id = uuid::Uuid::new_v4();
    assert!(mailbox.reserve(7, id));
    assert!(!mailbox.reserve(7, uuid::Uuid::new_v4()));
    assert!(!mailbox.reserve(8, id));
}

#[test]
fn replies_are_consumed_once_and_generation_fenced() {
    let mut mailbox = Mailbox::new(9);
    let id = uuid::Uuid::new_v4();
    assert!(mailbox.reserve(9, id));
    assert!(!mailbox.publish(8, id, None));
    assert!(!mailbox.publish(9, uuid::Uuid::new_v4(), None));
    assert!(mailbox.publish(9, id, None));
    assert!(!mailbox.publish(9, id, None));
    assert!(mailbox.take(8).is_none());
    assert!(mailbox.take(9).is_some());
    assert!(mailbox.take(9).is_none());
    assert!(mailbox.reserve(9, uuid::Uuid::new_v4()));
}

#[test]
fn invalidation_discards_late_success_and_blocks_reuse() {
    let mut mailbox = Mailbox::new(2);
    let id = uuid::Uuid::new_v4();
    assert!(mailbox.reserve(2, id));
    mailbox.invalidate();
    assert!(!mailbox.publish(2, id, None));
    assert!(mailbox.take(2).is_none());
    assert!(!mailbox.reserve(2, id));
}

#[test]
fn correlation_requires_host_uuid_not_nil_or_arbitrary_text() {
    let mut mailbox = Mailbox::new(1);
    assert!(!mailbox.reserve(1, uuid::Uuid::nil()));
    assert!(!mailbox.reserve(0, uuid::Uuid::new_v4()));
    assert!(mailbox.reserve(1, uuid::Uuid::new_v4()));
}

#[test]
fn success_is_exact_validated_scheduler_payload_not_raw_task_reply() {
    use ocp_ipc::agent_task_wire::AgentTaskReply;
    let request = SchedulerRequest::Enable {
        schema: RequestSchema::V1,
    };
    let raw = AgentTaskReply {
        ok: true,
        error_code: None,
        payload: Some(
            serde_json::json!({"schema":"ocp.agent-scheduler-reply/1","kind":"session","enabled":true}),
        ),
    };
    assert!(checked_reply(&request, raw).is_some());
    let wrong = AgentTaskReply {
        ok: true,
        error_code: None,
        payload: Some(
            serde_json::json!({"schema":"ocp.agent-scheduler-reply/1","kind":"session","enabled":false}),
        ),
    };
    assert!(checked_reply(&request, wrong).is_none());
    let leak = AgentTaskReply {
        ok: true,
        error_code: None,
        payload: Some(
            serde_json::json!({"schema":"ocp.agent-scheduler-reply/1","kind":"session","enabled":true,"bearer":"secret"}),
        ),
    };
    assert!(checked_reply(&request, leak).is_none());
}

fn native_fixture(
    lifetime: Duration,
) -> (
    NativeAgentCloudProof,
    std::thread::JoinHandle<()>,
    Arc<std::sync::atomic::AtomicUsize>,
) {
    native_fixture_mode(lifetime, false)
}

fn native_fixture_mode(
    lifetime: Duration,
    reject_cloud: bool,
) -> (
    NativeAgentCloudProof,
    std::thread::JoinHandle<()>,
    Arc<std::sync::atomic::AtomicUsize>,
) {
    native_fixture_delayed(lifetime, reject_cloud, Duration::ZERO)
}

fn native_fixture_delayed(
    lifetime: Duration,
    reject_cloud: bool,
    cloud_delay: Duration,
) -> (
    NativeAgentCloudProof,
    std::thread::JoinHandle<()>,
    Arc<std::sync::atomic::AtomicUsize>,
) {
    use ocp_ipc::agent_async::AsyncAgentListener;
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let pid = std::process::id();
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[Pid::from_u32(pid)]),
        true,
        ProcessRefreshKind::everything(),
    );
    let process = system.process(Pid::from_u32(pid)).unwrap();
    let sid = std::ops::Deref::deref(process.user_id().unwrap()).to_string();
    let kernel = TrustedKernelProcess::from_host_launch(pid, process.start_time(), &sid).unwrap();
    let pipe = format!("ocp-s4-native-fixture-{}", Uuid::new_v4());
    let server_pipe = pipe.clone();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = Arc::clone(&calls);
    let (ready_send, ready_recv) = std::sync::mpsc::channel();
    let (accepted_send, accepted_recv) = std::sync::mpsc::channel();
    let server_bound = (lifetime + Duration::from_secs(1)).min(wire::SCHEDULER_VERIFIED_BOUND);
    let server = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let listener = AsyncAgentListener::bind(&server_pipe, Duration::from_secs(2)).unwrap();
            ready_send.send(()).unwrap();
            let accepted = listener.accept_credential("disposable-sec040-native-scheduler-fixture").await.unwrap();
            assert_eq!(accepted.credential_bytes(), b"disposable-not-real-native-cloud-token");
            accepted_send.send(()).unwrap();
            if reject_cloud { drop(accepted); return; }
            tokio::time::sleep(cloud_delay).await;
            // Fake test Cloud only. OS peer and SEC-040 use the real Windows pipe.
            let confirmed = match accepted.confirm_verified().await {
                Ok(confirmed) => confirmed,
                Err(_) if !cloud_delay.is_zero() => return, // client cancelled/timed out
                Err(error) => panic!("fixture verification failed: {error}"),
            };
            let result = confirmed.serve_task_preview(server_bound, |request| {
                observed.fetch_add(1, Ordering::SeqCst);
                let AgentTaskRequest::Scheduler(request) = request else { panic!("purpose crossed"); };
                match request {
                    SchedulerRequest::Enable { .. } => AgentTaskReply::ok(serde_json::json!({"schema":"ocp.agent-scheduler-reply/1","kind":"session","enabled":true})),
                    SchedulerRequest::Disable { .. } => AgentTaskReply::ok(serde_json::json!({"schema":"ocp.agent-scheduler-reply/1","kind":"session","enabled":false})),
                    SchedulerRequest::List { .. } => AgentTaskReply::ok(serde_json::json!({"schema":"ocp.agent-scheduler-reply/1","kind":"page","observedAt":"2026-10-16T00:00:00Z","hostHealth":"ready","jobs":[],"nextCursor":null})),
                    SchedulerRequest::Control { .. } => AgentTaskReply::denied(),
                    _ => panic!("unexpected operation"),
                }
            }, || Ok(())).await;
            if cloud_delay.is_zero() { result.unwrap(); }
        });
    });
    ready_recv.recv_timeout(Duration::from_secs(3)).unwrap();
    let mut agent = NativeAgentCloudProof::new();
    agent.generation = 3;
    agent.stop.store(false, Ordering::Release);
    let id = Uuid::new_v4();
    let mut raw_mailbox = Mailbox::new(3);
    assert!(raw_mailbox.reserve(3, id));
    let mailbox = Arc::new(Mutex::new(raw_mailbox));
    let output = Arc::clone(&mailbox);
    let stop = Arc::clone(&agent.stop);
    let state = Arc::clone(&agent.state);
    let (commands, receiver) = mpsc::channel(1);
    let expires = std::time::Instant::now() + lifetime;
    agent.scheduler = Some(Session {
        commands,
        mailbox,
        expires,
    });
    agent.worker = Some(std::thread::spawn(move || {
        run(
            &pipe,
            &kernel,
            "disposable-sec040-native-scheduler-fixture",
            Zeroizing::new("disposable-not-real-native-cloud-token".into()),
            3,
            id,
            expires,
            receiver,
            &output,
            &stop,
            &state,
        )
    }));
    // Cancellation tests must start at the intended Cloud wait, not race the
    // real OS handshake when other fixtures are running concurrently.
    accepted_recv.recv_timeout(Duration::from_secs(3)).unwrap();
    (agent, server, calls)
}

fn await_result(agent: &mut NativeAgentCloudProof) -> serde_json::Value {
    await_result_within(agent, Duration::from_secs(3))
}

fn await_result_within(agent: &mut NativeAgentCloudProof, bound: Duration) -> serde_json::Value {
    let end = std::time::Instant::now() + bound;
    loop {
        if let Some(raw) = agent.take_scheduler_result(3) {
            return serde_json::from_str(&raw).unwrap();
        }
        assert!(std::time::Instant::now() < end, "no bounded native reply");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn delayed_cloud_six_seconds_enables_then_reads_and_disables_same_pipe() {
    let (mut agent, server, calls) =
        native_fixture_delayed(SESSION_BOUND, false, Duration::from_secs(6));
    let reply = await_result_within(&mut agent, Duration::from_secs(9));
    assert_eq!(
        reply["reply"]["enabled"], true,
        "valid slow proof must reach Enable"
    );
    assert!(agent.scheduler_submit(3, Uuid::new_v4(), r#"{"schema":"ocp.agent-scheduler-command/1","type":"scheduler-list","afterJobId":null,"limit":32}"#));
    assert_eq!(await_result(&mut agent)["reply"]["kind"], "page");
    assert!(agent.scheduler_submit(
        3,
        Uuid::new_v4(),
        r#"{"schema":"ocp.agent-scheduler-command/1","type":"scheduler-disable"}"#
    ));
    assert_eq!(await_result(&mut agent)["reply"]["enabled"], false);
    assert!(agent.revoke());
    server.join().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn delayed_cloud_beyond_ten_seconds_denies_without_scheduler_dispatch() {
    let (mut agent, server, calls) =
        native_fixture_delayed(SESSION_BOUND, false, Duration::from_secs(11));
    let started = std::time::Instant::now();
    assert_eq!(
        await_result_within(&mut agent, Duration::from_secs(12))["status"],
        "unavailable"
    );
    assert!(
        started.elapsed() >= Duration::from_secs(9),
        "must exercise the new wait"
    );
    assert!(agent.revoke());
    server.join().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn delayed_cloud_logout_discards_late_success_without_dispatch() {
    let (mut agent, server, calls) =
        native_fixture_delayed(SESSION_BOUND, false, Duration::from_millis(400));
    std::thread::sleep(Duration::from_millis(80));
    assert!(agent.revoke());
    server.join().unwrap();
    assert!(agent.take_scheduler_result(3).is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn delayed_cloud_cannot_extend_session_or_dispatch_after_expiry() {
    let (mut agent, server, calls) =
        native_fixture_delayed(Duration::from_secs(2), false, Duration::from_secs(3));
    std::thread::sleep(Duration::from_millis(2100));
    assert!(agent.state() != ProofState::Verified);
    assert!(agent.take_scheduler_result(3).is_none());
    assert!(agent.revoke());
    server.join().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn actual_pre_authority_cloud_failure_can_be_cleaned_without_a_spurious_failed_enable() {
    let (mut agent, server, calls) = native_fixture_mode(Duration::from_secs(5), true);
    assert_eq!(await_result(&mut agent)["status"], "unavailable");
    assert!(agent.state() == ProofState::Failed);
    server.join().unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "no Scheduler authority requested"
    );
    assert!(
        agent.revoke(),
        "joining pre-authority rejection must permit a NEW explicitly verified start"
    );
    assert!(agent.worker.is_none());
    assert!(agent.scheduler.is_none());
    assert!(agent.take_scheduler_result(3).is_none());
    assert!(agent.state() == ProofState::Revoked);
}

#[test]
fn a_new_explicit_start_after_cloud_failure_is_not_spent_only_on_cleanup() {
    let (mut agent, server, calls) = native_fixture_mode(Duration::from_secs(5), true);
    assert_eq!(await_result(&mut agent)["status"], "unavailable");
    server.join().unwrap();
    let peer =
        ocp_ipc::host_bootstrap::TrustedBootstrapProcess::from_os_process(std::process::id())
            .unwrap();
    let boot = HostBootstrapPayload::new(
        ocp_ipc::host_bootstrap::BootstrapAudience::RuntimeNativeExtension,
        &format!("ocp-s4-new-explicit-start-{}", Uuid::new_v4()),
        "disposable-sec040-native-scheduler-fixture",
    )
    .unwrap()
    .with_agent_server(&peer);
    assert!(agent
        .start_scheduler(
            &boot,
            Zeroizing::new("disposable-not-real-native-cloud-token".into()),
            3,
            Uuid::new_v4()
        )
        .is_ok());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    // No fake verified state: the NEW pipe has no server, so it must still
    // perform fresh authentication and may only fail or be explicitly stopped.
    assert!(agent.state() != ProofState::Verified);
    assert!(agent.revoke());
}

#[test]
fn panicked_scheduler_worker_cannot_be_rearmed_by_repeated_cleanup() {
    let (mut agent, server, _) = native_fixture(Duration::from_secs(5));
    let _ = await_result(&mut agent);
    agent.stop.store(true, Ordering::Release);
    agent.worker.take().unwrap().join().unwrap();
    server.join().unwrap();
    agent.worker = Some(std::thread::spawn(|| {
        panic!("disposable scheduler panic fixture")
    }));
    assert!(!agent.revoke());
    assert!(!agent.revoke());
}

#[test]
fn uncertain_post_authority_shutdown_stays_failed_across_repeated_cleanup() {
    let (mut agent, server, _) = native_fixture(Duration::from_secs(5));
    let _ = await_result(&mut agent);
    // Contain/join the actual worker, then inject the failed-ACK outcome. This
    // tests the persistent barrier, not a claim that the fixture's ACK failed.
    agent.stop.store(true, Ordering::Release);
    agent.worker.take().unwrap().join().unwrap();
    server.join().unwrap();
    set_state(&agent.state, ProofState::Failed);
    assert!(!agent.revoke());
    assert!(
        !agent.revoke(),
        "second cleanup must not erase uncertain shutdown"
    );
    assert!(agent.state() == ProofState::Failed);
}

#[test]
fn actual_private_pipe_retains_one_session_for_enable_list_disable() {
    let (mut agent, server, calls) = native_fixture(Duration::from_secs(5));
    assert_eq!(await_result(&mut agent)["reply"]["enabled"], true);
    let list = r#"{"schema":"ocp.agent-scheduler-command/1","type":"scheduler-list","afterJobId":null,"limit":32}"#;
    assert!(agent.scheduler_submit(3, Uuid::new_v4(), list));
    assert!(
        !agent.scheduler_submit(3, Uuid::new_v4(), list),
        "one in flight"
    );
    assert_eq!(await_result(&mut agent)["reply"]["kind"], "page");
    assert!(agent.scheduler_submit(
        3,
        Uuid::new_v4(),
        r#"{"schema":"ocp.agent-scheduler-command/1","type":"scheduler-disable"}"#
    ));
    assert_eq!(await_result(&mut agent)["reply"]["enabled"], false);
    assert!(agent.revoke());
    server.join().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn actual_private_pipe_logout_joins_and_discards_unconsumed_reply() {
    let (mut agent, server, calls) = native_fixture(Duration::from_secs(5));
    let _ = await_result(&mut agent);
    assert!(agent.revoke());
    assert!(agent.take_scheduler_result(3).is_none());
    server.join().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1, "no timer commands");
}

#[test]
fn actual_private_pipe_denied_control_is_not_retried_or_a_fake_session_failure() {
    let (mut agent, server, calls) = native_fixture(Duration::from_secs(5));
    let _ = await_result(&mut agent);
    assert!(agent.scheduler_submit(3, Uuid::new_v4(), r#"{"schema":"ocp.agent-scheduler-command/1","type":"scheduler-control","jobId":"0199f000-0000-7000-8000-000000000001","command":"pause","expectedRevision":"0","idempotencyKey":"explicit-stale-control"}"#));
    assert_eq!(await_result(&mut agent)["status"], "denied");
    assert!(agent.state() == ProofState::Verified);
    assert_eq!(calls.load(Ordering::SeqCst), 2, "no mutation retry");
    assert!(agent.scheduler_submit(3, Uuid::new_v4(), r#"{"schema":"ocp.agent-scheduler-command/1","type":"scheduler-list","afterJobId":null,"limit":32}"#));
    assert_eq!(await_result(&mut agent)["reply"]["kind"], "page");
    assert!(agent.revoke());
    server.join().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn actual_private_pipe_expiry_revokes_without_reconnect_or_cached_success() {
    let (mut agent, server, calls) = native_fixture(Duration::from_millis(300));
    let _ = await_result(&mut agent);
    std::thread::sleep(Duration::from_millis(350));
    assert!(agent.state() != ProofState::Verified);
    assert!(agent.take_scheduler_result(3).is_none());
    assert!(!agent.scheduler_submit(
        3,
        Uuid::new_v4(),
        r#"{"schema":"ocp.agent-scheduler-command/1","type":"scheduler-disable"}"#
    ));
    assert!(agent.revoke());
    server.join().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
