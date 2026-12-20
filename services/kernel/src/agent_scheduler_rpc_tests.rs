use super::*;
use crate::agent_task_lease::VerifiedTaskLease;
use ocp_agent_task_store::{EncryptedTaskStore, InMemoryTaskKeyStore, TaskKey, TaskKeyStore};
use ocp_ipc::{agent_scheduler_wire::parse_reply, agent_task_wire::parse_task};
use std::{sync::Arc, time::Duration};
const OWNER: &str = "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10";
const SID: &str = "S-1-5-21-800";
const SCHEMA: &str = "ocp.agent-scheduler-command/1";
struct Fixture {
    service: PreviewTaskExecutor,
    lease: Arc<VerifiedTaskLease>,
    keys: InMemoryTaskKeyStore,
    dir: tempfile::TempDir,
}
impl Fixture {
    fn new() -> Self {
        Self::with_sid(SID)
    }
    fn with_sid(sid: &str) -> Self {
        Self::with_sid_and_lifetime(sid, Duration::from_secs(15))
    }
    fn with_sid_and_lifetime(sid: &str, lifetime: Duration) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let profile = format!("ocp-cloud-{OWNER}");
        let key = TaskKey::from_hex(&"ab".repeat(32)).unwrap();
        drop(
            EncryptedTaskStore::open_encrypted(&dir.path().join("task.db"), &profile, &key)
                .unwrap(),
        );
        let mut keys = InMemoryTaskKeyStore::new();
        keys.store(&profile, &key).unwrap();
        let epoch = Uuid::new_v4();
        let lease =
            VerifiedTaskLease::after_cloud_verification(OWNER, sid, epoch, lifetime).unwrap();
        let mut service = PreviewTaskExecutor::from_verified(PreviewIdentity {
            lease: lease.clone(),
            owner: OWNER.into(),
            sid: sid.into(),
            epoch,
        })
        .unwrap();
        service.dispatcher = Some(
            KernelLeasedTaskDispatcher::open_verified(
                lease.clone(),
                OWNER,
                sid,
                epoch,
                &dir.path().join("task.db"),
                &mut keys,
            )
            .unwrap(),
        );
        Self {
            service,
            lease,
            keys,
            dir,
        }
    }
    fn raw(&self) -> rusqlite::Connection {
        let raw = rusqlite::Connection::open(self.dir.path().join("task.db")).unwrap();
        raw.execute_batch(&format!("PRAGMA key=\"x'{}'\";", "ab".repeat(32)))
            .unwrap();
        raw
    }
    fn reopen(&mut self) -> PreviewTaskExecutor {
        let epoch = Uuid::new_v4();
        let lease =
            VerifiedTaskLease::after_cloud_verification(OWNER, SID, epoch, Duration::from_secs(15))
                .unwrap();
        let mut service = PreviewTaskExecutor::from_verified(PreviewIdentity {
            lease: lease.clone(),
            owner: OWNER.into(),
            sid: SID.into(),
            epoch,
        })
        .unwrap();
        service.dispatcher = Some(
            KernelLeasedTaskDispatcher::open_verified(
                lease,
                OWNER,
                SID,
                epoch,
                &self.dir.path().join("task.db"),
                &mut self.keys,
            )
            .unwrap(),
        );
        service
    }
}
fn req(value: Value) -> AgentTaskRequest {
    parse_task(&serde_json::to_vec(&value).unwrap()).unwrap()
}
fn command(kind: &str) -> Value {
    json!({"schema":SCHEMA,"type":kind})
}
fn call(service: &mut PreviewTaskExecutor, value: Value) -> Value {
    let parsed = req(value);
    let AgentTaskRequest::Scheduler(request) = &parsed else {
        panic!("not a Scheduler fixture");
    };
    let request = request.clone();
    let reply = service.process(parsed);
    assert!(reply.ok, "handler denied");
    let payload = reply.payload.unwrap();
    let decoded = parse_reply(&serde_json::to_vec(&payload).unwrap()).unwrap();
    ocp_ipc::agent_scheduler_wire::validate_reply_for(&request, &decoded).unwrap();
    payload
}
fn list() -> Value {
    json!({"schema":SCHEMA,"type":"scheduler-list","afterJobId":null,"limit":32})
}
fn create() -> Value {
    json!({"schema":SCHEMA,"type":"scheduler-reference-create","dueAt":"2099-01-01T00:00:00Z","idempotencyKey":"fixed"})
}

#[test]
fn cs_schrpc_001_constructor_and_reads_before_enable_are_inert() {
    let mut f = Fixture::new();
    assert!(!f.service.process(req(list())).ok);
    assert!(f.raw().prepare("SELECT * FROM agent_schedule").is_err());
    assert!(!f.dir.path().join("task.db.scheduler.lock").exists());
    call(&mut f.service, command("scheduler-enable"));
    assert!(f.dir.path().join("task.db.scheduler.lock").exists());
    assert!(call(&mut f.service, list())["jobs"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(
        call(&mut f.service, command("scheduler-disable"))["enabled"],
        false
    );
}

#[test]
fn cs_schrpc_002_explicit_create_control_redacted_state_and_original_receipt() {
    let mut f = Fixture::new();
    call(&mut f.service, command("scheduler-enable"));
    let receipt = call(&mut f.service, create());
    let id = receipt["receipt"]["jobId"].as_str().unwrap().to_string();
    assert_eq!(receipt["receipt"]["revision"], "0");
    assert!(
        !f.service.process(req(command("scheduler-enable"))).ok,
        "no duplicate recovery"
    );
    let state = call(
        &mut f.service,
        json!({"schema":SCHEMA,"type":"scheduler-inspect","jobId":id}),
    );
    assert_eq!(state["observation"]["job"]["totalSteps"], 120);
    let pause = json!({"schema":SCHEMA,"type":"scheduler-control","jobId":id,"command":"pause","expectedRevision":"0","idempotencyKey":"pause"});
    assert_eq!(call(&mut f.service, pause)["receipt"]["revision"], "1");
    assert_eq!(
        call(&mut f.service, create()),
        receipt,
        "replay is original receipt"
    );
    let page = call(&mut f.service, list());
    assert_eq!(page["jobs"][0]["job"]["state"], "paused");
    assert_eq!(page["jobs"][0]["job"]["revision"], "1");
    let json = page.to_string();
    for secret in [
        OWNER,
        SID,
        "goal",
        "ownerProfileId",
        "workRef",
        "attemptId",
        "resultRef",
    ] {
        assert!(!json.contains(secret));
    }
    call(&mut f.service, command("scheduler-disable"));
}

#[test]
fn cs_schrpc_003_disable_joins_and_new_verified_session_discovers_paused_jobs() {
    let mut f = Fixture::new();
    call(&mut f.service, command("scheduler-enable"));
    call(&mut f.service, create());
    call(&mut f.service, command("scheduler-disable"));
    assert!(!f.service.process(req(list())).ok);
    let mut next = f.reopen();
    call(&mut next, command("scheduler-enable"));
    let page = call(&mut next, list());
    assert_eq!(page["jobs"][0]["job"]["state"], "paused");
    assert_eq!(page["jobs"][0]["job"]["completedSteps"], 0);
    assert_eq!(page["jobs"][0]["workerActive"], false);
    call(&mut next, command("scheduler-disable"));
}

#[test]
fn cs_schrpc_004_scheduler_purpose_cannot_call_preview_or_model_even_after_disable() {
    let mut f = Fixture::new();
    call(&mut f.service, command("scheduler-enable"));
    for kind in [
        "create",
        "prepare-meeting-notes",
        "prepare-local-model-meeting-notes",
    ] {
        let value = if kind == "create" {
            json!({"type":kind,"goal":"forged","idempotencyKey":"k"})
        } else {
            json!({"type":kind,"notes":"secret","idempotencyKey":"k"})
        };
        assert!(!f.service.process(req(value)).ok);
    }
    call(&mut f.service, command("scheduler-disable"));
    assert!(
        !f.service
            .process(req(
                json!({"type":"create","goal":"forged","idempotencyKey":"k"})
            ))
            .ok
    );
    assert_eq!(
        f.raw()
            .query_row("SELECT count(*) FROM agent_task", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn cs_schrpc_005_preview_purpose_cannot_enable_scheduler_on_same_connection() {
    let mut f = Fixture::new();
    assert!(
        f.service
            .process(req(
                json!({"type":"create","goal":"ordinary","idempotencyKey":"ordinary"})
            ))
            .ok
    );
    assert!(!f.service.process(req(command("scheduler-enable"))).ok);
    assert!(f.raw().prepare("SELECT * FROM agent_schedule").is_err());
    assert!(!f.dir.path().join("task.db.scheduler.lock").exists());
}

#[test]
fn cs_schrpc_006_revoked_or_foreign_requests_never_return_cached_success() {
    let mut f = Fixture::new();
    call(&mut f.service, command("scheduler-enable"));
    call(&mut f.service, create());
    assert!(
        !f.service
            .process(req(
                json!({"schema":SCHEMA,"type":"scheduler-inspect","jobId":Uuid::now_v7()})
            ))
            .ok
    );
    f.lease.revoke_now();
    for value in [
        list(),
        create(),
        command("scheduler-enable"),
        command("scheduler-disable"),
    ] {
        let response = f.service.process(req(value));
        assert!(!response.ok);
        assert!(response.payload.is_none());
        assert_eq!(response.error_code.as_deref(), Some("agent-task-denied"));
    }
    f.service.scheduler.as_mut().unwrap().shutdown().unwrap(); // Fixture cleanup; no revoked DB write.
}

#[test]
fn cs_schrpc_007_bypassed_parser_still_cannot_activate_from_invalid_typed_input() {
    let mut f = Fixture::new();
    let mut bad = create();
    bad["idempotencyKey"] = json!("x".repeat(129));
    let typed: AgentTaskRequest = serde_json::from_value(bad).unwrap();
    assert!(!f.service.process(typed).ok);
    assert!(f.raw().prepare("SELECT * FROM agent_schedule").is_err());
    assert!(!f.dir.path().join("task.db.scheduler.lock").exists());
    call(&mut f.service, command("scheduler-enable"));
    call(&mut f.service, command("scheduler-disable"));
}

#[test]
fn cs_schrpc_008_resume_cancel_and_stale_cas_remain_explicit() {
    let mut f = Fixture::new();
    call(&mut f.service, command("scheduler-enable"));
    let created = call(&mut f.service, create());
    let id = created["receipt"]["jobId"].clone();
    let control = |kind: &str, revision: &str, key: &str| json!({"schema":SCHEMA,"type":"scheduler-control","jobId":id,"command":kind,"expectedRevision":revision,"idempotencyKey":key});
    call(&mut f.service, control("pause", "0", "pause"));
    assert!(!f.service.process(req(control("resume", "0", "stale"))).ok);
    assert_eq!(
        call(&mut f.service, list())["jobs"][0]["job"]["state"],
        "paused"
    );
    assert_eq!(
        call(&mut f.service, control("resume", "1", "resume"))["receipt"]["revision"],
        "2"
    );
    assert_eq!(
        call(&mut f.service, control("cancel", "2", "cancel"))["receipt"]["revision"],
        "3"
    );
    assert!(
        !f.service
            .process(req(control("resume", "3", "terminal")))
            .ok
    );
    let page = call(&mut f.service, list());
    assert_eq!(page["jobs"][0]["job"]["state"], "cancelled");
    assert_eq!(page["jobs"][0]["job"]["completedSteps"], 0);
    call(&mut f.service, command("scheduler-disable"));
}

#[test]
fn cs_schrpc_009_faulted_running_is_redacted_not_live_and_cannot_create_more() {
    let mut f = Fixture::new();
    call(&mut f.service, command("scheduler-enable"));
    let mut immediate = create();
    immediate["dueAt"] = json!(Utc::now());
    call(&mut f.service, immediate);
    let raw = f.raw();
    raw.execute_batch("CREATE TRIGGER fixture_fail BEFORE INSERT ON agent_schedule_event WHEN NEW.kind='checkpoint' BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    let end = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let page = call(&mut f.service, list());
        if page["hostHealth"] == "faulted" {
            assert_eq!(page["jobs"][0]["job"]["state"], "running");
            assert_eq!(page["jobs"][0]["workerActive"], false);
            assert_eq!(page["jobs"][0]["job"]["resultAvailable"], false);
            break;
        }
        assert!(std::time::Instant::now() < end, "fault timeout");
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut another = create();
    another["idempotencyKey"] = json!("denied");
    assert!(!f.service.process(req(another)).ok);
    call(&mut f.service, command("scheduler-disable"));
}

#[test]
fn cs_schrpc_010_actual_private_pipe_carries_scheduler_and_revoke_barrier() {
    use ocp_ipc::agent_async::{
        begin_pending_agent_session, AsyncAgentListener, TrustedKernelProcess,
        TrustedRuntimeProcess,
    };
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
    let runtime = TrustedRuntimeProcess::from_host_launch(pid, process.start_time(), &sid).unwrap();
    let mut f = Fixture::with_sid(&sid);
    let name = format!("ocp-s4-scheduler-fixture-{}", Uuid::new_v4());
    let sec040 = "fake-test-sec040-123456789012345";
    let bearer = b"fake-test-cloud-bearer-123456789012345";
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let listener = AsyncAgentListener::bind(&name, Duration::from_secs(2)).unwrap();
            let client = async {
                let pending = begin_pending_agent_session(
                    &name,
                    &kernel,
                    sec040,
                    bearer,
                    Duration::from_secs(2),
                )
                .await
                .unwrap();
                let mut verified = pending
                    .await_cloud_verified(Duration::from_secs(2))
                    .await
                    .unwrap();
                for value in [
                    command("scheduler-enable"),
                    create(),
                    list(),
                    command("scheduler-disable"),
                ] {
                    let request = req(value);
                    let AgentTaskRequest::Scheduler(expected) = &request else {
                        panic!("wrong fixture");
                    };
                    let reply = verified
                        .preview_task(&request, Duration::from_secs(2))
                        .await
                        .unwrap();
                    assert!(reply.ok);
                    assert!(reply.error_code.is_none());
                    let payload =
                        parse_reply(&serde_json::to_vec(&reply.payload.unwrap()).unwrap()).unwrap();
                    ocp_ipc::agent_scheduler_wire::validate_reply_for(expected, &payload).unwrap();
                }
                verified
                    .revoke_and_wait(Duration::from_secs(2))
                    .await
                    .unwrap();
            };
            let server = async {
                let accepted = listener
                    .accept_credential_for_runtime(sec040, &runtime)
                    .await
                    .unwrap();
                assert_eq!(accepted.credential_bytes(), bearer);
                // Mock Cloud verification only; actual OS SID/PID + SEC-040 pipe.
                let confirmed = accepted.confirm_verified().await.unwrap();
                let lease = f.lease.clone();
                confirmed
                    .serve_task_preview(
                        Duration::from_secs(4),
                        |r| f.service.process(r),
                        || lease.revoke_and_drain(Duration::from_secs(2)),
                    )
                    .await
                    .unwrap();
            };
            tokio::join!(client, server);
        });
    assert!(
        f.lease.fixture_enter().is_err(),
        "revocation ACK leaves no old authority"
    );
    assert_eq!(
        f.raw()
            .query_row("SELECT state FROM agent_schedule", [], |r| r
                .get::<_, String>(0))
            .unwrap(),
        "paused"
    );
}

#[test]
fn cs_schrpc_011_failed_enable_cannot_fall_back_to_preview_or_model_authority() {
    let mut f = Fixture::new();
    f.raw()
        .execute_batch("CREATE TABLE agent_schedule(fixture_unexpected INTEGER);")
        .unwrap();
    assert!(!f.service.process(req(command("scheduler-enable"))).ok);
    assert!(
        !f.service.process(req(command("scheduler-enable"))).ok,
        "no blind activation retry"
    );
    assert!(!f.service.process(req(json!({"type":"prepare-local-model-meeting-notes","notes":"must not execute","idempotencyKey":"model"}))).ok);
    assert!(
        !f.service
            .process(req(
                json!({"type":"create","goal":"must not create","idempotencyKey":"create"})
            ))
            .ok
    );
    assert_eq!(
        f.raw()
            .query_row("SELECT count(*) FROM agent_task", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn cs_schrpc_012_failed_shutdown_never_returns_disabled_success_even_on_retry() {
    let mut f = Fixture::new();
    call(&mut f.service, command("scheduler-enable"));
    call(&mut f.service, create());
    let raw = f.raw();
    raw.execute_batch("CREATE TRIGGER fixture_fail BEFORE INSERT ON agent_schedule_event WHEN NEW.kind='recovery' BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    for _ in 0..2 {
        let denied = f.service.process(req(command("scheduler-disable")));
        assert!(!denied.ok);
        assert!(denied.payload.is_none());
    }
    assert!(!f.service.process(req(command("scheduler-enable"))).ok);
    assert_eq!(
        raw.query_row("SELECT state FROM agent_schedule", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "scheduled",
        "no false recovery receipt"
    );
}

#[test]
fn cs_schrpc_013_delayed_verification_real_pipe_full_reference_lifecycle() {
    use ocp_ipc::agent_async::{
        begin_pending_agent_session, AsyncAgentListener, TrustedKernelProcess,
        TrustedRuntimeProcess, VerifiedAgentSession,
    };
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    async fn exchange(pipe: &mut VerifiedAgentSession, value: Value) -> Value {
        let request = req(value);
        let AgentTaskRequest::Scheduler(expected) = &request else {
            panic!("fixture purpose");
        };
        let reply = pipe
            .preview_task(&request, Duration::from_secs(4))
            .await
            .unwrap();
        assert!(reply.ok, "explicit fixture action denied");
        let value = reply.payload.unwrap();
        let parsed = parse_reply(&serde_json::to_vec(&value).unwrap()).unwrap();
        ocp_ipc::agent_scheduler_wire::validate_reply_for(expected, &parsed).unwrap();
        value
    }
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
    let runtime = TrustedRuntimeProcess::from_host_launch(pid, process.start_time(), &sid).unwrap();
    let mut f = Fixture::with_sid_and_lifetime(&sid, Duration::from_secs(38));
    let name = format!("ocp-s4-full-lifecycle-{}", Uuid::new_v4());
    let secret = "fake-sec040-full-lifecycle-fixture";
    let bearer = b"fake-cloud-full-lifecycle-fixture";
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let listener = AsyncAgentListener::bind(&name, Duration::from_secs(2)).unwrap();
        let client = async {
            let pending = begin_pending_agent_session(&name, &kernel, secret, bearer, Duration::from_secs(2)).await.unwrap();
            let mut pipe = pending.await_scheduler_cloud_verified().await.unwrap();
            assert_eq!(exchange(&mut pipe, command("scheduler-enable")).await["enabled"], true);
            let due = (chrono::Utc::now() + chrono::Duration::seconds(1)).to_rfc3339();
            let receipt = exchange(&mut pipe, json!({"schema":SCHEMA,"type":"scheduler-reference-create","dueAt":due,"idempotencyKey":"full-lifecycle"})).await;
            let id = receipt["receipt"]["jobId"].as_str().unwrap().to_owned();
            let inspect = || json!({"schema":SCHEMA,"type":"scheduler-inspect","jobId":id});
            let control = |action: &str, revision: &Value| json!({"schema":SCHEMA,"type":"scheduler-control","jobId":id,"command":action,"expectedRevision":revision,"idempotencyKey":action});
            exchange(&mut pipe, control("pause", &receipt["receipt"]["revision"])).await;
            let paused = exchange(&mut pipe, inspect()).await;
            assert_eq!(paused["observation"]["job"]["state"], "paused");
            assert_eq!(paused["observation"]["workerActive"], false);
            tokio::time::sleep(Duration::from_millis(350)).await;
            let still_paused = exchange(&mut pipe, inspect()).await;
            assert_eq!(paused["observation"]["job"], still_paused["observation"]["job"], "no auto-resume");
            exchange(&mut pipe, control("resume", &paused["observation"]["job"]["revision"])).await;
            // A second future job exercises explicit Cancel without racing worker CAS.
            let other = exchange(&mut pipe, create()).await;
            exchange(&mut pipe, json!({"schema":SCHEMA,"type":"scheduler-control","jobId":other["receipt"]["jobId"],"command":"cancel","expectedRevision":other["receipt"]["revision"],"idempotencyKey":"cancel-other"})).await;
            let end = std::time::Instant::now() + Duration::from_secs(33);
            let mut last_steps = 0;
            loop {
                let observation = exchange(&mut pipe, inspect()).await;
                let job = &observation["observation"]["job"];
                let steps = job["completedSteps"].as_u64().unwrap();
                assert!(steps >= last_steps);
                last_steps = steps;
                if job["state"] == "completed" {
                    assert_eq!(steps, 120);
                    assert_eq!(job["resultAvailable"], true);
                    assert_eq!(observation["observation"]["workerActive"], false);
                    let again = exchange(&mut pipe, inspect()).await;
                    assert_eq!(job, &again["observation"]["job"], "terminal result stable");
                    break;
                }
                assert!(std::time::Instant::now() < end, "reference job never completed");
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            let page = exchange(&mut pipe, list()).await;
            assert_eq!(page["jobs"].as_array().unwrap().len(), 2);
            assert!(page["jobs"].as_array().unwrap().iter().any(|entry| entry["job"]["state"] == "cancelled"));
            assert_eq!(exchange(&mut pipe, command("scheduler-disable")).await["enabled"], false);
            pipe.revoke_and_wait(Duration::from_secs(2)).await.unwrap();
        };
        let server = async {
            let accepted = listener.accept_credential_for_runtime(secret, &runtime).await.unwrap();
            assert_eq!(accepted.credential_bytes(), bearer);
            // Delayed fake Cloud, actual OS-pinned IPC, real Kernel host/worker and SQLCipher.
            tokio::time::sleep(Duration::from_secs(4)).await;
            let confirmed = accepted.confirm_verified().await.unwrap();
            let lease = f.lease.clone();
            confirmed.serve_task_preview(Duration::from_secs(38), |request| f.service.process(request), || lease.revoke_and_drain(Duration::from_secs(2))).await.unwrap();
        };
        tokio::join!(client, server);
    });
    assert!(f.lease.fixture_enter().is_err());
    assert_eq!(
        f.raw()
            .query_row("SELECT COUNT(*) FROM agent_schedule_result", [], |row| row
                .get::<_, i64>(
                0
            ))
            .unwrap(),
        1
    );
    assert_eq!(
        f.raw()
            .query_row(
                "SELECT COUNT(*) FROM agent_schedule WHERE state='cancelled'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
}
