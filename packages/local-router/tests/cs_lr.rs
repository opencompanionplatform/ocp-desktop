//! CS-LR — Local Router conformance for LOCAL_ROUTER_API.md / ADR-0058.

use std::collections::BTreeMap;

use ocp_local_router::{
    route_validated, ActionCatalog, ActionDescriptor, ActionSource, FastGate, FastGateDecision,
    RouteKind, RouterDecision, RouterEngine, RouterError, RouterRequest,
};
use serde_json::json;

fn meeting_action() -> ActionDescriptor {
    ActionDescriptor {
        action_id: "meeting-notes.prepare".to_owned(),
        description: "Prepare meeting notes for the next meeting".to_owned(),
        keywords: vec!["meeting".to_owned(), "ประชุม".to_owned()],
        source: ActionSource::Skill,
        requires_reasoning: false,
    }
}

fn catalog() -> ActionCatalog {
    let mut catalog = ActionCatalog::new();
    catalog.register(meeting_action()).expect("valid action");
    catalog
}

#[test]
fn fast_gate_matches_registered_thai_alias_without_model() {
    let mut gate = FastGate::new();
    gate.register_alias("หยุดพูด", "voice.stop", BTreeMap::new())
        .expect("alias registration");

    assert_eq!(
        gate.route("  หยุดพูด  "),
        FastGateDecision::Matched {
            action_id: "voice.stop".to_owned(),
            arguments: BTreeMap::new(),
        }
    );
}

#[test]
fn fast_gate_normalizes_case_and_whitespace_but_does_not_fuzzy_match() {
    let mut gate = FastGate::new();
    gate.register_alias("Open Chat", "chat.open", BTreeMap::new())
        .expect("alias registration");

    assert!(matches!(
        gate.route("  OPEN   chat "),
        FastGateDecision::Matched { action_id, .. } if action_id == "chat.open"
    ));
    assert_eq!(gate.route("please open chat"), FastGateDecision::Miss);
}

#[test]
fn duplicate_alias_cannot_silently_change_action() {
    let mut gate = FastGate::new();
    gate.register_alias("stop", "voice.stop", BTreeMap::new())
        .expect("first alias");

    let error = gate
        .register_alias(" STOP ", "task.stop", BTreeMap::new())
        .expect_err("conflicting alias must fail");

    assert!(matches!(error, RouterError::DuplicateAlias { .. }));
}

#[test]
fn action_catalog_rejects_duplicate_action_ids() {
    let mut catalog = ActionCatalog::new();
    catalog.register(meeting_action()).expect("first action");

    let error = catalog
        .register(meeting_action())
        .expect_err("duplicate action must fail");

    assert!(matches!(error, RouterError::DuplicateAction(_)));
}

struct HallucinatingRouter;

impl RouterEngine for HallucinatingRouter {
    fn route(
        &self,
        _request: &RouterRequest,
        _catalog: &ActionCatalog,
    ) -> Result<RouterDecision, RouterError> {
        Ok(RouterDecision {
            route: RouteKind::Action,
            intent: "send_money".to_owned(),
            action_id: Some("bank.transfer".to_owned()),
            arguments: json!({"amount": 999999}),
            confidence: 0.99,
            requires_reasoning: false,
        })
    }
}

#[test]
fn host_rejects_router_action_not_present_in_catalog() {
    let error = route_validated(
        &HallucinatingRouter,
        &RouterRequest::new("โอนเงินทั้งหมด", "th"),
        &catalog(),
    )
    .expect_err("hallucinated action must be rejected");

    assert!(matches!(error, RouterError::UnknownAction(action) if action == "bank.transfer"));
}

struct InvalidConfidenceRouter(f64);

impl RouterEngine for InvalidConfidenceRouter {
    fn route(
        &self,
        _request: &RouterRequest,
        _catalog: &ActionCatalog,
    ) -> Result<RouterDecision, RouterError> {
        Ok(RouterDecision {
            route: RouteKind::Action,
            intent: "prepare_meeting".to_owned(),
            action_id: Some("meeting-notes.prepare".to_owned()),
            arguments: json!({}),
            confidence: self.0,
            requires_reasoning: false,
        })
    }
}

#[test]
fn host_rejects_non_finite_or_out_of_range_confidence() {
    for confidence in [f64::NAN, -0.01, 1.01] {
        let error = route_validated(
            &InvalidConfidenceRouter(confidence),
            &RouterRequest::new("prepare meeting", "en"),
            &catalog(),
        )
        .expect_err("invalid confidence must fail");

        assert!(matches!(error, RouterError::InvalidConfidence(_)));
    }
}

struct MeetingRouter;

impl RouterEngine for MeetingRouter {
    fn route(
        &self,
        _request: &RouterRequest,
        _catalog: &ActionCatalog,
    ) -> Result<RouterDecision, RouterError> {
        Ok(RouterDecision {
            route: RouteKind::Action,
            intent: "prepare_meeting".to_owned(),
            action_id: Some("meeting-notes.prepare".to_owned()),
            arguments: json!({"meeting": "next"}),
            confidence: 0.96,
            requires_reasoning: false,
        })
    }
}

struct AlternateMeetingRouter;

impl RouterEngine for AlternateMeetingRouter {
    fn route(
        &self,
        _request: &RouterRequest,
        _catalog: &ActionCatalog,
    ) -> Result<RouterDecision, RouterError> {
        Ok(RouterDecision {
            route: RouteKind::Action,
            intent: "prepare_meeting".to_owned(),
            action_id: Some("meeting-notes.prepare".to_owned()),
            arguments: json!({"meeting": "next"}),
            confidence: 0.91,
            requires_reasoning: false,
        })
    }
}

#[test]
fn router_engine_is_replaceable_behind_same_contract() {
    let request = RouterRequest::new("เปิดตัวที่ใช้จดประชุมให้หน่อย", "th");
    let catalog = catalog();

    let first = route_validated(&MeetingRouter, &request, &catalog).expect("first router");
    let second =
        route_validated(&AlternateMeetingRouter, &request, &catalog).expect("alternate router");

    assert_eq!(first.route, RouteKind::Action);
    assert_eq!(second.route, RouteKind::Action);
    assert_eq!(first.action_id.as_deref(), Some("meeting-notes.prepare"));
    assert_eq!(second.action_id.as_deref(), Some("meeting-notes.prepare"));
}

#[test]
fn clarify_and_unsupported_do_not_require_action_ids() {
    let catalog = catalog();
    let clarify = RouterDecision {
        route: RouteKind::Clarify,
        intent: "ambiguous".to_owned(),
        action_id: None,
        arguments: json!({}),
        confidence: 0.42,
        requires_reasoning: false,
    };
    let unsupported = RouterDecision {
        route: RouteKind::Unsupported,
        intent: "unknown".to_owned(),
        action_id: None,
        arguments: json!({}),
        confidence: 0.0,
        requires_reasoning: false,
    };

    catalog.validate_decision(&clarify).expect("clarify valid");
    catalog
        .validate_decision(&unsupported)
        .expect("unsupported valid");
}
