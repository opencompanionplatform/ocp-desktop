//! SQLCipher-only durable approval, audit and claim-before-effect journal.
//!
//! A Kernel must retrieve its 32-byte *separate review DB key* from an OS
//! keystore; never use this module with user-provided keys or share a key
//! from an unrelated profile. Independent of installed stable local.65.
use crate::{ActionProposal, ApprovalReceipt, ReviewError, ReviewStatus, POLICY_VERSION};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DurableAuditEvent {
    pub seq: i64,
    pub proposal_id: String,
    pub occurred_at: DateTime<Utc>,
    pub event: String,
    pub result_reference: Option<String>,
}

/// A single verified owner/session supplies this store. This module NEVER
/// provides user identity itself. The owner and key must be OS-authenticated.
pub struct EncryptedActionLedger {
    conn: Connection,
    owner: String,
}

impl EncryptedActionLedger {
    pub fn open(path: &Path, owner: &str, key: &[u8; 32]) -> Result<Self, ReviewError> {
        if owner.trim().is_empty() || owner.len() > 160 || key.iter().all(|b| *b == 0) {
            return Err(ReviewError::InvalidInput);
        }
        let existing = path.exists();
        let conn = Connection::open(path).map_err(|_| ReviewError::Denied)?;
        // MUST set SQLCipher key before touching encrypted database pages.
        let mut hex = zeroize::Zeroizing::new(String::with_capacity(64));
        for byte in key {
            use std::fmt::Write as _;
            write!(&mut *hex, "{byte:02x}").map_err(|_| ReviewError::Denied)?;
        }
        let pragma = zeroize::Zeroizing::new(format!("PRAGMA key = \"x'{}'\";", hex.as_str()));
        conn.execute_batch(&pragma)
            .map_err(|_| ReviewError::Denied)?;
        drop(pragma);
        drop(hex);
        conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |_| Ok(()))
            .map_err(|_| ReviewError::Denied)?;
        conn.busy_timeout(std::time::Duration::from_millis(3000))
            .map_err(|_| ReviewError::Denied)?;
        conn.execute_batch(
            "PRAGMA foreign_keys=ON;PRAGMA journal_mode=WAL;PRAGMA secure_delete=ON;",
        )
        .map_err(|_| ReviewError::Denied)?;
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(|_| ReviewError::Denied)?;
        if existing && version != 2 && version != 3 {
            return Err(ReviewError::Denied);
        }
        if !existing {
            let tables:i64=conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                [],|r|r.get(0),
            ).map_err(|_|ReviewError::Denied)?;
            if tables != 0 {
                return Err(ReviewError::Denied);
            }
            conn.execute_batch(r#"
                BEGIN IMMEDIATE;
                CREATE TABLE review_metadata(owner TEXT NOT NULL);
                CREATE TABLE review_proposal(
                  proposal_id TEXT PRIMARY KEY,
                  owner TEXT NOT NULL,
                  fingerprint TEXT NOT NULL,
                  proposal_json TEXT NOT NULL,
                  receipt_json TEXT,
                  state TEXT NOT NULL CHECK(state IN ('pending','approved','claimed','succeeded','outcome-unknown'))
                );
                CREATE TABLE review_audit(
                  seq INTEGER PRIMARY KEY,
                  proposal_id TEXT NOT NULL REFERENCES review_proposal(proposal_id),
                  owner TEXT NOT NULL,
                  occurred_at TEXT NOT NULL,
                  event TEXT NOT NULL,
                  result_reference TEXT
                );
                CREATE TABLE review_rejection(
                  proposal_id TEXT PRIMARY KEY REFERENCES review_proposal(proposal_id),
                  owner TEXT NOT NULL,
                  choice TEXT NOT NULL CHECK(choice IN ('deny','cancel-task')),
                  occurred_at TEXT NOT NULL
                );
                PRAGMA user_version=3;
                COMMIT;
            "#).map_err(|_|ReviewError::Denied)?;
            conn.execute(
                "INSERT INTO review_metadata(owner) VALUES (?1)",
                params![owner],
            )
            .map_err(|_| ReviewError::Denied)?;
        }
        let actual: String = conn
            .query_row("SELECT owner FROM review_metadata LIMIT 1", [], |r| {
                r.get(0)
            })
            .map_err(|_| ReviewError::Denied)?;
        if actual != owner {
            return Err(ReviewError::OwnerMismatch);
        }
        if existing && version == 2 {
            // Additive migration preserves existing receipts and claims.
            conn.execute_batch(
                r#"
                BEGIN IMMEDIATE;
                CREATE TABLE IF NOT EXISTS review_rejection(
                  proposal_id TEXT PRIMARY KEY REFERENCES review_proposal(proposal_id),
                  owner TEXT NOT NULL,
                  choice TEXT NOT NULL CHECK(choice IN ('deny','cancel-task')),
                  occurred_at TEXT NOT NULL
                );
                PRAGMA user_version=3;
                COMMIT;
            "#,
            )
            .map_err(|_| ReviewError::Denied)?;
        }
        // Cross-restart proposal idempotency, independent of in-memory maps.
        conn.execute_batch(
            "CREATE UNIQUE INDEX IF NOT EXISTS review_proposal_key
             ON review_proposal(owner, json_extract(proposal_json, '$.idempotencyKey'));",
        )
        .map_err(|_| ReviewError::Denied)?;
        Ok(Self {
            conn,
            owner: owner.into(),
        })
    }
    /// Opens an EXISTING SQLCipher v3 ledger for forensic audit without
    /// migrating the schema, creating a profile, or granting any action.
    /// A caller must independently verify the Windows principal, Cloud owner,
    /// and Task/proposal binding. This constructor never uses a key sent by
    /// the renderer or agent.
    pub fn open_existing_read_only(
        path: &Path,
        owner: &str,
        key: &[u8; 32],
    ) -> Result<Self, ReviewError> {
        use rusqlite::OpenFlags;
        if !path.is_file()
            || owner.trim().is_empty()
            || owner.len() > 160
            || key.iter().all(|byte| *byte == 0)
        {
            return Err(ReviewError::Denied);
        }
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|_| ReviewError::Denied)?;
        let mut hex = zeroize::Zeroizing::new(String::with_capacity(64));
        for byte in key {
            use std::fmt::Write as _;
            write!(&mut *hex, "{byte:02x}").map_err(|_| ReviewError::Denied)?;
        }
        let pragma = zeroize::Zeroizing::new(format!("PRAGMA key = \"x'{}'\";", hex.as_str()));
        conn.execute_batch(&pragma)
            .map_err(|_| ReviewError::Denied)?;
        drop(pragma);
        drop(hex);
        conn.execute_batch("PRAGMA query_only=ON;")
            .map_err(|_| ReviewError::Denied)?;
        conn.busy_timeout(std::time::Duration::from_millis(3000))
            .map_err(|_| ReviewError::Denied)?;
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(|_| ReviewError::Denied)?;
        if version != 3 {
            return Err(ReviewError::Denied);
        }
        let actual: String = conn
            .query_row("SELECT owner FROM review_metadata LIMIT 1", [], |r| {
                r.get(0)
            })
            .map_err(|_| ReviewError::Denied)?;
        if actual != owner {
            return Err(ReviewError::OwnerMismatch);
        }
        Ok(Self {
            conn,
            owner: owner.into(),
        })
    }
    fn assert_owner(&self, owner: &str) -> Result<(), ReviewError> {
        if self.owner != owner {
            Err(ReviewError::OwnerMismatch)
        } else {
            Ok(())
        }
    }
    pub fn record_proposal(&mut self, p: &ActionProposal) -> Result<(), ReviewError> {
        self.assert_owner(&p.actor.owner)?;
        if p.fingerprint != p.fingerprint()? {
            return Err(ReviewError::Denied);
        }
        let encoded = serde_json::to_string(p).map_err(|_| ReviewError::Denied)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| ReviewError::Denied)?;
        let previous: Option<(String, String)> = tx
            .query_row(
                "SELECT fingerprint,proposal_json FROM review_proposal WHERE proposal_id=?1",
                params![p.proposal_id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|_| ReviewError::Denied)?;
        if let Some((digest, json)) = previous {
            if digest != p.fingerprint || json != encoded {
                return Err(ReviewError::IdempotencyConflict);
            }
        } else {
            tx.execute(
                "INSERT INTO review_proposal(proposal_id,owner,fingerprint,proposal_json,state) VALUES (?1,?2,?3,?4,'pending')",
                params![p.proposal_id.to_string(),self.owner,p.fingerprint,encoded],
            ).map_err(|_|ReviewError::IdempotencyConflict)?;
            tx.execute(
                "INSERT INTO review_audit(proposal_id,owner,occurred_at,event) VALUES (?1,?2,?3,'proposed')",
                params![p.proposal_id.to_string(),self.owner,p.created_at.to_rfc3339()],
            ).map_err(|_|ReviewError::Denied)?;
        }
        tx.commit().map_err(|_| ReviewError::Denied)
    }
    pub fn record_approval(
        &mut self,
        p: &ActionProposal,
        receipt: &ApprovalReceipt,
    ) -> Result<(), ReviewError> {
        self.assert_owner(&p.actor.owner)?;
        if receipt.proposal_id != p.proposal_id
            || receipt.fingerprint != p.fingerprint
            || p.fingerprint != p.fingerprint()?
            || receipt.owner != self.owner
            || receipt.policy_version != POLICY_VERSION
            || receipt.expires_at != p.expires_at
            || receipt.approved_scope != format!("{}:{}", p.capability, p.resource)
            || receipt.choice != crate::UserChoice::AllowOnce
        {
            return Err(ReviewError::Denied);
        }
        let encoded = serde_json::to_string(receipt).map_err(|_| ReviewError::Denied)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| ReviewError::Denied)?;
        let count = tx
            .execute(
                "UPDATE review_proposal SET state='approved',receipt_json=?1
            WHERE proposal_id=?2 AND owner=?3 AND fingerprint=?4 AND state='pending'
            AND NOT EXISTS (SELECT 1 FROM review_rejection WHERE proposal_id=?2 AND owner=?3)",
                params![
                    encoded,
                    p.proposal_id.to_string(),
                    self.owner,
                    p.fingerprint
                ],
            )
            .map_err(|_| ReviewError::Denied)?;
        if count != 1 {
            return Err(ReviewError::AlreadyUsed);
        }
        tx.execute("INSERT INTO review_audit(proposal_id,owner,occurred_at,event) VALUES (?1,?2,?3,'approved')",
            params![p.proposal_id.to_string(),self.owner,receipt.approved_at.to_rfc3339()]
        ).map_err(|_|ReviewError::Denied)?;
        tx.commit().map_err(|_| ReviewError::Denied)
    }
    /// Persist a terminal rejection, independently of any in-memory session.
    pub fn record_rejection(
        &mut self,
        p: &ActionProposal,
        choice: crate::UserChoice,
        now: DateTime<Utc>,
    ) -> Result<(), ReviewError> {
        self.assert_owner(&p.actor.owner)?;
        if !matches!(
            choice,
            crate::UserChoice::Deny | crate::UserChoice::CancelTask
        ) || p.fingerprint != p.fingerprint()?
        {
            return Err(ReviewError::Denied);
        }
        let choice_text = if choice == crate::UserChoice::Deny {
            "deny"
        } else {
            "cancel-task"
        };
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| ReviewError::Denied)?;
        let pending: i64 = tx.query_row(
            "SELECT COUNT(*) FROM review_proposal WHERE proposal_id=?1 AND owner=?2 AND fingerprint=?3 AND state='pending'",
            params![p.proposal_id.to_string(), self.owner, p.fingerprint], |r| r.get(0)
        ).map_err(|_| ReviewError::Denied)?;
        if pending != 1 {
            return Err(ReviewError::AlreadyUsed);
        }
        tx.execute(
            "INSERT INTO review_rejection(proposal_id,owner,choice,occurred_at) VALUES (?1,?2,?3,?4)",
            params![p.proposal_id.to_string(), self.owner, choice_text, now.to_rfc3339()],
        ).map_err(|_| ReviewError::AlreadyUsed)?;
        tx.execute(
            "INSERT INTO review_audit(proposal_id,owner,occurred_at,event) VALUES (?1,?2,?3,?4)",
            params![
                p.proposal_id.to_string(),
                self.owner,
                now.to_rfc3339(),
                choice_text
            ],
        )
        .map_err(|_| ReviewError::Denied)?;
        tx.commit().map_err(|_| ReviewError::Denied)
    }

    /// The durable crash barrier. The caller MUST pass an independently
    /// validated receipt from the active Kernel Action Review session.
    pub fn claim(
        &mut self,
        p: &ActionProposal,
        receipt: &ApprovalReceipt,
        now: DateTime<Utc>,
    ) -> Result<(), ReviewError> {
        self.assert_owner(&p.actor.owner)?;
        if now >= receipt.expires_at
            || receipt.expires_at != p.expires_at
            || receipt.fingerprint != p.fingerprint
            || receipt.owner != self.owner
            || receipt.approved_scope != format!("{}:{}", p.capability, p.resource)
            || receipt.choice != crate::UserChoice::AllowOnce
            || receipt.policy_version != POLICY_VERSION
            || p.fingerprint != p.fingerprint()?
        {
            return Err(ReviewError::Denied);
        }
        let signed = serde_json::to_string(receipt).map_err(|_| ReviewError::Denied)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| ReviewError::Denied)?;
        let affected = tx
            .execute(
                "UPDATE review_proposal SET state='claimed' WHERE
             proposal_id=?1 AND owner=?2 AND fingerprint=?3
             AND receipt_json=?4 AND state='approved'",
                params![p.proposal_id.to_string(), self.owner, p.fingerprint, signed],
            )
            .map_err(|_| ReviewError::Denied)?;
        if affected != 1 {
            return Err(ReviewError::AlreadyUsed);
        }
        tx.execute("INSERT INTO review_audit(proposal_id,owner,occurred_at,event) VALUES (?1,?2,?3,'claimed')",
            params![p.proposal_id.to_string(),self.owner,now.to_rfc3339()]
        ).map_err(|_|ReviewError::Denied)?;
        tx.commit().map_err(|_| ReviewError::Denied)
    }
    pub fn finish(
        &mut self,
        proposal_id: uuid::Uuid,
        now: DateTime<Utc>,
        result_reference: Option<&str>,
    ) -> Result<(), ReviewError> {
        let reference = result_reference.filter(|s| !s.trim().is_empty() && s.len() <= 160);
        let state = if reference.is_some() {
            "succeeded"
        } else {
            "outcome-unknown"
        };
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| ReviewError::Denied)?;
        let affected=tx.execute(
            "UPDATE review_proposal SET state=?1 WHERE proposal_id=?2 AND owner=?3 AND state='claimed'",
            params![state,proposal_id.to_string(),self.owner],
        ).map_err(|_|ReviewError::Denied)?;
        if affected != 1 {
            return Err(ReviewError::AlreadyUsed);
        }
        tx.execute(
            "INSERT INTO review_audit(proposal_id,owner,occurred_at,event,result_reference) VALUES (?1,?2,?3,?4,?5)",
            params![proposal_id.to_string(),self.owner,now.to_rfc3339(),state,reference],
        ).map_err(|_|ReviewError::Denied)?;
        tx.commit().map_err(|_| ReviewError::Denied)
    }
    /// Read-only owner-scoped view for recovered approvals after Kernel
    /// restart. Does not deserialize a TrustedActor or mint any grant.
    /// Caller must separately verify Task ownership in its active lease.
    pub fn owner_scoped_proposal_snapshot(
        &self,
        proposal_id: uuid::Uuid,
    ) -> Result<serde_json::Value, ReviewError> {
        let raw: Option<(String, String)> = self.conn.query_row(
            "SELECT fingerprint,proposal_json FROM review_proposal WHERE owner=?1 AND proposal_id=?2",
            params![self.owner, proposal_id.to_string()],
            |r| Ok((r.get(0)?,r.get(1)?)),
        ).optional().map_err(|_| ReviewError::Denied)?;
        let (digest, encoded) = raw.ok_or(ReviewError::NotFound)?;
        if encoded.len() > 16_384 {
            return Err(ReviewError::Denied);
        }
        let value: serde_json::Value =
            serde_json::from_str(&encoded).map_err(|_| ReviewError::Denied)?;
        if value["fingerprint"] != digest
            || value["proposalId"] != proposal_id.to_string()
            || value["actor"]["owner"] != self.owner
        {
            return Err(ReviewError::Denied);
        }
        Ok(value)
    }
    pub fn status(&self, proposal_id: uuid::Uuid) -> Result<ReviewStatus, ReviewError> {
        let denied: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM review_rejection WHERE proposal_id=?1 AND owner=?2",
                params![proposal_id.to_string(), self.owner],
                |r| r.get(0),
            )
            .map_err(|_| ReviewError::Denied)?;
        if denied > 0 {
            return Ok(ReviewStatus::Denied);
        }
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT state FROM review_proposal WHERE proposal_id=?1 AND owner=?2",
                params![proposal_id.to_string(), self.owner],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| ReviewError::Denied)?;
        match raw.as_deref() {
            Some("pending") => Ok(ReviewStatus::Pending),
            Some("approved") => Ok(ReviewStatus::Approved),
            Some("claimed") => Ok(ReviewStatus::Claimed),
            Some("succeeded") => Ok(ReviewStatus::Succeeded),
            Some("outcome-unknown") => Ok(ReviewStatus::OutcomeUnknown),
            _ => Err(ReviewError::NotFound),
        }
    }
    pub fn audit(&self, proposal_id: uuid::Uuid) -> Result<Vec<DurableAuditEvent>, ReviewError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT seq,proposal_id,occurred_at,event,result_reference FROM review_audit
             WHERE owner=?1 AND proposal_id=?2 ORDER BY seq",
            )
            .map_err(|_| ReviewError::Denied)?;
        let rows = stmt
            .query_map(params![self.owner, proposal_id.to_string()], |r| {
                let time: String = r.get(2)?;
                let timestamp = DateTime::parse_from_rfc3339(&time)
                    .map_err(|_| rusqlite::Error::InvalidQuery)?
                    .with_timezone(&Utc);
                Ok(DurableAuditEvent {
                    seq: r.get(0)?,
                    proposal_id: r.get(1)?,
                    occurred_at: timestamp,
                    event: r.get(3)?,
                    result_reference: r.get(4)?,
                })
            })
            .map_err(|_| ReviewError::Denied)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|_| ReviewError::Denied)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ActionReviewEngine, ActionSource, DefaultPolicy, ProposalInput, TrustedActor, UserChoice,
    };
    use chrono::Duration;

    fn fixture() -> (TrustedActor, ProposalInput, DateTime<Utc>) {
        let now = Utc::now();
        (
            TrustedActor::from_verified_kernel(
                "cloud-profile-qa",
                uuid::Uuid::new_v4(),
                Some("email-assistant"),
                ActionSource::Skill,
            )
            .unwrap(),
            ProposalInput {
                capability: "email.send".into(),
                action: "email.send".into(),
                resource: "mailbox:qa".into(),
                parameters: serde_json::json!({"to":"nobody@example.invalid"}),
                reason: "Authorized test".into(),
                idempotency_key: "email-1".into(),
                expires_at: now + Duration::minutes(3),
            },
            now,
        )
    }
    fn key() -> [u8; 32] {
        let mut key = [0u8; 32];
        getrandom::getrandom(&mut key).unwrap();
        key
    }

    #[test]
    fn sqlcipher_reopen_durable_claim_prevents_double_send_after_crash() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("approvals.db");
        let key = key();
        let (actor, request, now) = fixture();
        let mut engine = ActionReviewEngine::new(DefaultPolicy);
        let proposal = engine.propose(&actor, request, now).unwrap();
        let receipt = engine
            .review(&actor, proposal.proposal_id, UserChoice::AllowOnce, now)
            .unwrap()
            .unwrap();
        let mut first = EncryptedActionLedger::open(&db, &actor.owner, &key).unwrap();
        first.record_proposal(&proposal).unwrap();
        first.record_approval(&proposal, &receipt).unwrap();
        first.claim(&proposal, &receipt, now).unwrap();
        drop(first); // Simulates loss of the process after an effect was attempted
        let mut restarted = EncryptedActionLedger::open(&db, &actor.owner, &key).unwrap();
        assert_eq!(
            restarted.status(proposal.proposal_id).unwrap(),
            ReviewStatus::Claimed
        );
        assert_eq!(
            restarted.claim(&proposal, &receipt, now),
            Err(ReviewError::AlreadyUsed)
        );
        restarted.finish(proposal.proposal_id, now, None).unwrap();
        assert_eq!(
            restarted.status(proposal.proposal_id).unwrap(),
            ReviewStatus::OutcomeUnknown
        );
        assert_eq!(restarted.audit(proposal.proposal_id).unwrap().len(), 4);
        drop(restarted);
        let bytes = std::fs::read(&db).unwrap();
        assert!(!bytes.starts_with(b"SQLite format 3"));
        assert!(!bytes
            .windows(b"nobody@example.invalid".len())
            .any(|part| part == b"nobody@example.invalid"));
        assert!(EncryptedActionLedger::open(&db, "wrong-owner", &key).is_err());
        assert!(EncryptedActionLedger::open(&db, &actor.owner, &[7u8; 32]).is_err());
    }
    #[test]
    fn receipt_tampering_and_double_claim_rejected_even_if_memory_forgotten() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("review.db");
        let (actor, req, now) = fixture();
        let mut engine = ActionReviewEngine::default();
        let p = engine.propose(&actor, req, now).unwrap();
        let receipt = engine
            .review(&actor, p.proposal_id, UserChoice::AllowOnce, now)
            .unwrap()
            .unwrap();
        let mut ledger = EncryptedActionLedger::open(&db, &actor.owner, &key()).unwrap();
        ledger.record_proposal(&p).unwrap();
        ledger.record_approval(&p, &receipt).unwrap();
        let mut tampered = receipt.clone();
        tampered.fingerprint = "0".repeat(64);
        assert_eq!(ledger.claim(&p, &tampered, now), Err(ReviewError::Denied));
        ledger.claim(&p, &receipt, now).unwrap();
        assert_eq!(
            ledger.claim(&p, &receipt, now),
            Err(ReviewError::AlreadyUsed)
        );
        ledger
            .finish(p.proposal_id, now, Some("qa-sent-reference"))
            .unwrap();
        assert_eq!(
            ledger
                .audit(p.proposal_id)
                .unwrap()
                .last()
                .unwrap()
                .result_reference
                .as_deref(),
            Some("qa-sent-reference")
        );
    }
}
