//! Sprint 1.1G: real Windows named-pipe peer PID and Windows process-token
//! SID read via safe interprocess + sysinfo, ONLY after SEC-040 authentication.
//! This still requires authorized OCP-profile binding and PID-reuse audit.
#![cfg(all(windows, feature = "agent-peer-windows"))]

use ocp_ipc::transport::{connect_authenticated, Listener};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn unique_pipe(tag: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("ocp-agent-peer-{tag}-{}-{nanos}", std::process::id())
}

#[test]
fn s11g_real_named_pipe_pid_matches_authenticating_client() {
    let pipe = unique_pipe("success");
    let listener = Listener::bind(&pipe).expect("bind disposable named pipe");
    let server = thread::spawn(move || {
        let (_conn, evidence) = listener
            .accept_authenticated_agent_peer("private-fixture-token")
            .expect("valid SEC-040 then Windows PID");
        evidence
    });
    thread::sleep(Duration::from_millis(30));
    let client = connect_authenticated(&pipe, "private-fixture-token").expect("connect");
    let evidence = server.join().expect("server joined");
    assert!(evidence.os_user_sid().starts_with("S-1-"));
    assert!(evidence.process_start_time() > 0);
    assert_eq!(
        evidence.process_id(),
        std::process::id(),
        "peer PID must come from OS, not request JSON"
    );
    drop(client);
}

#[test]
fn s11k_agent_private_pipe_accepts_os_peer_after_sec040() {
    let pipe = unique_pipe("private");
    let listener = Listener::bind_agent_private(&pipe).expect("create current-user-only pipe");
    let server =
        thread::spawn(move || listener.accept_authenticated_agent_peer("agent-only-token"));
    thread::sleep(Duration::from_millis(30));
    let client = connect_authenticated(&pipe, "agent-only-token").expect("same OS user");
    let (_server_connection, evidence) = server.join().unwrap().unwrap();
    assert_eq!(evidence.process_id(), std::process::id());
    assert!(evidence.os_user_sid().starts_with("S-1-"));
    drop(client);
}

#[test]
fn s11k_private_pipe_rejects_bad_sec040_before_identity_proof() {
    let pipe = unique_pipe("private-reject");
    let listener = Listener::bind_agent_private(&pipe).expect("private pipe");
    let server = thread::spawn(move || listener.accept_authenticated_agent_peer("secret-expected"));
    thread::sleep(Duration::from_millis(30));
    assert!(connect_authenticated(&pipe, "wrong-token").is_err());
    assert!(server.join().unwrap().is_err());
}

#[test]
fn s11g_wrong_token_cannot_obtain_agent_peer_evidence() {
    let pipe = unique_pipe("badtoken");
    let listener = Listener::bind(&pipe).expect("bind disposable named pipe");
    let server = thread::spawn(move || listener.accept_authenticated_agent_peer("correct-secret"));
    thread::sleep(Duration::from_millis(30));
    assert!(connect_authenticated(&pipe, "wrong-secret").is_err());
    assert!(
        server.join().unwrap().is_err(),
        "no peer evidence after failed SEC-040"
    );
}
