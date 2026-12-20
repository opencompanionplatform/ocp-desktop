#![cfg(all(windows, feature = "agent-scheduler-experimental"))]
//! CS-SCHW: ADR-0067 monitoring wire, SEC-033/040/041, X4.
use ocp_ipc::agent_scheduler_wire::{
    encode_reply, parse_reply, parse_request, SchedulerReply, SchedulerRequest, WireRevision,
};
use serde_json::{json, Value};
const SCHEMA: &str = "ocp.agent-scheduler-command/1";
const REPLY: &str = "ocp.agent-scheduler-reply/1";
const ID: &str = "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10";
const ID2: &str = "018f9f25-6a5d-7f31-8d5f-b3904c3b6b11";
fn request(value: &Value) -> bool {
    parse_request(&serde_json::to_vec(value).unwrap()).is_ok()
}
fn reply(value: &Value) -> bool {
    parse_reply(&serde_json::to_vec(value).unwrap()).is_ok()
}
fn job() -> Value {
    json!({"jobId":ID,"taskId":ID2,"dueAt":"2026-10-16T00:00:00Z","state":"scheduled","revision":"0","completedSteps":0,"totalSteps":120,"resultAvailable":false})
}
fn observation() -> Value {
    json!({"schema":REPLY,"kind":"observation","observation":{"observedAt":"2026-10-16T00:00:00Z","hostHealth":"ready","workerActive":false,"job":job()}})
}
fn page() -> Value {
    json!({"schema":REPLY,"kind":"page","observedAt":"2026-10-16T00:00:00Z","hostHealth":"ready","jobs":[{"workerActive":false,"job":job()}],"nextCursor":null})
}

#[test]
fn cs_schw_001_all_six_exact_requests_roundtrip() {
    for value in [
        json!({"schema":SCHEMA,"type":"scheduler-enable"}),
        json!({"schema":SCHEMA,"type":"scheduler-disable"}),
        json!({"schema":SCHEMA,"type":"scheduler-reference-create","dueAt":"2026-10-16T07:00:00+07:00","idempotencyKey":"fixed"}),
        json!({"schema":SCHEMA,"type":"scheduler-control","jobId":ID,"command":"pause","expectedRevision":"9007199254740993","idempotencyKey":"pause"}),
        json!({"schema":SCHEMA,"type":"scheduler-inspect","jobId":ID}),
        json!({"schema":SCHEMA,"type":"scheduler-list","afterJobId":null,"limit":32}),
    ] {
        let parsed = parse_request(&serde_json::to_vec(&value).unwrap()).unwrap();
        let bytes = serde_json::to_vec(&parsed).unwrap();
        assert!(parse_request(&bytes).is_ok());
        if let SchedulerRequest::ReferenceCreate { due_at, .. } = parsed {
            assert_eq!(due_at.to_rfc3339(), "2026-10-16T00:00:00+00:00");
        }
    }
}

#[test]
fn cs_schw_002_no_identity_spec_consent_or_worker_smuggling() {
    for field in [
        "ownerProfileId",
        "userId",
        "sid",
        "epoch",
        "accessToken",
        "approved",
        "steps",
        "totalSteps",
        "goal",
        "model",
        "skill",
        "attemptId",
        "workRef",
        "resultRef",
        "path",
        "grant",
    ] {
        let mut value = json!({"schema":SCHEMA,"type":"scheduler-enable"});
        value[field] = json!("forged");
        assert!(!request(&value), "accepted {field}");
    }
    for schema in [
        "ocp.agent-scheduler-command/2",
        "",
        "ocp.agent-schedule-create/1",
    ] {
        assert!(!request(
            &json!({"schema":schema,"type":"scheduler-enable"})
        ));
    }
    assert!(!request(&json!({"type":"scheduler-enable"})));
    assert!(!request(
        &json!({"schema":SCHEMA,"type":"scheduler-worker-commit"})
    ));
    let duplicate =
        format!(r#"{{"schema":"{SCHEMA}","type":"scheduler-enable","schema":"{SCHEMA}"}}"#);
    assert!(parse_request(duplicate.as_bytes()).is_err());
}

#[test]
fn cs_schw_003_revisions_are_canonical_decimal_strings_not_js_numbers() {
    for n in [0, 1, 9_007_199_254_740_993, u64::MAX] {
        let bytes = serde_json::to_vec(&WireRevision(n)).unwrap();
        assert_eq!(bytes, format!("\"{n}\"").as_bytes());
        assert_eq!(serde_json::from_slice::<WireRevision>(&bytes).unwrap().0, n);
    }
    for bad in [
        json!(0),
        json!(9007199254740992u64),
        json!(null),
        json!(""),
        json!("00"),
        json!("01"),
        json!("+1"),
        json!("-1"),
        json!(" 1"),
        json!("1.0"),
        json!("1e2"),
        json!("๑"),
        json!("18446744073709551616"),
    ] {
        assert!(serde_json::from_value::<WireRevision>(bad).is_err());
    }
}

#[test]
fn cs_schw_004_ids_control_keys_and_dates_validate() {
    for id in [
        "00000000-0000-0000-0000-000000000000",
        "018f9f25-6a5d-4f31-8d5f-b3904c3b6b10",
        "018f9f25-6a5d-7f31-0d5f-b3904c3b6b10",
        "not-id",
    ] {
        assert!(!request(
            &json!({"schema":SCHEMA,"type":"scheduler-inspect","jobId":id})
        ));
    }
    for command in ["run", "complete", "checkpoint", "approve"] {
        assert!(!request(
            &json!({"schema":SCHEMA,"type":"scheduler-control","jobId":ID,"command":command,"expectedRevision":"0","idempotencyKey":"k"})
        ));
    }
    for key in [
        "".to_string(),
        " ".into(),
        "a\n".into(),
        "x".repeat(129),
        "ก".repeat(43),
    ] {
        assert!(!request(
            &json!({"schema":SCHEMA,"type":"scheduler-reference-create","dueAt":"2026-10-16T00:00:00Z","idempotencyKey":key})
        ));
    }
    assert!(request(
        &json!({"schema":SCHEMA,"type":"scheduler-reference-create","dueAt":"2026-10-16T00:00:00Z","idempotencyKey":"x".repeat(128)})
    ));
    for due in [
        "2026-10-16",
        "2026-10-16T00:00:00",
        "2026-02-30T00:00:00Z",
        "bad",
    ] {
        assert!(!request(
            &json!({"schema":SCHEMA,"type":"scheduler-reference-create","dueAt":due,"idempotencyKey":"k"})
        ));
    }
}

#[test]
fn cs_schw_005_page_input_requires_explicit_null_and_bounded_limit() {
    assert!(request(
        &json!({"schema":SCHEMA,"type":"scheduler-list","afterJobId":ID,"limit":1})
    ));
    assert!(!request(
        &json!({"schema":SCHEMA,"type":"scheduler-list","limit":1})
    ));
    for limit in [json!(0), json!(33), json!(-1), json!(1.5), json!("1")] {
        assert!(!request(
            &json!({"schema":SCHEMA,"type":"scheduler-list","afterJobId":null,"limit":limit})
        ));
    }
    assert!(!request(
        &json!({"schema":SCHEMA,"type":"scheduler-list","afterJobId":"00000000-0000-0000-0000-000000000000","limit":1})
    ));
    assert!(parse_request(&vec![b' '; 36 * 1024 + 1]).is_err());
}

#[test]
fn cs_schw_006_four_redacted_reply_kinds_roundtrip() {
    for value in [
        json!({"schema":REPLY,"kind":"session","enabled":true}),
        json!({"schema":REPLY,"kind":"session","enabled":false}),
        json!({"schema":REPLY,"kind":"commit","receipt":{"jobId":ID,"revision":"18446744073709551615"}}),
        observation(),
        page(),
    ] {
        let parsed: SchedulerReply = parse_reply(&serde_json::to_vec(&value).unwrap()).unwrap();
        let bytes = encode_reply(&parsed).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), value);
    }
}

#[test]
fn cs_schw_007_reply_unknown_fields_nested_identity_and_missing_cursor_reject() {
    let mut value = observation();
    value["observation"]["job"]["ownerProfileId"] = json!("forged");
    assert!(!reply(&value));
    let mut value = observation();
    value["observation"]["epoch"] = json!("forged");
    assert!(!reply(&value));
    let mut value = page();
    value.as_object_mut().unwrap().remove("nextCursor");
    assert!(!reply(&value));
    let mut value = page();
    value["schema"] = json!("ocp.agent-scheduler-reply/2");
    assert!(!reply(&value));
    let mut value = page();
    value["kind"] = json!("success");
    assert!(!reply(&value));
    assert!(parse_reply(&vec![b' '; 96 * 1024 + 1]).is_err());
}

#[test]
fn cs_schw_008_impossible_progress_result_or_live_health_reject() {
    for (field, value) in [
        ("completedSteps", json!(121)),
        ("totalSteps", json!(0)),
        ("totalSteps", json!(10001)),
        ("resultAvailable", json!(true)),
        ("state", json!("unknown")),
        ("revision", json!(0)),
    ] {
        let mut v = observation();
        v["observation"]["job"][field] = value;
        assert!(!reply(&v));
    }
    let mut v = observation();
    v["observation"]["job"]["state"] = json!("completed");
    assert!(!reply(&v));
    v["observation"]["job"]["completedSteps"] = json!(120);
    v["observation"]["job"]["resultAvailable"] = json!(true);
    assert!(reply(&v));
    let mut v = observation();
    v["observation"]["workerActive"] = json!(true);
    assert!(!reply(&v));
    v["observation"]["job"]["state"] = json!("running");
    assert!(reply(&v));
    v["observation"]["hostHealth"] = json!("faulted");
    assert!(!reply(&v));
    v["observation"]["workerActive"] = json!(false);
    assert!(
        reply(&v),
        "faulted + stored Running is valid, not executing"
    );
}

#[test]
fn cs_schw_009_pages_are_sorted_unique_bounded_and_cursor_is_last_returned() {
    let mut value = page();
    value["jobs"] = json!([]);
    assert!(reply(&value));
    value["nextCursor"] = json!(ID);
    assert!(!reply(&value));
    let mut value = page();
    value["nextCursor"] = json!(ID);
    assert!(reply(&value));
    value["nextCursor"] = json!(ID2);
    assert!(!reply(&value));
    let mut value = page();
    value["jobs"] = json!([{"workerActive":false,"job":job()},{"workerActive":false,"job":job()}]);
    assert!(!reply(&value));
    let mut entries = Vec::new();
    for n in 1..=32 {
        let mut j = job();
        j["jobId"] = json!(format!("018f9f25-6a5d-7f31-8d5f-{n:012x}"));
        j["taskId"] = json!(format!("018f9f25-6a5d-7f31-8d5f-{:012x}", n + 100));
        entries.push(json!({"workerActive":false,"job":j}));
    }
    let mut value = page();
    value["jobs"] = json!(entries);
    assert!(reply(&value));
    entries.reverse();
    value["jobs"] = json!(entries);
    assert!(!reply(&value));
    entries.reverse();
    entries.push(entries.last().unwrap().clone());
    value["jobs"] = json!(entries);
    assert!(!reply(&value));
}

#[test]
fn cs_schw_010_encoder_revalidates_typed_invalid_data_not_just_json() {
    let mut value = observation();
    value["observation"]["job"]["completedSteps"] = json!(121);
    let invalid: SchedulerReply = serde_json::from_value(value).unwrap();
    assert!(encode_reply(&invalid).is_err());
}

#[test]
fn cs_schw_011_malformed_trailing_duplicate_fields_and_deep_input_reject() {
    for bytes in [
        b"".as_slice(),
        b"[]",
        b"null",
        b"{",
        br#"{"schema":"ocp.agent-scheduler-command/1","type":"scheduler-enable"}{}"#,
    ] {
        assert!(parse_request(bytes).is_err());
    }
    let duplicate = format!(
        r#"{{"schema":"{SCHEMA}","type":"scheduler-list","afterJobId":null,"limit":1,"limit":32}}"#
    );
    assert!(parse_request(duplicate.as_bytes()).is_err());
    let deep = format!("{}0{}", "[".repeat(200), "]".repeat(200));
    assert!(parse_request(deep.as_bytes()).is_err());
    assert!(parse_reply(deep.as_bytes()).is_err());
}

#[test]
fn cs_schw_012_page_cannot_claim_two_workers_or_two_jobs_bound_to_one_task() {
    let mut a = job();
    let mut b = job();
    a["state"] = json!("running");
    b["state"] = json!("running");
    b["jobId"] = json!(ID2);
    b["taskId"] = json!("018f9f25-6a5d-7f31-8d5f-b3904c3b6b12");
    let mut v = page();
    v["jobs"] = json!([{"workerActive":true,"job":a},{"workerActive":true,"job":b}]);
    assert!(!reply(&v));
    v["jobs"][1]["workerActive"] = json!(false);
    assert!(reply(&v));
    v["jobs"][1]["job"]["taskId"] = v["jobs"][0]["job"]["taskId"].clone();
    assert!(!reply(&v));
}

#[test]
fn cs_schw_013_existing_task_frame_carries_flat_scheduler_without_nested_wrapper() {
    use ocp_ipc::agent_task_wire::{parse_task, AgentTaskRequest};
    let value = json!({"schema":SCHEMA,"type":"scheduler-enable"});
    let parsed = parse_task(&serde_json::to_vec(&value).unwrap()).unwrap();
    assert!(matches!(parsed, AgentTaskRequest::Scheduler(_)));
    assert_eq!(serde_json::to_value(&parsed).unwrap(), value);
    for value in [
        json!({"type":"scheduler","request":{"schema":SCHEMA,"type":"scheduler-enable"}}),
        json!({"type":"create","goal":"legacy","idempotencyKey":"a","schema":SCHEMA}),
        json!({"schema":SCHEMA,"type":"scheduler-enable","goal":"smuggle"}),
    ] {
        assert!(parse_task(&serde_json::to_vec(&value).unwrap()).is_err());
    }
    let duplicate = format!(
        r#"{{"schema":"{SCHEMA}","type":"scheduler-list","afterJobId":null,"limit":1,"limit":32}}"#
    );
    assert!(parse_task(duplicate.as_bytes()).is_err());
}

#[test]
fn cs_schw_014_reply_kind_identity_and_page_bounds_must_match_current_request() {
    use ocp_ipc::agent_scheduler_wire::validate_reply_for;
    let enable = parse_request(
        &serde_json::to_vec(&json!({"schema":SCHEMA,"type":"scheduler-enable"})).unwrap(),
    )
    .unwrap();
    let disabled = parse_reply(
        &serde_json::to_vec(&json!({"schema":REPLY,"kind":"session","enabled":false})).unwrap(),
    )
    .unwrap();
    assert!(validate_reply_for(&enable, &disabled).is_err());
    let inspect = parse_request(
        &serde_json::to_vec(&json!({"schema":SCHEMA,"type":"scheduler-inspect","jobId":ID2}))
            .unwrap(),
    )
    .unwrap();
    let observed = parse_reply(&serde_json::to_vec(&observation()).unwrap()).unwrap();
    assert!(validate_reply_for(&inspect, &observed).is_err());
    let list = parse_request(
        &serde_json::to_vec(
            &json!({"schema":SCHEMA,"type":"scheduler-list","afterJobId":ID,"limit":1}),
        )
        .unwrap(),
    )
    .unwrap();
    let p = parse_reply(&serde_json::to_vec(&page()).unwrap()).unwrap();
    assert!(
        validate_reply_for(&list, &p).is_err(),
        "page cannot replay at/before cursor"
    );
    assert!(validate_reply_for(&enable, &p).is_err());
}
