//! Offline Email Assistant reference: text-only draft and audited MOCK send.
//! NO SMTP, Gmail, Microsoft Graph, network client or production Executor.
//! The native-desktop confirmation callback must be provided by trusted Kernel
//! host code; a renderer/Agent/Skill/MCP message MUST NOT supply it.
use crate::{
    durable::EncryptedActionLedger, ActionProposal, ActionReviewEngine, ActionSource,
    ApprovalReceipt, DefaultPolicy, ProposalInput, ReviewError, Risk, TrustedActor, UserChoice,
};
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalEmailDraft {
    pub to: String,
    pub subject: String,
    pub body: String,
}
fn misleading_directional_char(ch: char) -> bool {
    matches!(ch,
        '\u{200e}' | '\u{200f}' | '\u{2028}' | '\u{2029}'
        | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}
impl LocalEmailDraft {
    /// A draft is a local text preview, NOT a mailbox write or send grant.
    pub fn compose(to: &str, subject: &str, body: &str) -> Result<Self, ReviewError> {
        let to = to.trim();
        let subject = subject.trim();
        let body = body.trim();
        if to.is_empty()
            || to.len() > 254
            || to.contains(['\r', '\n', ' ', '<', '>'])
            || to.chars().any(misleading_directional_char)
            || !to.contains('@')
            || subject.is_empty()
            || subject.len() > 160
            || subject
                .chars()
                .any(|ch| ch.is_control() || misleading_directional_char(ch))
            || body.is_empty()
            || body.len() > 16_384
            || body.contains('\0')
        {
            return Err(ReviewError::InvalidInput);
        }
        Ok(Self {
            to: to.to_owned(),
            subject: subject.to_owned(),
            body: body.to_owned(),
        })
    }
    fn digest(&self) -> String {
        let mut hasher = Sha256::new();
        for field in [&self.to, &self.subject, &self.body] {
            hasher.update((field.len() as u64).to_be_bytes());
            hasher.update(field.as_bytes());
        }
        format!("{:x}", hasher.finalize())
    }
    pub fn local_preview(&self) -> String {
        format!(
            "To: {}\nSubject: {}\n\n{}",
            self.to, self.subject, self.body
        )
    }
}

/// A host-authenticated Kernel uses this coordinator after obtaining OS peer
/// identity and Cloud owner. It does not itself authenticate Desktop gestures.
/// The sole approval entry point takes a native confirmation CALLBACK, not a
/// boolean from JSON. Production must bind that callback to OS native UI.
pub struct EmailAssistantMockFlow {
    engine: ActionReviewEngine<DefaultPolicy>,
    ledger: EncryptedActionLedger,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SimulatedSendReceipt {
    pub simulated: bool,
    pub proposal_id: Uuid,
    pub result_reference: String,
    pub external_delivery: bool,
}
impl EmailAssistantMockFlow {
    pub fn new(ledger: EncryptedActionLedger) -> Self {
        Self {
            engine: ActionReviewEngine::default(),
            ledger,
        }
    }
    pub fn propose_mock_send(
        &mut self,
        actor: &TrustedActor,
        draft: &LocalEmailDraft,
        idempotency_key: &str,
        now: DateTime<Utc>,
    ) -> Result<ActionProposal, ReviewError> {
        // Never let a production recipient enter the simulation harness.
        if !draft.to.to_ascii_lowercase().ends_with("@example.invalid") {
            return Err(ReviewError::Denied);
        }
        let proposal = self.engine.propose(
            actor,
            ProposalInput {
                capability: "email.send".into(),
                action: "email.send".into(),
                resource: "mailbox:mock-only".into(),
                parameters: json!({
                    "to": draft.to,
                    "subject": draft.subject,
                    "bodySha256": draft.digest(),
                    "simulationOnly": true,
                }),
                reason: "Simulated Email Assistant send — no external delivery".into(),
                idempotency_key: idempotency_key.into(),
                expires_at: now + Duration::minutes(3),
            },
            now,
        )?;
        if proposal.risk != Risk::R2 {
            return Err(ReviewError::Denied);
        }
        // Persistence precedes showing a consent dialog.
        self.ledger.record_proposal(&proposal)?;
        Ok(proposal)
    }

    /// Only the verified host may show a pending proposal to the independent
    /// Native Desktop pipe. This read access grants no approval authority.
    pub fn pending_proposal(
        &self,
        actor: &TrustedActor,
        proposal_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<ActionProposal, ReviewError> {
        let (proposal, status) = self.engine.get(actor, proposal_id)?;
        if status != crate::ReviewStatus::Pending {
            return Err(ReviewError::AlreadyUsed);
        }
        if now >= proposal.expires_at {
            return Err(ReviewError::Expired);
        }
        Ok(proposal.clone())
    }

    /// The caller must invoke an independently authenticated, visible native
    /// desktop user confirmation here. This reference cannot prove user
    /// gesture by itself: Kernel native UI wiring remains a release blocker.
    pub fn review_with_native_desktop_confirmation(
        &mut self,
        actor: &TrustedActor,
        proposal_id: Uuid,
        now: DateTime<Utc>,
        confirm: impl FnOnce(&ActionProposal) -> Result<UserChoice, ReviewError>,
    ) -> Result<Option<ApprovalReceipt>, ReviewError> {
        let (proposal, _) = self.engine.get(actor, proposal_id)?;
        let proposal = proposal.clone();
        if proposal.expires_at <= now {
            return Err(ReviewError::Expired);
        }
        let choice = confirm(&proposal)?;
        let receipt = self.engine.review(actor, proposal_id, choice, now)?;
        match &receipt {
            Some(receipt) => self.ledger.record_approval(&proposal, receipt)?,
            None => self.ledger.record_rejection(&proposal, choice, now)?,
        }
        Ok(receipt)
    }

    /// Reference-only mock. Even if a caller supplies a receipt, the engine
    /// checks owner + exact fingerprint + scope + policy + expiry, and SQLCipher
    /// commits its one-shot claim before the simulation callback runs.
    pub fn simulate_send(
        &mut self,
        actor: &TrustedActor,
        proposal_id: Uuid,
        receipt: &ApprovalReceipt,
        now: DateTime<Utc>,
    ) -> Result<SimulatedSendReceipt, ReviewError> {
        self.engine.execute_once_durable(
            &mut self.ledger,
            actor,
            proposal_id,
            receipt,
            now,
            |proposal| {
                if proposal.actor.source != ActionSource::Skill
                    && proposal.actor.source != ActionSource::Agent
                    && proposal.actor.source != ActionSource::User
                {
                    return Err(ReviewError::Denied);
                }
                if proposal.action != "email.send"
                    || proposal.capability != "email.send"
                    || proposal.risk != Risk::R2
                    || proposal.resource != "mailbox:mock-only"
                    || proposal.parameters.get("simulationOnly") != Some(&json!(true))
                    || !proposal
                        .parameters
                        .get("to")
                        .and_then(|v| v.as_str())
                        .is_some_and(|to| to.to_ascii_lowercase().ends_with("@example.invalid"))
                {
                    return Err(ReviewError::Denied);
                }
                let reference = format!("mock-email:{}", proposal.proposal_id);
                Ok((
                    SimulatedSendReceipt {
                        simulated: true,
                        proposal_id: proposal.proposal_id,
                        result_reference: reference.clone(),
                        external_delivery: false,
                    },
                    reference,
                ))
            },
        )
    }
    pub fn audit(
        &self,
        proposal_id: Uuid,
    ) -> Result<Vec<crate::durable::DurableAuditEvent>, ReviewError> {
        self.ledger.audit(proposal_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::UserChoice;
    use std::cell::Cell;

    fn fixture() -> (
        tempfile::TempDir,
        EmailAssistantMockFlow,
        TrustedActor,
        DateTime<Utc>,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let mut key = [0u8; 32];
        getrandom::getrandom(&mut key).unwrap();
        let ledger =
            EncryptedActionLedger::open(&temp.path().join("audit.db"), "qa", &key).unwrap();
        let actor = TrustedActor::from_verified_kernel(
            "qa",
            Uuid::new_v4(),
            Some("email-assistant"),
            ActionSource::Skill,
        )
        .unwrap();
        (temp, EmailAssistantMockFlow::new(ledger), actor, Utc::now())
    }
    #[test]
    fn draft_is_local_only_no_send_grant_and_no_external_delivery() {
        let d =
            LocalEmailDraft::compose("review@example.invalid", "QA Draft", "Hello team").unwrap();
        assert!(d.local_preview().contains("Hello team"));
        assert!(
            LocalEmailDraft::compose("a@example.invalid", "subject\r\nBcc: x", "body").is_err()
        );
        assert!(
            LocalEmailDraft::compose("qa@example.invalid", "Approved \u{202e}spoof", "body")
                .is_err()
        );
        assert!(LocalEmailDraft::compose("qa\u{202e}@example.invalid", "Subject", "body").is_err());
        let (_dir, mut flow, actor, now) = fixture();
        assert_eq!(flow.audit(Uuid::new_v4()).unwrap().len(), 0);
        let p = flow.propose_mock_send(&actor, &d, "mock-1", now).unwrap();
        assert_eq!(p.risk, Risk::R2);
        assert!(!serde_json::to_string(&p).unwrap().contains("Hello team"));
        assert_eq!(flow.audit(p.proposal_id).unwrap().len(), 1);
    }
    #[test]
    fn trusted_native_confirmation_mints_receipt_then_sqlcipher_audits_mock_send_once() {
        let (_dir, mut flow, actor, now) = fixture();
        let draft =
            LocalEmailDraft::compose("review@example.invalid", "Synthetic", "No send").unwrap();
        let p = flow
            .propose_mock_send(&actor, &draft, "one-shot", now)
            .unwrap();
        let confirmed = Cell::new(0);
        let receipt = flow
            .review_with_native_desktop_confirmation(&actor, p.proposal_id, now, |shown| {
                assert_eq!(shown.fingerprint, p.fingerprint);
                assert_eq!(shown.risk, Risk::R2);
                confirmed.set(confirmed.get() + 1);
                Ok(UserChoice::AllowOnce)
            })
            .unwrap()
            .unwrap();
        assert_eq!(confirmed.get(), 1);
        let result = flow
            .simulate_send(&actor, p.proposal_id, &receipt, now)
            .unwrap();
        assert!(result.simulated);
        assert!(!result.external_delivery);
        assert!(result.result_reference.starts_with("mock-email:"));
        assert_eq!(
            flow.audit(p.proposal_id)
                .unwrap()
                .iter()
                .map(|x| x.event.as_str())
                .collect::<Vec<_>>(),
            ["proposed", "approved", "claimed", "succeeded"],
        );
        assert_eq!(
            flow.simulate_send(&actor, p.proposal_id, &receipt, now),
            Err(ReviewError::AlreadyUsed)
        );
    }
    #[test]
    fn no_consent_or_denial_means_no_claim_and_durable_rejection() {
        let (_dir, mut flow, actor, now) = fixture();
        let draft =
            LocalEmailDraft::compose("review@example.invalid", "Synthetic", "No send").unwrap();
        let p = flow.propose_mock_send(&actor, &draft, "deny", now).unwrap();
        let denied = flow
            .review_with_native_desktop_confirmation(&actor, p.proposal_id, now, |_| {
                Ok(UserChoice::Deny)
            })
            .unwrap();
        assert!(denied.is_none());
        assert_eq!(
            flow.audit(p.proposal_id).unwrap().last().unwrap().event,
            "deny"
        );
        assert!(flow
            .review_with_native_desktop_confirmation(&actor, p.proposal_id, now, |_| Ok(
                UserChoice::AllowOnce
            ))
            .is_err());
    }
    #[test]
    fn no_real_recipients_and_no_fake_approval() {
        let (_dir, mut flow, actor, now) = fixture();
        let real = LocalEmailDraft::compose("someone@example.com", "Hi", "Body").unwrap();
        assert_eq!(
            flow.propose_mock_send(&actor, &real, "real", now),
            Err(ReviewError::Denied)
        );
        let mock = LocalEmailDraft::compose("review@example.invalid", "Hi", "Body").unwrap();
        let p = flow.propose_mock_send(&actor, &mock, "mock", now).unwrap();
        let receipt = flow
            .review_with_native_desktop_confirmation(&actor, p.proposal_id, now, |_| {
                Ok(UserChoice::AllowOnce)
            })
            .unwrap()
            .unwrap();
        let other = TrustedActor::from_verified_kernel(
            "other",
            actor.task_id,
            Some("email-assistant"),
            ActionSource::Skill,
        )
        .unwrap();
        assert!(flow
            .simulate_send(&other, p.proposal_id, &receipt, now)
            .is_err());
        assert!(flow
            .simulate_send(&actor, p.proposal_id, &receipt, now + Duration::minutes(4))
            .is_err());
    }
}
