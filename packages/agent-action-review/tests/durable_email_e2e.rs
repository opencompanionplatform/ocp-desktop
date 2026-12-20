//! Sprint 2 encrypted offline integration tests; no real mailbox/network.
use chrono::{Duration, Utc};
use ocp_agent_action_review::{
    durable::EncryptedActionLedger, ActionReviewEngine, ActionSource, ProposalInput, ReviewError,
    ReviewStatus, TrustedActor, UserChoice,
};
use serde_json::json;
use uuid::Uuid;

fn fixture() -> (TrustedActor, ProposalInput) {
    let actor = TrustedActor::from_verified_kernel(
        "qa-owner",
        Uuid::new_v4(),
        Some("email-assistant"),
        ActionSource::Skill,
    )
    .unwrap();
    let input = ProposalInput {
        capability: "email.send".into(),
        action: "email.send".into(),
        resource: "mailbox:mock-only".into(),
        parameters: json!({"to": "testing@example.invalid", "simulationOnly": true}),
        reason: "Offline QA only".into(),
        idempotency_key: "one-action-at-most-once".into(),
        expires_at: Utc::now() + Duration::minutes(2),
    };
    (actor, input)
}

#[test]
fn declined_approval_is_encrypted_terminal_and_survives_restart() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("refusal.db");
    let key = [63u8; 32];
    let (actor, input) = fixture();
    let now = Utc::now();
    let mut engine = ActionReviewEngine::default();
    let proposal = engine.propose(&actor, input, now).unwrap();
    let mut ledger = EncryptedActionLedger::open(&db, &actor.owner, &key).unwrap();
    ledger.record_proposal(&proposal).unwrap();
    ledger
        .record_rejection(&proposal, UserChoice::Deny, now)
        .unwrap();
    drop(ledger);
    let mut next = EncryptedActionLedger::open(&db, &actor.owner, &key).unwrap();
    assert_eq!(
        next.status(proposal.proposal_id).unwrap(),
        ReviewStatus::Denied
    );
    assert_eq!(
        next.audit(proposal.proposal_id)
            .unwrap()
            .iter()
            .map(|x| x.event.as_str())
            .collect::<Vec<_>>(),
        ["proposed", "deny"],
    );
    let fake_late_approval = engine
        .review(&actor, proposal.proposal_id, UserChoice::AllowOnce, now)
        .unwrap()
        .unwrap();
    assert_eq!(
        next.record_approval(&proposal, &fake_late_approval),
        Err(ReviewError::AlreadyUsed)
    );
    assert!(!std::fs::read(&db).unwrap().starts_with(b"SQLite format 3"));
}

#[test]
fn persistent_proposal_key_blocks_new_id_after_restart() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("key.db");
    let key = [47u8; 32];
    let (actor, request) = fixture();
    let now = Utc::now();
    let mut session_a = ActionReviewEngine::default();
    let first = session_a.propose(&actor, request.clone(), now).unwrap();
    let mut first_ledger = EncryptedActionLedger::open(&db, &actor.owner, &key).unwrap();
    first_ledger.record_proposal(&first).unwrap();
    drop(first_ledger);
    let mut session_b = ActionReviewEngine::default();
    let second = session_b.propose(&actor, request, now).unwrap();
    assert_ne!(first.proposal_id, second.proposal_id);
    let mut reopened = EncryptedActionLedger::open(&db, &actor.owner, &key).unwrap();
    assert_eq!(
        reopened.record_proposal(&second),
        Err(ReviewError::IdempotencyConflict)
    );
    assert_eq!(
        reopened.status(first.proposal_id).unwrap(),
        ReviewStatus::Pending
    );
}

#[test]
fn v2_sqlcipher_migration_preserves_approval_and_audit() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("legacy-v2.db");
    let key = [52u8; 32];
    let (actor, input) = fixture();
    let now = Utc::now();
    let mut engine = ActionReviewEngine::default();
    let proposal = engine.propose(&actor, input, now).unwrap();
    let receipt = engine
        .review(&actor, proposal.proposal_id, UserChoice::AllowOnce, now)
        .unwrap()
        .unwrap();
    let mut initial = EncryptedActionLedger::open(&db, &actor.owner, &key).unwrap();
    initial.record_proposal(&proposal).unwrap();
    initial.record_approval(&proposal, &receipt).unwrap();
    drop(initial);

    // Reconstruct a v2 database in a disposable temp directory.
    let raw_key = key
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(&format!("PRAGMA key = \"x'{raw_key}'\";"))
        .unwrap();
    conn.execute_batch("DROP TABLE review_rejection; PRAGMA user_version=2;")
        .unwrap();
    drop(conn);

    let mut migrated = EncryptedActionLedger::open(&db, &actor.owner, &key).unwrap();
    assert_eq!(
        migrated.status(proposal.proposal_id).unwrap(),
        ReviewStatus::Approved
    );
    migrated.claim(&proposal, &receipt, now).unwrap();
    migrated
        .finish(proposal.proposal_id, now, Some("mock-email:qa"))
        .unwrap();
    assert_eq!(
        migrated.status(proposal.proposal_id).unwrap(),
        ReviewStatus::Succeeded
    );
    assert_eq!(
        migrated
            .audit(proposal.proposal_id)
            .unwrap()
            .iter()
            .map(|x| x.event.as_str())
            .collect::<Vec<_>>(),
        ["proposed", "approved", "claimed", "succeeded"],
    );
}
