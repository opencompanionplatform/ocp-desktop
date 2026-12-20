//! S1.1L Windows physical private-pipe deadline and cancellation tests.
//! Disposable named pipes, fake SEC-040 tokens and credentials only.
#![cfg(all(windows, feature = "agent-peer-async"))]

use ocp_ipc::{
    agent_async::AsyncAgentListener,
    transport::{connect, connect_authenticated},
    write_frame,
};
use std::{
    io::{ErrorKind, Write},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const HANDSHAKE: &str = "s11l-disposable-sec040-credential-token-12345";
const FAKE_BEARER: &[u8] = b"s11l-disposable-cloud-bearer-token-12345";

fn trusted_test_kernel() -> ocp_ipc::agent_async::TrustedKernelProcess {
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
    ocp_ipc::agent_async::TrustedKernelProcess::from_host_launch(pid, process.start_time(), &sid)
        .unwrap()
}

fn name(tag: &str) -> String {
    format!("ocp-agent-async-{tag}-{}", Uuid::new_v4())
}

// Opt-in preview transport: REAL Windows private named pipe, disposable
// SEC-040 proof and fake Cloud decision supplied by this *test* only.
// This does NOT claim live network /v1/me or real account authentication.
#[cfg(feature = "agent-task-preview")]
#[tokio::test(flavor = "current_thread")]
async fn s1_preview_task_private_pipe_roundtrip_then_revoke_receipt() {
    use ocp_ipc::agent_async::begin_pending_agent_session;
    use ocp_ipc::agent_task_wire::{AgentTaskReply, AgentTaskRequest};
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    };
    let pipe = name("s1-preview-task");
    let server = AsyncAgentListener::bind(&pipe, Duration::from_secs(2)).unwrap();
    let kernel = trusted_test_kernel();
    let calls = Arc::new(AtomicUsize::new(0));
    let revoked = Arc::new(AtomicBool::new(false));
    let observed = Arc::clone(&calls);
    let revoke_flag = Arc::clone(&revoked);
    let client = async {
        let pending = begin_pending_agent_session(
            &pipe,
            &kernel,
            HANDSHAKE,
            FAKE_BEARER,
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        let mut active = pending
            .await_cloud_verified(Duration::from_secs(2))
            .await
            .unwrap();
        let request = AgentTaskRequest::Create {
            goal: "user-directed test task".into(),
            idempotency_key: "test1".into(),
        };
        let reply = active
            .preview_task(&request, Duration::from_secs(2))
            .await
            .unwrap();
        assert!(reply.ok);
        assert_eq!(reply.payload.unwrap()["fixture"], "bounded");
        active
            .revoke_and_wait(Duration::from_secs(2))
            .await
            .unwrap();
    };
    let receiver = async {
        let accepted = server.accept_credential(HANDSHAKE).await.unwrap();
        assert_eq!(accepted.credential_bytes(), FAKE_BEARER);
        // Only the fake test authorizes V; the real Kernel calls HTTPS /v1/me.
        let confirmed = accepted.confirm_verified().await.unwrap();
        confirmed
            .serve_task_preview(
                Duration::from_secs(4),
                |request| {
                    assert!(matches!(request, AgentTaskRequest::Create { .. }));
                    observed.fetch_add(1, Ordering::SeqCst);
                    AgentTaskReply::ok(serde_json::json!({"fixture":"bounded"}))
                },
                || {
                    assert_eq!(observed.load(Ordering::SeqCst), 1);
                    revoke_flag.store(true, Ordering::SeqCst);
                    Ok(())
                },
            )
            .await
            .unwrap();
    };
    let ((), ()) = tokio::join!(client, receiver);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(
        revoked.load(Ordering::SeqCst),
        "A is returned AFTER the revoke callback"
    );
}

#[cfg(feature = "agent-task-preview")]
#[tokio::test(flavor = "current_thread")]
async fn s1_preview_malformed_owner_payload_denied_before_task_callback() {
    use ocp_ipc::{transport::connect_authenticated, write_frame};
    use std::io::Read;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let pipe = name("s1-preview-forged");
    let server = AsyncAgentListener::bind(&pipe, Duration::from_secs(2)).unwrap();
    let p = pipe.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&calls);
    let client = thread::spawn(move || {
        let mut socket = connect_authenticated(&p, HANDSHAKE).unwrap();
        write_frame(&mut socket, FAKE_BEARER).unwrap();
        let mut flag = [0u8; 1];
        socket.read_exact(&mut flag).unwrap();
        assert_eq!(flag[0], b'V');
        socket.write_all(b"T").unwrap();
        write_frame(
            &mut socket,
            br#"{"type":"create","goal":"bad","idempotencyKey":"k","ownerProfileId":"attacker"}"#,
        )
        .unwrap();
    });
    let accepted = server.accept_credential(HANDSHAKE).await.unwrap();
    let confirmed = accepted.confirm_verified().await.unwrap();
    let error = confirmed
        .serve_task_preview(
            Duration::from_secs(2),
            |_| {
                observed.fetch_add(1, Ordering::SeqCst);
                ocp_ipc::agent_task_wire::AgentTaskReply::denied()
            },
            || Ok(()),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    client.join().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn s11l_os_authenticated_async_pipe_accepts_valid_handoff() {
    let pipe = name("good");
    let server = AsyncAgentListener::bind(&pipe, Duration::from_secs(2)).unwrap();
    let p = pipe.clone();
    let client = thread::spawn(move || {
        let mut stream = connect_authenticated(&p, HANDSHAKE).unwrap();
        write_frame(&mut stream, FAKE_BEARER).unwrap();
        thread::sleep(Duration::from_millis(20));
    });
    let accepted = server.accept_credential(HANDSHAKE).await.unwrap();
    assert_eq!(accepted.peer().process_id(), std::process::id());
    assert!(accepted.peer().os_user_sid().starts_with("S-1-"));
    assert_eq!(accepted.credential_bytes(), FAKE_BEARER);
    client.join().unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn s11l_accept_without_client_expires_without_spawning_worker() {
    let pipe = name("nobody");
    let server = AsyncAgentListener::bind(&pipe, Duration::from_millis(90)).unwrap();
    let start = Instant::now();
    let result = server.accept_credential(HANDSHAKE).await;
    assert!(matches!(result, Err(e) if e.kind() == ErrorKind::TimedOut));
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[tokio::test(flavor = "current_thread")]
async fn s11l_idle_client_is_timed_out_then_new_client_can_authenticate() {
    let pipe = name("silent");
    let server = AsyncAgentListener::bind(&pipe, Duration::from_millis(125)).unwrap();
    let p = pipe.clone();
    let stalled = thread::spawn(move || {
        let _client = connect(&p).unwrap();
        thread::sleep(Duration::from_millis(260));
    });
    let err = server.accept_credential(HANDSHAKE).await.err().unwrap();
    assert_eq!(err.kind(), ErrorKind::TimedOut);
    stalled.join().unwrap();
    let p = pipe.clone();
    let good = thread::spawn(move || {
        let mut stream = connect_authenticated(&p, HANDSHAKE).unwrap();
        write_frame(&mut stream, FAKE_BEARER).unwrap();
    });
    let accepted = server.accept_credential(HANDSHAKE).await.unwrap();
    assert_eq!(accepted.credential_bytes(), FAKE_BEARER);
    good.join().unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn s11l_truncated_secret_frame_is_cancelled_at_deadline() {
    let pipe = name("truncated");
    let server = AsyncAgentListener::bind(&pipe, Duration::from_millis(140)).unwrap();
    let p = pipe.clone();
    let client = thread::spawn(move || {
        let mut stream = connect_authenticated(&p, HANDSHAKE).unwrap();
        stream.write_all(&45u32.to_be_bytes()).unwrap();
        stream.write_all(b"partial").unwrap();
        thread::sleep(Duration::from_millis(270));
    });
    let start = Instant::now();
    let error = server.accept_credential(HANDSHAKE).await.err().unwrap();
    assert_eq!(error.kind(), ErrorKind::TimedOut);
    assert!(start.elapsed() < Duration::from_millis(400));
    client.join().unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn s11l_oversized_and_malformed_credential_are_rejected() {
    let pipe = name("overlarge");
    let server = AsyncAgentListener::bind(&pipe, Duration::from_secs(2)).unwrap();
    let p = pipe.clone();
    let client = thread::spawn(move || {
        let mut stream = connect_authenticated(&p, HANDSHAKE).unwrap();
        stream.write_all(&16385u32.to_be_bytes()).unwrap();
    });
    let err = server.accept_credential(HANDSHAKE).await.err().unwrap();
    assert_eq!(err.kind(), ErrorKind::PermissionDenied);
    client.join().unwrap();

    let pipe = name("invalid");
    let server = AsyncAgentListener::bind(&pipe, Duration::from_secs(2)).unwrap();
    let p = pipe.clone();
    let client = thread::spawn(move || {
        let mut stream = connect_authenticated(&p, HANDSHAKE).unwrap();
        write_frame(&mut stream, b"malformed secret with spaces").unwrap();
    });
    assert_eq!(
        server
            .accept_credential(HANDSHAKE)
            .await
            .err()
            .unwrap()
            .kind(),
        ErrorKind::PermissionDenied
    );
    client.join().unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn s11l_wrong_sec040_and_partial_hello_fail_closed() {
    let pipe = name("badtoken");
    let server = AsyncAgentListener::bind(&pipe, Duration::from_secs(2)).unwrap();
    let p = pipe.clone();
    let client = thread::spawn(move || {
        // Send a deliberately invalid Hello without waiting for an ACK.
        // A denied server is permitted to close without an application reply.
        let mut stream = connect(&p).unwrap();
        let hello = serde_json::json!({
            "protocol": ocp_ipc::PROTOCOL,
            "version": ocp_ipc::PROTOCOL_VERSION,
            "token": "wrong-long-sec040-key-12345678"
        });
        write_frame(&mut stream, &serde_json::to_vec(&hello).unwrap()).unwrap();
    });
    assert_eq!(
        server
            .accept_credential(HANDSHAKE)
            .await
            .err()
            .unwrap()
            .kind(),
        ErrorKind::PermissionDenied
    );
    client.join().unwrap();

    let pipe = name("partial-hello");
    let server = AsyncAgentListener::bind(&pipe, Duration::from_millis(130)).unwrap();
    let p = pipe.clone();
    let client = thread::spawn(move || {
        let mut stream = connect(&p).unwrap();
        stream.write_all(&500u32.to_be_bytes()).unwrap();
        stream.write_all(b"{").unwrap();
        thread::sleep(Duration::from_millis(240));
    });
    assert_eq!(
        server
            .accept_credential(HANDSHAKE)
            .await
            .err()
            .unwrap()
            .kind(),
        ErrorKind::TimedOut
    );
    client.join().unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn s11l_caller_cancellation_drops_pending_read_and_listener_recovers() {
    let pipe = name("cancel");
    let server = AsyncAgentListener::bind(&pipe, Duration::from_secs(2)).unwrap();
    let p = pipe.clone();
    let idle = thread::spawn(move || {
        let _client = connect(&p).unwrap();
        thread::sleep(Duration::from_millis(220));
    });
    // Explicit caller cancellation happens *before* the listener's own
    // longer deadline, so no worker task may remain attached to the pipe.
    let cancelled = tokio::time::timeout(
        Duration::from_millis(70),
        server.accept_credential(HANDSHAKE),
    )
    .await;
    assert!(
        cancelled.is_err(),
        "caller must be able to cancel stalled read"
    );
    idle.join().unwrap();
    let p = pipe.clone();
    let good = thread::spawn(move || {
        let mut client = connect_authenticated(&p, HANDSHAKE).unwrap();
        write_frame(&mut client, FAKE_BEARER).unwrap();
    });
    // Cancellation can leave one accepted-but-abandoned Windows pipe
    // instance queued after the idle client closes. It MUST be denied, not
    // promoted to the new authenticated session. Consume at most two such
    // stale denials before requiring the fresh SEC-040 handoff to succeed.
    let mut stale_denials = 0;
    let accepted = loop {
        match server.accept_credential(HANDSHAKE).await {
            Ok(accepted) => break accepted,
            Err(err) if err.kind() == ErrorKind::PermissionDenied && stale_denials < 2 => {
                stale_denials += 1;
            }
            Err(err) => panic!("fresh authenticated client was not accepted: {err}"),
        }
    };
    assert_eq!(accepted.credential_bytes(), FAKE_BEARER);
    good.join().unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn s11m_runtime_client_one_shot_real_os_peer_and_bounded_credential() {
    use ocp_ipc::agent_async::send_one_time_credential;
    let pipe = name("runtime-handoff");
    let server = AsyncAgentListener::bind(&pipe, Duration::from_secs(2)).unwrap();
    let server_task = async { server.accept_credential(HANDSHAKE).await };
    let trusted = trusted_test_kernel();
    let sender = send_one_time_credential(
        &pipe,
        &trusted,
        HANDSHAKE,
        FAKE_BEARER,
        Duration::from_secs(2),
    );
    let (sent, received) = tokio::join!(sender, server_task);
    assert!(
        sent.is_ok(),
        "sender completed protected private-pipe handoff"
    );
    let accepted = received.unwrap();
    assert_eq!(accepted.peer().process_id(), std::process::id());
    assert!(accepted.peer().os_user_sid().starts_with("S-1-"));
    assert_eq!(accepted.credential_bytes(), FAKE_BEARER);
}

#[tokio::test(flavor = "current_thread")]
async fn s11m_pending_transport_roundtrip_has_explicit_revoke_receipt() {
    use ocp_ipc::agent_async::begin_pending_agent_session;
    let pipe = name("pending-revoke");
    let server = AsyncAgentListener::bind(&pipe, Duration::from_secs(2)).unwrap();
    let kernel = trusted_test_kernel();
    let client = async {
        let pending = begin_pending_agent_session(
            &pipe,
            &kernel,
            HANDSHAKE,
            FAKE_BEARER,
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        pending.revoke_transport(Duration::from_secs(2)).await
    };
    let receiver = async {
        let accepted = server.accept_credential(HANDSHAKE).await.unwrap();
        assert_eq!(accepted.credential_bytes(), FAKE_BEARER);
        accepted
            .acknowledge_transport_revocation(Duration::from_secs(2))
            .await
    };
    let (sent, observed) = tokio::join!(client, receiver);
    assert!(
        sent.is_ok(),
        "Runtime must receive revocation transport receipt"
    );
    assert!(
        observed.is_ok(),
        "Kernel must observe the real revoke frame"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn s11m_pending_transport_drop_without_revoke_fails_closed() {
    use ocp_ipc::agent_async::begin_pending_agent_session;
    let pipe = name("pending-drop");
    let server = AsyncAgentListener::bind(&pipe, Duration::from_secs(2)).unwrap();
    let kernel = trusted_test_kernel();
    let client = async {
        let pending = begin_pending_agent_session(
            &pipe,
            &kernel,
            HANDSHAKE,
            FAKE_BEARER,
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        drop(pending);
    };
    let receiver = async {
        let accepted = server.accept_credential(HANDSHAKE).await.unwrap();
        accepted
            .acknowledge_transport_revocation(Duration::from_secs(2))
            .await
    };
    let (_, observed) = tokio::join!(client, receiver);
    assert!(
        matches!(observed, Err(err) if err.kind() == ErrorKind::PermissionDenied),
        "Unexpected EOF must never be mistaken for revocation acknowledgement"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn s11m_pending_transport_unknown_control_byte_rejected() {
    let pipe = name("pending-invalid-command");
    let server = AsyncAgentListener::bind(&pipe, Duration::from_secs(2)).unwrap();
    let remote_pipe = pipe.clone();
    let client = thread::spawn(move || {
        let mut stream = connect_authenticated(&remote_pipe, HANDSHAKE).unwrap();
        write_frame(&mut stream, FAKE_BEARER).unwrap();
        stream.write_all(b"X").unwrap();
    });
    let accepted = server.accept_credential(HANDSHAKE).await.unwrap();
    let result = accepted
        .acknowledge_transport_revocation(Duration::from_secs(2))
        .await;
    assert!(matches!(result, Err(e) if e.kind() == ErrorKind::PermissionDenied));
    client.join().unwrap();
}

fn runtime_pin_for_test(
    pid_override: Option<u32>,
    start_shift: u64,
    sid_override: Option<&str>,
) -> ocp_ipc::agent_async::TrustedRuntimeProcess {
    use ocp_ipc::agent_async::TrustedRuntimeProcess;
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
    TrustedRuntimeProcess::from_host_launch(
        pid_override.unwrap_or(pid),
        process.start_time() + start_shift,
        sid_override.unwrap_or(&sid),
    )
    .unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn s11n_strict_runtime_process_pin_accepts_exact_os_peer() {
    use ocp_ipc::agent_async::begin_pending_agent_session;
    let pipe = name("strict-runtime-accepted");
    let server = AsyncAgentListener::bind(&pipe, Duration::from_secs(2)).unwrap();
    let trusted = trusted_test_kernel();
    let pinned = runtime_pin_for_test(None, 0, None);
    let client = begin_pending_agent_session(
        &pipe,
        &trusted,
        HANDSHAKE,
        FAKE_BEARER,
        Duration::from_secs(2),
    );
    let receiver = server.accept_credential_for_runtime(HANDSHAKE, &pinned);
    let (client, accepted) = tokio::join!(client, receiver);
    let _session = client.unwrap();
    assert_eq!(accepted.unwrap().credential_bytes(), FAKE_BEARER);
}

#[tokio::test(flavor = "current_thread")]
async fn s11n_strict_runtime_pin_denies_wrong_pid_start_and_sid_before_ack() {
    use ocp_ipc::agent_async::begin_pending_agent_session;
    for (tag, expected) in [
        ("wrong-pid", runtime_pin_for_test(Some(u32::MAX), 0, None)),
        ("wrong-start", runtime_pin_for_test(None, 1, None)),
        ("wrong-sid", runtime_pin_for_test(None, 0, Some("S-1-5-18"))),
    ] {
        let pipe = name(tag);
        let server = AsyncAgentListener::bind(&pipe, Duration::from_secs(1)).unwrap();
        let kernel = trusted_test_kernel();
        let sender = begin_pending_agent_session(
            &pipe,
            &kernel,
            HANDSHAKE,
            FAKE_BEARER,
            Duration::from_secs(1),
        );
        let receiver = server.accept_credential_for_runtime(HANDSHAKE, &expected);
        let (sent, rejected) = tokio::join!(sender, receiver);
        assert!(sent.is_err(), "Host mismatch must deny HelloAck: {tag}");
        assert!(
            matches!(rejected, Err(ref error) if error.kind() == ErrorKind::PermissionDenied),
            "Host mismatch must fail closed: {tag}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn s11m_cloud_verification_is_required_before_verified_session() {
    use ocp_ipc::agent_async::begin_pending_agent_session;
    let pipe = name("cloud-rejected");
    let server = AsyncAgentListener::bind(&pipe, Duration::from_secs(2)).unwrap();
    let kernel = trusted_test_kernel();
    let client = async {
        let session = begin_pending_agent_session(
            &pipe,
            &kernel,
            HANDSHAKE,
            FAKE_BEARER,
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        session.await_cloud_verified(Duration::from_secs(2)).await
    };
    let deny = async {
        let accepted = server.accept_credential(HANDSHAKE).await.unwrap();
        assert_eq!(accepted.credential_bytes(), FAKE_BEARER);
        // No Cloud /v1/me proof; drop instead of a positive V response.
        drop(accepted);
    };
    let (client, _) = tokio::join!(client, deny);
    assert!(
        matches!(client, Err(ref e) if e.kind() == ErrorKind::PermissionDenied),
        "bare SEC-040 or credential delivery must not authorize"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn s11m_kernel_revoke_removes_lease_before_receipt() {
    use ocp_ipc::agent_async::begin_pending_agent_session;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    let pipe = name("verified-revocation");
    let listener = AsyncAgentListener::bind(&pipe, Duration::from_secs(2)).unwrap();
    let kernel = trusted_test_kernel();
    let still_authorized = Arc::new(AtomicBool::new(false));
    let observed = Arc::clone(&still_authorized);
    let client = async {
        let pending = begin_pending_agent_session(
            &pipe,
            &kernel,
            HANDSHAKE,
            FAKE_BEARER,
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        let verified = pending
            .await_cloud_verified(Duration::from_secs(2))
            .await
            .unwrap();
        let result = verified.revoke_and_wait(Duration::from_secs(2)).await;
        assert!(
            !observed.load(Ordering::SeqCst),
            "once ACK arrives the local lease must be invalid"
        );
        result
    };
    let live = Arc::clone(&still_authorized);
    let receiver = async {
        let accepted = listener.accept_credential(HANDSHAKE).await.unwrap();
        // Synthetic fixture represents an external verified HTTP result.
        live.store(true, Ordering::SeqCst);
        let confirmed = accepted.confirm_verified().await.unwrap();
        confirmed
            .revoke_before_ack(Duration::from_secs(2), move || {
                live.store(false, Ordering::SeqCst);
                Ok(())
            })
            .await
    };
    let (closed, receipt) = tokio::join!(client, receiver);
    assert!(closed.is_ok());
    assert!(receipt.is_ok());
}

#[tokio::test(flavor = "current_thread")]
async fn s11m_failed_kernel_revocation_never_sends_ack() {
    use ocp_ipc::agent_async::begin_pending_agent_session;
    let pipe = name("deny-revocation");
    let listener = AsyncAgentListener::bind(&pipe, Duration::from_secs(2)).unwrap();
    let kernel = trusted_test_kernel();
    let client = async {
        let pending = begin_pending_agent_session(
            &pipe,
            &kernel,
            HANDSHAKE,
            FAKE_BEARER,
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        let verified = pending
            .await_cloud_verified(Duration::from_secs(2))
            .await
            .unwrap();
        verified.revoke_and_wait(Duration::from_secs(2)).await
    };
    let receiver = async {
        let accepted = listener.accept_credential(HANDSHAKE).await.unwrap();
        let confirmed = accepted.confirm_verified().await.unwrap();
        confirmed
            .revoke_before_ack(Duration::from_secs(2), || {
                Err(std::io::Error::new(
                    ErrorKind::PermissionDenied,
                    "no revoke",
                ))
            })
            .await
    };
    let (client, kernel) = tokio::join!(client, receiver);
    assert!(
        client.is_err(),
        "client must not see a false revoke receipt"
    );
    assert!(
        kernel.is_err(),
        "Kernel failed revocation barrier must deny"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn s11m_sender_rejects_bad_secret_and_no_listener_without_leaking() {
    use ocp_ipc::agent_async::send_one_time_credential;
    let pipe = name("no-listener");
    let bad = send_one_time_credential(
        &pipe,
        &trusted_test_kernel(),
        HANDSHAKE,
        b"bad bearer has spaces",
        Duration::from_millis(200),
    )
    .await;
    assert!(
        bad.is_err(),
        "bad credential must fail before opening a pipe"
    );

    let missing = send_one_time_credential(
        &pipe,
        &trusted_test_kernel(),
        HANDSHAKE,
        FAKE_BEARER,
        Duration::from_millis(200),
    )
    .await;
    assert!(missing.is_err(), "never fall back to legacy Runtime IPC");
}

#[tokio::test(flavor = "current_thread")]
async fn s11m_sender_wrong_sec040_denied_even_with_valid_cloud_token() {
    use ocp_ipc::agent_async::send_one_time_credential;
    let pipe = name("bad-sec040");
    let server = AsyncAgentListener::bind(&pipe, Duration::from_millis(400)).unwrap();
    let trusted = trusted_test_kernel();
    let sender = send_one_time_credential(
        &pipe,
        &trusted,
        "s11m-incorrect-credential-value",
        FAKE_BEARER,
        Duration::from_millis(400),
    );
    let (client_result, server_result) =
        tokio::join!(sender, async { server.accept_credential(HANDSHAKE).await });
    assert!(
        client_result.is_err(),
        "server must not issue HelloAck to rejected sender"
    );
    assert_eq!(
        server_result.err().unwrap().kind(),
        ErrorKind::PermissionDenied
    );
}

#[tokio::test(flavor = "current_thread")]
async fn s11m_sender_rejects_untrusted_server_pid_before_hello_or_bearer() {
    use ocp_ipc::agent_async::send_one_time_credential;
    let pipe = name("spoofed-server");
    let server = AsyncAgentListener::bind(&pipe, Duration::from_millis(250)).unwrap();
    let wrong =
        ocp_ipc::agent_async::TrustedKernelProcess::from_host_launch(u32::MAX, 1, "S-1-5-18")
            .unwrap();
    let sender = send_one_time_credential(
        &pipe,
        &wrong,
        HANDSHAKE,
        FAKE_BEARER,
        Duration::from_millis(250),
    );
    let (result, server_result) =
        tokio::join!(sender, async { server.accept_credential(HANDSHAKE).await });
    assert!(
        matches!(result, Err(e) if e.kind() == ErrorKind::PermissionDenied),
        "never disclose SEC-040 or Cloud bearer to wrong server process"
    );
    assert!(
        server_result.is_err(),
        "no Hello / token should reach server"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn s11m_sender_rejects_wrong_process_start_or_windows_sid_before_secrets() {
    use ocp_ipc::agent_async::{send_one_time_credential, TrustedKernelProcess};
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let pid = std::process::id();
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[Pid::from_u32(pid)]),
        true,
        ProcessRefreshKind::everything(),
    );
    let actual = system.process(Pid::from_u32(pid)).unwrap();
    let start = actual.start_time();
    let sid = std::ops::Deref::deref(actual.user_id().unwrap()).to_string();
    for forged in [
        TrustedKernelProcess::from_host_launch(pid, start + 1, &sid).unwrap(),
        TrustedKernelProcess::from_host_launch(pid, start, "S-1-5-18").unwrap(),
    ] {
        let pipe = name("wrong-host-proof");
        let server = AsyncAgentListener::bind(&pipe, Duration::from_millis(180)).unwrap();
        let (sent, received) = tokio::join!(
            send_one_time_credential(
                &pipe,
                &forged,
                HANDSHAKE,
                FAKE_BEARER,
                Duration::from_millis(180)
            ),
            async { server.accept_credential(HANDSHAKE).await }
        );
        assert!(matches!(sent, Err(e) if e.kind() == ErrorKind::PermissionDenied));
        assert!(
            received.is_err(),
            "the server must never receive SEC-040 or bearer data"
        );
    }
}

#[test]
fn s11l_rejects_missing_or_excessive_deadline() {
    assert!(AsyncAgentListener::bind(&name("zero"), Duration::ZERO).is_err());
    assert!(AsyncAgentListener::bind(&name("long"), Duration::from_secs(10)).is_err());
}
