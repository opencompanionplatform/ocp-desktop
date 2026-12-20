//! Sprint 2: inert, deny-by-default Action Review core.
//!
//! This crate does NOT send email, mutate files, call MCP or execute tools.
//! A future authenticated Kernel adapter alone may call execute_once with an
//! approved receipt and narrowly-scoped effect handler. No renderer/model
//! payload may create TrustedActor or decide its own risk/permissions.
//! Pending audit lives IN MEMORY: persistence + OS consent UI are exit gates.
#![forbid(unsafe_code)]

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use uuid::Uuid;

pub mod durable;
pub mod email_assistant;
pub mod os_keystore;

pub const PROPOSAL_SCHEMA: &str = "ocp.action-proposal/1";
pub const RECEIPT_SCHEMA: &str = "ocp.action-approval/1";
pub const POLICY_VERSION: &str = "ocp.action-policy/1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewError {
    Denied,
    NotFound,
    Expired,
    AlreadyUsed,
    OwnerMismatch,
    IdempotencyConflict,
    InvalidInput,
}
impl std::fmt::Display for ReviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Action Review rejected: {self:?}")
    }
}
impl std::error::Error for ReviewError {}

/// Created by the trusted Kernel only AFTER Cloud /v1/me and OS peer
/// verification. Never decode one of these directly from untrusted JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustedActor {
    pub owner: String,
    pub task_id: Uuid,
    pub skill_id: Option<String>,
    pub tool_id: Option<String>,
    pub source: ActionSource,
}
impl TrustedActor {
    pub fn from_verified_kernel(
        owner: &str,
        task_id: Uuid,
        skill_id: Option<&str>,
        source: ActionSource,
    ) -> Result<Self, ReviewError> {
        if !nonblank(owner, 160)
            || task_id.is_nil()
            || skill_id.is_some_and(|skill| !nonblank(skill, 128))
        {
            return Err(ReviewError::InvalidInput);
        }
        Ok(Self {
            owner: owner.into(),
            task_id,
            skill_id: skill_id.map(str::to_owned),
            tool_id: None,
            source,
        })
    }
    /// Attribution is host-verifiable provenance only. It never grants the
    /// named MCP/Skill additional rights.
    pub fn with_host_verified_tool(mut self, tool: &str) -> Result<Self, ReviewError> {
        if !nonblank(tool, 128) {
            return Err(ReviewError::InvalidInput);
        }
        self.tool_id = Some(tool.to_owned());
        Ok(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ActionSource {
    User,
    Agent,
    Skill,
    Mcp,
    Proactive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Risk {
    R0,
    R1,
    R2,
    R3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PolicyDecision {
    Allow,
    Ask,
    Deny,
}

/// The untrusted wire/request shape. No actor, owner, declared risk,
/// grant, "approved", token or policy decision is accepted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProposalInput {
    pub capability: String,
    pub action: String,
    pub resource: String,
    pub parameters: Value,
    pub reason: String,
    pub idempotency_key: String,
    pub expires_at: DateTime<Utc>,
}

/// The Kernel authoritative classifier is the sole source of effective risk.
/// An optional skill manifest's declared risk has NO authority in this policy.
pub trait PolicyEngine {
    fn classify(&self, capability: &str, action: &str) -> Option<Risk>;
    fn evaluate(&self, risk: Risk) -> PolicyDecision;
    fn version(&self) -> &'static str;
}

pub struct DefaultPolicy;
impl PolicyEngine for DefaultPolicy {
    fn classify(&self, capability: &str, action: &str) -> Option<Risk> {
        match (capability, action) {
            ("document.draft", "document.draft") => Some(Risk::R0),
            ("email.draft", "email.draft") => Some(Risk::R1),
            ("email.send", "email.send") => Some(Risk::R2),
            ("filesystem.write", "filesystem.write") => Some(Risk::R2),
            ("filesystem.delete", "filesystem.delete") => Some(Risk::R3),
            _ => None,
        }
    }
    fn evaluate(&self, risk: Risk) -> PolicyDecision {
        match risk {
            Risk::R0 => PolicyDecision::Allow, // inert text drafting only
            Risk::R1 | Risk::R2 | Risk::R3 => PolicyDecision::Ask,
        }
    }
    fn version(&self) -> &'static str {
        POLICY_VERSION
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionProposal {
    pub schema: &'static str,
    pub proposal_id: Uuid,
    pub actor: TrustedActor,
    pub capability: String,
    pub action: String,
    pub resource: String,
    pub parameters: Value,
    pub reason: String,
    pub idempotency_key: String,
    /// False by default for all externally observable side effects.
    pub reversible: bool,
    pub risk: Risk,
    pub policy: &'static str,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub trace_id: Uuid,
    /// A SHA-256 of the FULL canonical proposal; never of its rendered UI only.
    pub fingerprint: String,
}
impl ActionProposal {
    fn fingerprint(&self) -> Result<String, ReviewError> {
        let mut payload = self.clone();
        payload.fingerprint.clear();
        let bytes = serde_json::to_vec(&payload).map_err(|_| ReviewError::InvalidInput)?;
        Ok(format!("{:x}", Sha256::digest(&bytes)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum UserChoice {
    AllowOnce,
    AlwaysAllow,
    Deny,
    CancelTask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReviewStatus {
    Pending,
    Denied,
    Approved,
    Claimed,
    Succeeded,
    OutcomeUnknown,
}

/// Receipt is NOT user-settable JSON: only this engine mints it after a
/// host-authenticated explicit decision, and binds all proposal fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalReceipt {
    pub schema: &'static str,
    pub proposal_id: Uuid,
    pub fingerprint: String,
    pub owner: String,
    pub choice: UserChoice,
    pub policy_version: &'static str,
    pub approved_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub approved_scope: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEvent {
    pub occurred_at: DateTime<Utc>,
    pub proposal_id: Uuid,
    pub owner: String,
    pub task_id: Uuid,
    pub capability: String,
    pub risk: Risk,
    pub policy: PolicyDecision,
    pub event: &'static str,
    pub result_reference: Option<String>,
}
struct Record {
    proposal: ActionProposal,
    decision: PolicyDecision,
    status: ReviewStatus,
    receipt: Option<ApprovalReceipt>,
}

/// No Executor handle is exposed. execute_once checks the receipt, scope,
/// owner, expiry and revocation, then claims the action BEFORE invoking the
/// effect callback. Unknown/crashed effect results MUST NOT be retried blindly.
/// This in-memory broker is Sprint 2 foundation, NOT production durable dedupe.
pub struct ActionReviewEngine<P: PolicyEngine = DefaultPolicy> {
    policy: P,
    proposals: HashMap<Uuid, Record>,
    keys: HashMap<(String, String), Uuid>,
    audit: Vec<AuditEvent>,
    revoked_owners: Vec<String>,
}

impl Default for ActionReviewEngine<DefaultPolicy> {
    fn default() -> Self {
        Self::new(DefaultPolicy)
    }
}
impl<P: PolicyEngine> ActionReviewEngine<P> {
    pub fn new(policy: P) -> Self {
        Self {
            policy,
            proposals: HashMap::new(),
            keys: HashMap::new(),
            audit: Vec::new(),
            revoked_owners: Vec::new(),
        }
    }
    fn active(&self, owner: &str) -> Result<(), ReviewError> {
        if self.revoked_owners.iter().any(|entry| entry == owner) {
            Err(ReviewError::Denied)
        } else {
            Ok(())
        }
    }
    pub fn propose(
        &mut self,
        actor: &TrustedActor,
        request: ProposalInput,
        now: DateTime<Utc>,
    ) -> Result<ActionProposal, ReviewError> {
        self.active(&actor.owner)?;
        validate(&request, now)?;
        let risk = self
            .policy
            .classify(&request.capability, &request.action)
            .ok_or(ReviewError::Denied)?;
        if !resource_within_catalog(&request.action, &request.resource) {
            return Err(ReviewError::Denied);
        }
        let decision = self.policy.evaluate(risk);
        if decision == PolicyDecision::Deny {
            return Err(ReviewError::Denied);
        }
        let key = (actor.owner.clone(), request.idempotency_key.clone());
        if let Some(id) = self.keys.get(&key).copied() {
            let old = &self.proposals[&id].proposal;
            if old.actor == *actor
                && old.capability == request.capability
                && old.action == request.action
                && old.resource == request.resource
                && old.parameters == request.parameters
                && old.reason == request.reason
                && old.expires_at == request.expires_at
            {
                return Ok(old.clone());
            }
            return Err(ReviewError::IdempotencyConflict);
        }
        let mut proposal = ActionProposal {
            schema: PROPOSAL_SCHEMA,
            proposal_id: Uuid::new_v4(),
            actor: actor.clone(),
            capability: request.capability,
            action: request.action,
            resource: request.resource,
            parameters: request.parameters,
            reason: request.reason,
            idempotency_key: request.idempotency_key.clone(),
            reversible: risk <= Risk::R1,
            risk,
            policy: self.policy.version(),
            created_at: now,
            expires_at: request.expires_at,
            trace_id: Uuid::new_v4(),
            fingerprint: String::new(),
        };
        proposal.fingerprint = proposal.fingerprint()?;
        self.audit.push(AuditEvent {
            occurred_at: now,
            proposal_id: proposal.proposal_id,
            owner: actor.owner.clone(),
            task_id: actor.task_id,
            capability: proposal.capability.clone(),
            risk,
            policy: decision,
            event: "proposed",
            result_reference: None,
        });
        self.keys.insert(key, proposal.proposal_id);
        self.proposals.insert(
            proposal.proposal_id,
            Record {
                proposal: proposal.clone(),
                status: ReviewStatus::Pending,
                decision,
                receipt: None,
            },
        );
        Ok(proposal)
    }
    pub fn review(
        &mut self,
        actor: &TrustedActor,
        id: Uuid,
        choice: UserChoice,
        now: DateTime<Utc>,
    ) -> Result<Option<ApprovalReceipt>, ReviewError> {
        self.active(&actor.owner)?;
        let record = self.proposals.get_mut(&id).ok_or(ReviewError::NotFound)?;
        if record.proposal.actor != *actor {
            return Err(ReviewError::OwnerMismatch);
        }
        if record.proposal.expires_at <= now {
            return Err(ReviewError::Expired);
        }
        if record.status != ReviewStatus::Pending {
            return Err(ReviewError::AlreadyUsed);
        }
        if record.proposal.fingerprint != record.proposal.fingerprint()? {
            return Err(ReviewError::Denied);
        }
        if record.decision == PolicyDecision::Deny {
            return Err(ReviewError::Denied);
        }
        if choice == UserChoice::AlwaysAllow {
            // Any persistent grant requires independent scope and user
            // controls. Never treat high-risk approval as a blanket grant.
            return Err(ReviewError::Denied);
        }
        if matches!(choice, UserChoice::Deny | UserChoice::CancelTask) {
            record.status = ReviewStatus::Denied;
            self.audit
                .push(Self::audit_for(record, now, "denied", None));
            return Ok(None);
        }
        if record.decision != PolicyDecision::Ask {
            return Err(ReviewError::Denied);
        }
        let receipt = ApprovalReceipt {
            schema: RECEIPT_SCHEMA,
            proposal_id: id,
            fingerprint: record.proposal.fingerprint.clone(),
            owner: actor.owner.clone(),
            choice,
            policy_version: self.policy.version(),
            approved_at: now,
            expires_at: record.proposal.expires_at,
            approved_scope: format!(
                "{}:{}",
                record.proposal.capability, record.proposal.resource
            ),
        };
        record.receipt = Some(receipt.clone());
        record.status = ReviewStatus::Approved;
        self.audit
            .push(Self::audit_for(record, now, "approved", None));
        Ok(Some(receipt))
    }

    /// Intentional one-use *in-process* call; never binds to untrusted
    /// renderer/tool executor. Production requires persistent claim-before-
    /// effect/receipt storage to survive a Kernel restart.
    pub fn execute_once<T, F>(
        &mut self,
        actor: &TrustedActor,
        id: Uuid,
        receipt: &ApprovalReceipt,
        now: DateTime<Utc>,
        effect: F,
    ) -> Result<T, ReviewError>
    where
        F: FnOnce(&ActionProposal) -> Result<(T, String), ReviewError>,
    {
        self.active(&actor.owner)?;
        let record = self.proposals.get_mut(&id).ok_or(ReviewError::NotFound)?;
        if record.proposal.actor != *actor {
            return Err(ReviewError::OwnerMismatch);
        }
        if record.proposal.expires_at <= now {
            return Err(ReviewError::Expired);
        }
        if record.status != ReviewStatus::Approved {
            return Err(ReviewError::AlreadyUsed);
        }
        if record.receipt.as_ref() != Some(receipt)
            || receipt.proposal_id != id
            || receipt.fingerprint != record.proposal.fingerprint
            || record.proposal.fingerprint != record.proposal.fingerprint()?
            || receipt.owner != actor.owner
            || receipt.policy_version != self.policy.version()
            || receipt.expires_at <= now
            || receipt.choice != UserChoice::AllowOnce
        {
            return Err(ReviewError::Denied);
        }
        // IMPORTANT: claim before any externally observable side effect.
        record.status = ReviewStatus::Claimed;
        self.audit
            .push(Self::audit_for(record, now, "claimed", None));
        match effect(&record.proposal) {
            Ok((value, reference)) => {
                if !nonblank(&reference, 160) {
                    // Even a malformed receipt cannot permit a second run;
                    // the effect has already happened (or outcome is unknown).
                    record.status = ReviewStatus::OutcomeUnknown;
                    self.audit
                        .push(Self::audit_for(record, now, "outcome-unknown", None));
                    return Err(ReviewError::Denied);
                }
                record.status = ReviewStatus::Succeeded;
                self.audit
                    .push(Self::audit_for(record, now, "succeeded", Some(reference)));
                Ok(value)
            }
            Err(_) => {
                // Outcome could be unknown: block retry, require reconciliation.
                record.status = ReviewStatus::OutcomeUnknown;
                self.audit
                    .push(Self::audit_for(record, now, "outcome-unknown", None));
                Err(ReviewError::Denied)
            }
        }
    }
    /// Crash-safe authorization path for effectful executors. The encrypted
    /// SQLCipher ledger commits a one-shot claim BEFORE invoking the callback.
    /// A failure after a successful external action leaves a claimed/outcome-
    /// unknown record; it will never blindly replay the side effect.
    ///
    /// Call only from the host-authenticated Kernel Capability Broker, never
    /// directly from Agent, Skill, MCP, LLM, Renderer, or user-authored JSON.
    pub fn execute_once_durable<T, F>(
        &mut self,
        ledger: &mut durable::EncryptedActionLedger,
        actor: &TrustedActor,
        id: Uuid,
        receipt: &ApprovalReceipt,
        now: DateTime<Utc>,
        effect: F,
    ) -> Result<T, ReviewError>
    where
        F: FnOnce(&ActionProposal) -> Result<(T, String), ReviewError>,
    {
        let (proposal, status) = self.get(actor, id)?;
        if status != ReviewStatus::Approved {
            return Err(ReviewError::AlreadyUsed);
        }
        if proposal.expires_at <= now {
            return Err(ReviewError::Expired);
        }
        ledger.claim(proposal, receipt, now)?;
        let mut external_result_reference: Option<String> = None;
        let outcome = self.execute_once(actor, id, receipt, now, |p| {
            let (value, reference) = effect(p)?;
            external_result_reference = Some(reference.clone());
            Ok((value, reference))
        });
        // Even if journal finalization fails, the committed claimed state
        // survives restart and blocks another effect invocation.
        ledger.finish(
            id,
            now,
            if outcome.is_ok() {
                external_result_reference.as_deref()
            } else {
                None
            },
        )?;
        outcome
    }

    /// Read-only review data for a verified Kernel Cloud principal. No
    /// decision or execution rights; action owner is always read from the
    /// stored proposal, NEVER asserted by the Agent Task request.
    pub fn proposal_for_owner(
        &self,
        owner: &str,
        id: Uuid,
    ) -> Result<&ActionProposal, ReviewError> {
        self.active(owner)?;
        let record = self.proposals.get(&id).ok_or(ReviewError::NotFound)?;
        if record.proposal.actor.owner != owner {
            return Err(ReviewError::OwnerMismatch);
        }
        Ok(&record.proposal)
    }

    pub fn get(
        &self,
        actor: &TrustedActor,
        id: Uuid,
    ) -> Result<(&ActionProposal, ReviewStatus), ReviewError> {
        self.active(&actor.owner)?;
        let record = self.proposals.get(&id).ok_or(ReviewError::NotFound)?;
        if record.proposal.actor != *actor {
            return Err(ReviewError::OwnerMismatch);
        }
        Ok((&record.proposal, record.status))
    }
    pub fn audit_for_verified_actor(
        &self,
        actor: &TrustedActor,
    ) -> Result<Vec<&AuditEvent>, ReviewError> {
        self.active(&actor.owner)?;
        Ok(self
            .audit
            .iter()
            .filter(|event| event.owner == actor.owner && event.task_id == actor.task_id)
            .collect())
    }
    /// Called on logout/account switch/revoked host lease. No new review or
    /// effect can begin. Production must persist and signal active workers.
    pub fn revoke_owner(&mut self, owner: &str) {
        if !self.revoked_owners.iter().any(|entry| entry == owner) {
            self.revoked_owners.push(owner.to_owned());
        }
    }
    fn audit_for(
        record: &Record,
        now: DateTime<Utc>,
        event: &'static str,
        result_reference: Option<String>,
    ) -> AuditEvent {
        AuditEvent {
            occurred_at: now,
            proposal_id: record.proposal.proposal_id,
            owner: record.proposal.actor.owner.clone(),
            task_id: record.proposal.actor.task_id,
            capability: record.proposal.capability.clone(),
            risk: record.proposal.risk,
            policy: record.decision,
            event,
            result_reference,
        }
    }
}
/// Reject secret-bearing parameters even when nested under arrays or maps.
/// Depth is bounded because the request itself is bounded to 8 KiB.
fn contains_sensitive_key(value: &Value, depth: usize) -> bool {
    if depth > 16 {
        return true;
    }
    match value {
        Value::Object(map) => map.iter().any(|(key, child)| {
            let lower = key.to_ascii_lowercase();
            [
                "token",
                "secret",
                "password",
                "authorization",
                "credential",
                "apikey",
                "accesskey",
            ]
            .iter()
            .any(|part| lower.contains(part))
                || contains_sensitive_key(child, depth + 1)
        }),
        Value::Array(items) => items
            .iter()
            .any(|item| contains_sensitive_key(item, depth + 1)),
        _ => false,
    }
}

fn resource_within_catalog(action: &str, resource: &str) -> bool {
    if !nonblank(resource, 512) {
        return false;
    }
    match action {
        "document.draft" => resource.starts_with("workspace:"),
        "email.draft" | "email.send" => resource.starts_with("mailbox:"),
        "filesystem.write" | "filesystem.delete" => resource.starts_with("user-selected:"),
        _ => false,
    }
}

fn nonblank(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.len() <= max && !s.chars().any(char::is_control)
}
fn validate(req: &ProposalInput, now: DateTime<Utc>) -> Result<(), ReviewError> {
    if !nonblank(&req.capability, 64)
        || !nonblank(&req.action, 64)
        || !nonblank(&req.resource, 512)
        || !nonblank(&req.reason, 1024)
        || !nonblank(&req.idempotency_key, 128)
        || req.expires_at <= now
        || req.expires_at > now + Duration::minutes(15)
        || !req.parameters.is_object()
    {
        return Err(ReviewError::InvalidInput);
    }
    let encoded = serde_json::to_vec(&req.parameters).map_err(|_| ReviewError::InvalidInput)?;
    if encoded.len() > 8_192 || contains_sensitive_key(&req.parameters, 0) {
        return Err(ReviewError::InvalidInput);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn actor(owner: &str) -> TrustedActor {
        TrustedActor::from_verified_kernel(
            owner,
            Uuid::new_v4(),
            Some("email-assistant"),
            ActionSource::Skill,
        )
        .unwrap()
    }
    fn request(cap: &str, action: &str, key: &str, now: DateTime<Utc>) -> ProposalInput {
        ProposalInput {
            capability: cap.into(),
            action: action.into(),
            resource: "mailbox:qa-drafts".into(),
            parameters: serde_json::json!({"to":"qa@example.invalid","subject":"QA only"}),
            reason: "User requested a draft/approval".into(),
            idempotency_key: key.into(),
            expires_at: now + Duration::minutes(3),
        }
    }
    #[test]
    fn unknown_or_forged_policy_is_denied() {
        let now = Utc::now();
        let mut engine = ActionReviewEngine::default();
        let a = actor("owner-a");
        assert_eq!(
            engine
                .propose(&a, request("email.send", "model.exec", "1", now), now)
                .unwrap_err(),
            ReviewError::Denied
        );
        assert_eq!(
            engine
                .propose(&a, request("mcp.admin", "email.send", "2", now), now)
                .unwrap_err(),
            ReviewError::Denied
        );
        let forged = r#"{"capability":"email.send","action":"email.send","resource":"x","reason":"x","parameters":{},"idempotencyKey":"x","expiresAt":"2026-12-12T01:00:00Z","risk":"R0"}"#;
        assert!(serde_json::from_str::<ProposalInput>(forged).is_err());
    }
    #[test]
    fn risk_is_runtime_authoritative_and_high_risk_never_auto_granted() {
        let now = Utc::now();
        let mut engine = ActionReviewEngine::default();
        let a = actor("owner-a");
        for (cap, action, risk) in [
            ("document.draft", "document.draft", Risk::R0),
            ("email.draft", "email.draft", Risk::R1),
            ("email.send", "email.send", Risk::R2),
            ("filesystem.delete", "filesystem.delete", Risk::R3),
        ] {
            let mut input = request(cap, action, action, now);
            if action == "document.draft" {
                input.resource = "workspace:preview".into();
            }
            if action.starts_with("filesystem.") {
                input.resource = "user-selected:/QA/preview".into();
            }
            let p = engine.propose(&a, input, now).unwrap();
            assert_eq!(p.risk, risk);
            assert_eq!(
                engine.review(&a, p.proposal_id, UserChoice::AlwaysAllow, now),
                Err(ReviewError::Denied)
            );
        }
    }
    #[test]
    fn approval_receipt_is_bound_to_exact_actor_and_one_action() {
        let now = Utc::now();
        let mut engine = ActionReviewEngine::default();
        let a = actor("owner-a");
        let p = engine
            .propose(&a, request("email.send", "email.send", "once", now), now)
            .unwrap();
        let b = actor("owner-b");
        assert_eq!(
            engine.review(&b, p.proposal_id, UserChoice::AllowOnce, now),
            Err(ReviewError::OwnerMismatch)
        );
        let receipt = engine
            .review(&a, p.proposal_id, UserChoice::AllowOnce, now)
            .unwrap()
            .unwrap();
        let mut called = 0;
        assert_eq!(
            engine.execute_once(&a, p.proposal_id, &receipt, now, |_| {
                called += 1;
                Ok((42, "qa-executor-result-1".into()))
            }),
            Ok(42)
        );
        assert_eq!(called, 1);
        assert_eq!(
            engine.execute_once(&a, p.proposal_id, &receipt, now, |_| {
                called += 1;
                Ok((42, "duplicate".into()))
            }),
            Err(ReviewError::AlreadyUsed)
        );
        assert_eq!(called, 1);
        assert_eq!(engine.audit_for_verified_actor(&a).unwrap().len(), 4);
        assert!(engine.audit_for_verified_actor(&b).unwrap().is_empty());
    }
    #[test]
    fn modified_receipt_expiry_and_revocation_fail_closed() {
        let now = Utc::now();
        let mut e = ActionReviewEngine::default();
        let a = actor("owner-a");
        let p = e
            .propose(&a, request("email.send", "email.send", "receipt", now), now)
            .unwrap();
        let good = e
            .review(&a, p.proposal_id, UserChoice::AllowOnce, now)
            .unwrap()
            .unwrap();
        let mut forged = good.clone();
        forged.fingerprint = "0".repeat(64);
        assert_eq!(
            e.execute_once(&a, p.proposal_id, &forged, now, |_| Ok(((), "fake".into()))),
            Err(ReviewError::Denied)
        );
        assert_eq!(
            e.execute_once(
                &a,
                p.proposal_id,
                &good,
                now + Duration::minutes(4),
                |_| Ok(((), "late".into()))
            ),
            Err(ReviewError::Expired)
        );
        e.revoke_owner("owner-a");
        assert_eq!(
            e.execute_once(&a, p.proposal_id, &good, now, |_| Ok(((), "logout".into()))),
            Err(ReviewError::Denied)
        );
    }
    #[test]
    fn dedupe_and_unknown_execution_outcome_prevent_double_send() {
        let now = Utc::now();
        let mut e = ActionReviewEngine::default();
        let a = actor("qa");
        let req = request("email.send", "email.send", "same", now);
        let p = e.propose(&a, req.clone(), now).unwrap();
        assert_eq!(e.propose(&a, req, now).unwrap().proposal_id, p.proposal_id);
        assert_eq!(
            e.propose(&a, request("email.draft", "email.draft", "same", now), now)
                .unwrap_err(),
            ReviewError::IdempotencyConflict
        );
        let receipt = e
            .review(&a, p.proposal_id, UserChoice::AllowOnce, now)
            .unwrap()
            .unwrap();
        let mut called = 0;
        assert_eq!(
            e.execute_once::<(), _>(&a, p.proposal_id, &receipt, now, |_| {
                called += 1;
                Err(ReviewError::Denied)
            }),
            Err(ReviewError::Denied)
        );
        assert_eq!(
            e.get(&a, p.proposal_id).unwrap().1,
            ReviewStatus::OutcomeUnknown
        );
        assert_eq!(
            e.execute_once(&a, p.proposal_id, &receipt, now, |_| {
                called += 1;
                Ok(((), "retry".into()))
            }),
            Err(ReviewError::AlreadyUsed)
        );
        assert_eq!(called, 1);
    }
    #[test]
    fn approved_effect_executes_once_through_durable_sqlcipher_claim() {
        let now = Utc::now();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("review.db");
        let mut key = [0u8; 32];
        getrandom::getrandom(&mut key).unwrap();
        let actor = actor("owner-a");
        let mut engine = ActionReviewEngine::default();
        let proposal = engine
            .propose(
                &actor,
                request("email.send", "email.send", "durable-1", now),
                now,
            )
            .unwrap();
        let mut ledger = durable::EncryptedActionLedger::open(&path, &actor.owner, &key).unwrap();
        ledger.record_proposal(&proposal).unwrap();
        let receipt = engine
            .review(&actor, proposal.proposal_id, UserChoice::AllowOnce, now)
            .unwrap()
            .unwrap();
        ledger.record_approval(&proposal, &receipt).unwrap();
        let mut invoked = 0;
        let value = engine
            .execute_once_durable(
                &mut ledger,
                &actor,
                proposal.proposal_id,
                &receipt,
                now,
                |p| {
                    invoked += 1;
                    assert_eq!(p.action, "email.send");
                    Ok((7, "simulated-mail-send-not-actually-sent".into()))
                },
            )
            .unwrap();
        assert_eq!(value, 7);
        assert_eq!(invoked, 1);
        assert_eq!(
            ledger.status(proposal.proposal_id).unwrap(),
            ReviewStatus::Succeeded
        );
        drop(ledger);
        let mut resumed = durable::EncryptedActionLedger::open(&path, &actor.owner, &key).unwrap();
        assert_eq!(
            resumed.claim(&proposal, &receipt, now),
            Err(ReviewError::AlreadyUsed)
        );
        assert_eq!(
            engine.execute_once_durable(
                &mut resumed,
                &actor,
                proposal.proposal_id,
                &receipt,
                now,
                |_| {
                    invoked += 1;
                    Ok((8, "duplicate".into()))
                }
            ),
            Err(ReviewError::AlreadyUsed)
        );
        assert_eq!(invoked, 1);
        assert_eq!(resumed.audit(proposal.proposal_id).unwrap().len(), 4);
    }

    #[test]
    fn denies_sensitive_input_and_missing_scope() {
        let now = Utc::now();
        let a = actor("qa");
        let mut e = ActionReviewEngine::default();
        let mut q = request("email.send", "email.send", "k", now);
        q.parameters = serde_json::json!({"payload":{"headers":[{"accessToken":"secret"}]}});
        assert_eq!(
            e.propose(&a, q, now).unwrap_err(),
            ReviewError::InvalidInput
        );
        let mut q = request("email.send", "email.send", "k", now);
        q.resource.clear();
        assert_eq!(
            e.propose(&a, q, now).unwrap_err(),
            ReviewError::InvalidInput
        );
    }
}
