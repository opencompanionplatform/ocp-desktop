//! Deterministic Sprint 2 automated E2E foundation (QA only).
//! Simulates host-verified Native consent / Cloud owner switching; uses a
//! REAL temporary encrypted SQLCipher v3 ledger. No external service or
//! native Windows consent is exercised by this integration test.
use chrono::{Duration, Utc};
use ocp_agent_action_review::{
    durable::EncryptedActionLedger, ActionReviewEngine, ActionSource, ProposalInput, ReviewError,
    ReviewStatus, TrustedActor, UserChoice,
};
use serde_json::json;
use uuid::Uuid;

fn fixture(owner: &str, key: &str) -> (TrustedActor, ProposalInput) {
    let actor = TrustedActor::from_verified_kernel(
        owner,
        Uuid::new_v4(),
        Some("email-assistant"),
        ActionSource::Skill,
    )
    .expect("trusted test actor");
    let input = ProposalInput {
        capability: "email.send".into(),
        action: "email.send".into(),
        resource: "mailbox:mock-only".into(),
        parameters: json!({"simulationOnly":true,"to":"qa@example.invalid"}),
        reason: "Deterministic mock-only E2E; no mail transport".into(),
        idempotency_key: key.into(),
        expires_at: Utc::now() + Duration::minutes(3),
    };
    (actor, input)
}

#[test]
fn mock_allow_once_persists_exactly_one_effect_and_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("only-mock.db");
    let key = [61u8; 32];
    let now = Utc::now();
    let (actor, input) = fixture("fake-cloud-a", "mock-success");
    let mut trusted = ActionReviewEngine::default();
    let proposal = trusted.propose(&actor, input, now).unwrap();
    let receipt = trusted
        .review(&actor, proposal.proposal_id, UserChoice::AllowOnce, now)
        .unwrap()
        .unwrap();
    let mut ledger = EncryptedActionLedger::open(&db, &actor.owner, &key).unwrap();
    ledger.record_proposal(&proposal).unwrap();
    ledger.record_approval(&proposal, &receipt).unwrap();
    ledger.claim(&proposal, &receipt, now).unwrap();
    ledger
        .finish(proposal.proposal_id, now, Some("mock:qa-only"))
        .unwrap();
    assert_eq!(
        ledger.status(proposal.proposal_id),
        Ok(ReviewStatus::Succeeded)
    );
    drop(ledger);
    let before = std::fs::read(&db).unwrap();
    assert!(!before.starts_with(b"SQLite format 3"));
    let auditor = EncryptedActionLedger::open_existing_read_only(&db, &actor.owner, &key).unwrap();
    let proposal_owner = auditor
        .owner_scoped_proposal_snapshot(proposal.proposal_id)
        .unwrap();
    assert_eq!(proposal_owner["actor"]["owner"], actor.owner);
    assert_eq!(proposal_owner["actor"]["taskId"], actor.task_id.to_string());
    assert_eq!(proposal_owner["parameters"]["simulationOnly"], true);
    let events = auditor.audit(proposal.proposal_id).unwrap();
    assert_eq!(
        events.iter().map(|e| e.event.as_str()).collect::<Vec<_>>(),
        ["proposed", "approved", "claimed", "succeeded"]
    );
    assert_eq!(events.iter().filter(|e| e.event == "claimed").count(), 1);
    assert_eq!(events.iter().filter(|e| e.event == "succeeded").count(), 1);
    drop(auditor);
    assert_eq!(
        std::fs::read(&db).unwrap(),
        before,
        "auditor must not mutate ciphertext"
    );
    let mut after_restart = EncryptedActionLedger::open(&db, &actor.owner, &key).unwrap();
    assert_eq!(
        after_restart.claim(&proposal, &receipt, now),
        Err(ReviewError::AlreadyUsed)
    );
    assert_eq!(
        after_restart.finish(proposal.proposal_id, now, Some("mock:repeat")),
        Err(ReviewError::AlreadyUsed)
    );
    assert_eq!(after_restart.audit(proposal.proposal_id).unwrap(), events);
}

#[test]
fn crash_after_claim_before_effect_never_replays_approval() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("crash-claimed.db");
    let key = [62u8; 32];
    let now = Utc::now();
    let (actor, input) = fixture("fake-cloud-a", "mock-crash-claimed");
    let mut review = ActionReviewEngine::default();
    let proposal = review.propose(&actor, input, now).unwrap();
    let receipt = review
        .review(&actor, proposal.proposal_id, UserChoice::AllowOnce, now)
        .unwrap()
        .unwrap();
    let mut before_crash = EncryptedActionLedger::open(&db, &actor.owner, &key).unwrap();
    before_crash.record_proposal(&proposal).unwrap();
    before_crash.record_approval(&proposal, &receipt).unwrap();
    before_crash.claim(&proposal, &receipt, now).unwrap();
    drop(before_crash); // simulated abrupt worker loss, NO fake delivery
    let mut restarted = EncryptedActionLedger::open(&db, &actor.owner, &key).unwrap();
    assert_eq!(
        restarted.status(proposal.proposal_id),
        Ok(ReviewStatus::Claimed)
    );
    assert_eq!(
        restarted.claim(&proposal, &receipt, now),
        Err(ReviewError::AlreadyUsed)
    );
    assert_eq!(restarted.audit(proposal.proposal_id).unwrap().len(), 3);
    restarted.finish(proposal.proposal_id, now, None).unwrap();
    assert_eq!(
        restarted.status(proposal.proposal_id),
        Ok(ReviewStatus::OutcomeUnknown)
    );
    assert_eq!(
        restarted.claim(&proposal, &receipt, now),
        Err(ReviewError::AlreadyUsed)
    );
    let events = restarted.audit(proposal.proposal_id).unwrap();
    assert_eq!(
        events.iter().map(|e| e.event.as_str()).collect::<Vec<_>>(),
        ["proposed", "approved", "claimed", "outcome-unknown"]
    );
}

#[test]
fn cloud_a_to_b_switch_revokes_old_consent_and_isolates_ledgers() {
    let dir = tempfile::tempdir().unwrap();
    let old_path = dir.path().join("cloud-a.db");
    let new_path = dir.path().join("cloud-b.db");
    let key_a = [63u8; 32];
    let key_b = [64u8; 32];
    let now = Utc::now();
    let (a, old_input) = fixture("fake-cloud-a", "old-session");
    let (b, new_input) = fixture("fake-cloud-b", "new-session");
    let mut engine = ActionReviewEngine::default();
    let old = engine.propose(&a, old_input, now).unwrap();
    let mut a_ledger = EncryptedActionLedger::open(&old_path, &a.owner, &key_a).unwrap();
    a_ledger.record_proposal(&old).unwrap();
    engine.revoke_owner(&a.owner); // trusted host account switch, NOT renderer input
    assert_eq!(
        engine.review(&a, old.proposal_id, UserChoice::AllowOnce, now),
        Err(ReviewError::Denied)
    );
    assert_eq!(
        engine.review(&b, old.proposal_id, UserChoice::AllowOnce, now),
        Err(ReviewError::OwnerMismatch)
    );
    let new_proposal = engine.propose(&b, new_input, now).unwrap();
    let mut b_ledger = EncryptedActionLedger::open(&new_path, &b.owner, &key_b).unwrap();
    b_ledger.record_proposal(&new_proposal).unwrap();
    assert_eq!(
        b_ledger.record_proposal(&old),
        Err(ReviewError::OwnerMismatch)
    );
    assert_eq!(b_ledger.status(old.proposal_id), Err(ReviewError::NotFound));
    drop(b_ledger);
    drop(a_ledger);
    assert!(EncryptedActionLedger::open_existing_read_only(&old_path, &b.owner, &key_a).is_err());
    assert!(EncryptedActionLedger::open_existing_read_only(&new_path, &a.owner, &key_b).is_err());
    assert_eq!(
        EncryptedActionLedger::open_existing_read_only(&old_path, &a.owner, &key_a)
            .unwrap()
            .status(old.proposal_id),
        Ok(ReviewStatus::Pending)
    );
}

#[test]
fn native_deny_and_cancel_task_persist_terminal_without_allow_once() {
    for (choice, expected) in [
        (UserChoice::Deny, "deny"),
        (UserChoice::CancelTask, "cancel-task"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("denial.db");
        let key = [65u8; 32];
        let now = Utc::now();
        let (actor, input) = fixture("fake-cloud-a", expected);
        let mut engine = ActionReviewEngine::default();
        let proposal = engine.propose(&actor, input, now).unwrap();
        let mut ledger = EncryptedActionLedger::open(&db, &actor.owner, &key).unwrap();
        ledger.record_proposal(&proposal).unwrap();
        assert!(engine
            .review(&actor, proposal.proposal_id, choice, now)
            .unwrap()
            .is_none());
        ledger.record_rejection(&proposal, choice, now).unwrap();
        drop(ledger);
        let mut restart = EncryptedActionLedger::open(&db, &actor.owner, &key).unwrap();
        assert_eq!(
            restart.status(proposal.proposal_id),
            Ok(ReviewStatus::Denied)
        );
        assert_eq!(
            restart
                .audit(proposal.proposal_id)
                .unwrap()
                .iter()
                .map(|e| e.event.as_str())
                .collect::<Vec<_>>(),
            ["proposed", expected]
        );
        assert_eq!(
            restart.record_rejection(&proposal, choice, now),
            Err(ReviewError::AlreadyUsed)
        );
        assert_eq!(
            engine.review(&actor, proposal.proposal_id, UserChoice::AllowOnce, now),
            Err(ReviewError::AlreadyUsed)
        );
    }
}

#[test]
fn mismatched_receipt_and_wrong_key_cannot_grant_or_claim() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("invalid-receipt.db");
    let key = [66u8; 32];
    let now = Utc::now();
    let (actor, input) = fixture("fake-cloud-a", "mismatched-1");
    let (_, alternate) = fixture("fake-cloud-a", "mismatched-2");
    let mut engine = ActionReviewEngine::default();
    let first = engine.propose(&actor, input, now).unwrap();
    let second = engine.propose(&actor, alternate, now).unwrap();
    let receipt = engine
        .review(&actor, first.proposal_id, UserChoice::AllowOnce, now)
        .unwrap()
        .unwrap();
    let mut ledger = EncryptedActionLedger::open(&db, &actor.owner, &key).unwrap();
    ledger.record_proposal(&first).unwrap();
    ledger.record_proposal(&second).unwrap();
    assert_eq!(
        ledger.record_approval(&second, &receipt),
        Err(ReviewError::Denied)
    );
    assert_eq!(
        ledger.claim(&second, &receipt, now),
        Err(ReviewError::Denied)
    );
    assert_eq!(ledger.status(second.proposal_id), Ok(ReviewStatus::Pending));
    drop(ledger);
    assert!(
        EncryptedActionLedger::open_existing_read_only(&db, &actor.owner, &[11u8; 32]).is_err()
    );
}

#[test]
fn restart_proposal_key_blocks_new_task_duplicate_without_effect() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("idempotency.db");
    let key = [67u8; 32];
    let now = Utc::now();
    let (actor, input) = fixture("fake-cloud-a", "stable-key");
    let mut engine = ActionReviewEngine::default();
    let first = engine.propose(&actor, input.clone(), now).unwrap();
    let mut initial = EncryptedActionLedger::open(&db, &actor.owner, &key).unwrap();
    initial.record_proposal(&first).unwrap();
    drop(initial);
    let mut second_engine = ActionReviewEngine::default();
    let duplicate = second_engine.propose(&actor, input, now).unwrap();
    assert_ne!(duplicate.proposal_id, first.proposal_id);
    let mut reopened = EncryptedActionLedger::open(&db, &actor.owner, &key).unwrap();
    assert_eq!(
        reopened.record_proposal(&duplicate),
        Err(ReviewError::IdempotencyConflict)
    );
    assert_eq!(
        reopened.status(first.proposal_id),
        Ok(ReviewStatus::Pending)
    );
    assert_eq!(reopened.audit(first.proposal_id).unwrap().len(), 1);
}
