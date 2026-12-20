//! Fail-closed SQLCipher forensic audit on a preexisting disposable DB.
//! QA only: does not establish that a packaged Desktop uses this same ledger.
use chrono::{Duration, Utc};
use ocp_agent_action_review::{
    durable::EncryptedActionLedger, ActionReviewEngine, ActionSource, ProposalInput, ReviewError,
    ReviewStatus, TrustedActor, UserChoice,
};
use serde_json::json;
use uuid::Uuid;

fn fixture() -> (TrustedActor, ProposalInput) {
    let actor = TrustedActor::from_verified_kernel(
        "qa-ledger-owner",
        Uuid::new_v4(),
        Some("email-assistant"),
        ActionSource::Skill,
    )
    .unwrap();
    let input = ProposalInput {
        capability: "email.send".into(),
        action: "email.send".into(),
        resource: "mailbox:mock-only".into(),
        parameters: json!({"to":"qa@example.invalid","simulationOnly":true}),
        reason: "non-delivery read-only forensic QA".into(),
        idempotency_key: Uuid::new_v4().to_string(),
        expires_at: Utc::now() + Duration::minutes(5),
    };
    (actor, input)
}

#[test]
fn existing_read_only_sqlcipher_audit_does_not_mutate_or_mint_a_receipt() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("qa-read-only.db");
    let key = [74u8; 32];
    let (actor, input) = fixture();
    let now = Utc::now();
    let mut engine = ActionReviewEngine::default();
    let proposal = engine.propose(&actor, input, now).unwrap();
    let receipt = engine
        .review(&actor, proposal.proposal_id, UserChoice::AllowOnce, now)
        .unwrap()
        .unwrap();

    let mut writer = EncryptedActionLedger::open(&db, &actor.owner, &key).unwrap();
    writer.record_proposal(&proposal).unwrap();
    writer.record_approval(&proposal, &receipt).unwrap();
    writer.claim(&proposal, &receipt, now).unwrap();
    // Crash window: process disappears after a persisted claim but before effect outcome.
    drop(writer);
    let bytes_before = std::fs::read(&db).unwrap();
    let mut auditor =
        EncryptedActionLedger::open_existing_read_only(&db, &actor.owner, &key).unwrap();
    assert_eq!(
        auditor.status(proposal.proposal_id).unwrap(),
        ReviewStatus::Claimed
    );
    let events_before = auditor.audit(proposal.proposal_id).unwrap();
    assert_eq!(
        events_before
            .iter()
            .map(|x| x.event.as_str())
            .collect::<Vec<_>>(),
        ["proposed", "approved", "claimed"]
    );
    for _ in 0..4 {
        assert_eq!(
            auditor.status(proposal.proposal_id).unwrap(),
            ReviewStatus::Claimed
        );
        assert_eq!(auditor.audit(proposal.proposal_id).unwrap(), events_before);
    }
    assert!(auditor.claim(&proposal, &receipt, now).is_err());
    assert!(auditor.finish(proposal.proposal_id, now, None).is_err());
    assert!(auditor.record_proposal(&proposal).is_err());
    drop(auditor);
    let bytes_after = std::fs::read(&db).unwrap();
    assert_eq!(
        bytes_after, bytes_before,
        "forensic read changed encrypted file"
    );
    let mut after_crash = EncryptedActionLedger::open(&db, &actor.owner, &key).unwrap();
    assert_eq!(
        after_crash.claim(&proposal, &receipt, now),
        Err(ReviewError::AlreadyUsed)
    );
    assert_eq!(
        after_crash.audit(proposal.proposal_id).unwrap(),
        events_before
    );
}

#[test]
fn forensic_reader_rejects_wrong_key_owner_nonexistent_and_legacy() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("forensic.db");
    let key = [17u8; 32];
    assert!(EncryptedActionLedger::open_existing_read_only(&db, "qa-ledger-owner", &key).is_err());
    assert!(!db.exists(), "read-only must not create a new audit DB");
    {
        let _ = EncryptedActionLedger::open(&db, "qa-ledger-owner", &key).unwrap();
    }
    assert!(EncryptedActionLedger::open_existing_read_only(&db, "other-owner", &key).is_err());
    assert!(
        EncryptedActionLedger::open_existing_read_only(&db, "qa-ledger-owner", &[99u8; 32])
            .is_err()
    );
    assert!(
        EncryptedActionLedger::open_existing_read_only(&db, "qa-ledger-owner", &[0u8; 32]).is_err()
    );
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(&format!(
        "PRAGMA key = \"x'{}'\"; PRAGMA user_version=2;",
        key.iter().map(|v| format!("{v:02x}")).collect::<String>()
    ))
    .unwrap();
    drop(conn);
    assert!(
        EncryptedActionLedger::open_existing_read_only(&db, "qa-ledger-owner", &key).is_err(),
        "forensic reader must never silently migrate an old encrypted database"
    );
}
