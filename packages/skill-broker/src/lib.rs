//! OCP Phase 6.6 capability broker.
//!
//! The broker turns the static `ocp.skill.json` machine-policy ceiling into
//! runtime authorization. It never executes tools itself and never interprets
//! `SKILL.md`, MCP text, web content, or model output as authority.
//!
//! Flow:
//! machine-policy ceiling -> consent requirement -> runtime grant -> one-shot
//! execution permit -> permit consumption -> audit.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt;

use ocp_skill_capability::{CapabilityManifest, CapabilityRequest, PolicyDeny, RiskClass};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsentRequirement {
    None,
    UserChoice,
    EveryAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsentChoice {
    Deny,
    AllowOnce,
    AllowSession,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorizationSource {
    MachinePolicy,
    AllowOnce,
    SessionGrant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentPrompt {
    id: u64,
    skill_id: String,
    request: CapabilityRequest,
    risk: RiskClass,
    requirement: ConsentRequirement,
}

impl ConsentPrompt {
    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    #[must_use]
    pub fn skill_id(&self) -> &str {
        &self.skill_id
    }

    #[must_use]
    pub fn request(&self) -> &CapabilityRequest {
        &self.request
    }

    #[must_use]
    pub fn risk(&self) -> RiskClass {
        self.risk
    }

    #[must_use]
    pub fn requirement(&self) -> ConsentRequirement {
        self.requirement
    }
}

/// One-shot capability permit. Fields are intentionally private so execution
/// backends cannot mint permits themselves. Callers must hand the permit back
/// to `CapabilityBroker::consume_permit` immediately before the operation.
#[derive(Debug, PartialEq, Eq)]
pub struct ExecutionPermit {
    id: u64,
    skill_id: String,
    request: CapabilityRequest,
    risk: RiskClass,
    source: AuthorizationSource,
    generation: u64,
}

impl ExecutionPermit {
    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    #[must_use]
    pub fn skill_id(&self) -> &str {
        &self.skill_id
    }

    #[must_use]
    pub fn request(&self) -> &CapabilityRequest {
        &self.request
    }

    #[must_use]
    pub fn risk(&self) -> RiskClass {
        self.risk
    }

    #[must_use]
    pub fn source(&self) -> AuthorizationSource {
        self.source
    }
}

/// Proof that the broker re-checked a permit immediately before execution.
/// This value is also one-shot and is intended to be moved into the backend.
#[derive(Debug, PartialEq, Eq)]
pub struct AuthorizedCall {
    skill_id: String,
    request: CapabilityRequest,
    risk: RiskClass,
    source: AuthorizationSource,
}

impl AuthorizedCall {
    #[must_use]
    pub fn skill_id(&self) -> &str {
        &self.skill_id
    }

    #[must_use]
    pub fn request(&self) -> &CapabilityRequest {
        &self.request
    }

    #[must_use]
    pub fn risk(&self) -> RiskClass {
        self.risk
    }

    #[must_use]
    pub fn source(&self) -> AuthorizationSource {
        self.source
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum BrokerDecision {
    Allowed(ExecutionPermit),
    ConsentRequired(ConsentPrompt),
    Denied(BrokerDeny),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrokerDeny {
    UnknownSkill(String),
    OutsideMachinePolicy(PolicyDeny),
    UserDenied,
    InvalidConsentScope {
        risk: RiskClass,
        choice: ConsentChoice,
    },
    UnknownPrompt(u64),
    StalePrompt(u64),
    StalePermit(u64),
}

impl fmt::Display for BrokerDeny {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownSkill(skill_id) => write!(f, "unknown skill: {skill_id}"),
            Self::OutsideMachinePolicy(error) => {
                write!(f, "machine policy denied request: {error}")
            }
            Self::UserDenied => write!(f, "user denied capability request"),
            Self::InvalidConsentScope { risk, choice } => {
                write!(
                    f,
                    "consent choice {choice:?} is not valid for {risk:?} risk"
                )
            }
            Self::UnknownPrompt(id) => write!(f, "unknown consent prompt: {id}"),
            Self::StalePrompt(id) => write!(f, "consent prompt was invalidated: {id}"),
            Self::StalePermit(id) => write!(f, "execution permit was invalidated: {id}"),
        }
    }
}

impl std::error::Error for BrokerDeny {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrokerError {
    DuplicateSkill(String),
    InvalidManifest(String),
}

impl fmt::Display for BrokerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateSkill(skill_id) => write!(f, "duplicate skill policy: {skill_id}"),
            Self::InvalidManifest(message) => write!(f, "invalid capability manifest: {message}"),
        }
    }
}

impl std::error::Error for BrokerError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditAction {
    SkillRegistered,
    PolicyDenied,
    ConsentRequired,
    UserDenied,
    SessionGranted,
    PermitIssued,
    PermitConsumed,
    InvalidConsentScope,
    Revoked,
    RevokedAll,
    StalePrompt,
    StalePermit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEvent {
    pub sequence: u64,
    pub skill_id: String,
    pub action: AuditAction,
    pub request: Option<CapabilityRequest>,
    pub risk: Option<RiskClass>,
}

#[derive(Debug, Clone)]
struct SessionGrant {
    request: CapabilityRequest,
}

#[derive(Debug)]
struct SkillState {
    manifest: CapabilityManifest,
    generation: u64,
    session_grants: Vec<SessionGrant>,
}

#[derive(Debug, Clone)]
struct PendingPrompt {
    skill_id: String,
    request: CapabilityRequest,
    risk: RiskClass,
    requirement: ConsentRequirement,
    generation: u64,
}

#[derive(Debug, Default)]
pub struct CapabilityBroker {
    skills: BTreeMap<String, SkillState>,
    pending: BTreeMap<u64, PendingPrompt>,
    next_id: u64,
    audit: Vec<AuditEvent>,
}

impl CapabilityBroker {
    #[must_use]
    pub fn new() -> Self {
        Self {
            next_id: 1,
            ..Self::default()
        }
    }

    pub fn register_manifest(&mut self, manifest: CapabilityManifest) -> Result<(), BrokerError> {
        let skill_id = manifest.skill_id.clone();
        manifest
            .validate(&skill_id)
            .map_err(|error| BrokerError::InvalidManifest(error.to_string()))?;
        if self.skills.contains_key(&skill_id) {
            return Err(BrokerError::DuplicateSkill(skill_id));
        }
        self.skills.insert(
            skill_id.clone(),
            SkillState {
                manifest,
                generation: 0,
                session_grants: Vec::new(),
            },
        );
        self.audit(&skill_id, AuditAction::SkillRegistered, None, None);
        Ok(())
    }

    #[must_use]
    pub fn audit_events(&self) -> &[AuditEvent] {
        &self.audit
    }

    #[must_use]
    pub fn consent_requirement(risk: RiskClass) -> ConsentRequirement {
        match risk {
            RiskClass::Low => ConsentRequirement::None,
            RiskClass::Medium => ConsentRequirement::UserChoice,
            RiskClass::High | RiskClass::Critical => ConsentRequirement::EveryAction,
        }
    }

    /// Evaluate one runtime request. This is the only path that can mint an
    /// `ExecutionPermit` without first resolving a consent prompt.
    pub fn authorize(&mut self, skill_id: &str, request: CapabilityRequest) -> BrokerDecision {
        let Some(state) = self.skills.get(skill_id) else {
            self.audit(skill_id, AuditAction::PolicyDenied, Some(request), None);
            return BrokerDecision::Denied(BrokerDeny::UnknownSkill(skill_id.to_owned()));
        };

        let risk = match state.manifest.check_ceiling(&request) {
            Ok(risk) => risk,
            Err(error) => {
                self.audit(skill_id, AuditAction::PolicyDenied, Some(request), None);
                return BrokerDecision::Denied(BrokerDeny::OutsideMachinePolicy(error));
            }
        };

        let requirement = Self::consent_requirement(risk);
        if requirement == ConsentRequirement::None {
            return self.issue_permit(skill_id, request, risk, AuthorizationSource::MachinePolicy);
        }

        if requirement == ConsentRequirement::UserChoice
            && state
                .session_grants
                .iter()
                .any(|grant| grant.request == request)
        {
            return self.issue_permit(skill_id, request, risk, AuthorizationSource::SessionGrant);
        }

        if let Some((id, existing)) = self.pending.iter().find(|(_, pending)| {
            pending.skill_id == skill_id
                && pending.request == request
                && pending.generation == state.generation
        }) {
            return BrokerDecision::ConsentRequired(ConsentPrompt {
                id: *id,
                skill_id: skill_id.to_owned(),
                request,
                risk: existing.risk,
                requirement: existing.requirement,
            });
        }

        let generation = state.generation;
        let prompt_id = self.allocate_id();
        self.pending.insert(
            prompt_id,
            PendingPrompt {
                skill_id: skill_id.to_owned(),
                request: request.clone(),
                risk,
                requirement,
                generation,
            },
        );
        self.audit(
            skill_id,
            AuditAction::ConsentRequired,
            Some(request.clone()),
            Some(risk),
        );
        BrokerDecision::ConsentRequired(ConsentPrompt {
            id: prompt_id,
            skill_id: skill_id.to_owned(),
            request,
            risk,
            requirement,
        })
    }

    /// Resolve one prompt. Medium-risk capabilities may be granted for the
    /// current session; High/Critical capabilities are deliberately per-action
    /// and accept `AllowOnce` only.
    pub fn resolve_consent(&mut self, prompt_id: u64, choice: ConsentChoice) -> BrokerDecision {
        let Some(prompt) = self.pending.remove(&prompt_id) else {
            return BrokerDecision::Denied(BrokerDeny::UnknownPrompt(prompt_id));
        };

        let Some(state) = self.skills.get(&prompt.skill_id) else {
            return BrokerDecision::Denied(BrokerDeny::UnknownSkill(prompt.skill_id));
        };
        if state.generation != prompt.generation {
            self.audit(
                &prompt.skill_id,
                AuditAction::StalePrompt,
                Some(prompt.request),
                Some(prompt.risk),
            );
            return BrokerDecision::Denied(BrokerDeny::StalePrompt(prompt_id));
        }

        if let Err(error) = state.manifest.check_ceiling(&prompt.request) {
            self.audit(
                &prompt.skill_id,
                AuditAction::PolicyDenied,
                Some(prompt.request),
                Some(prompt.risk),
            );
            return BrokerDecision::Denied(BrokerDeny::OutsideMachinePolicy(error));
        }

        match choice {
            ConsentChoice::Deny => {
                self.audit(
                    &prompt.skill_id,
                    AuditAction::UserDenied,
                    Some(prompt.request),
                    Some(prompt.risk),
                );
                BrokerDecision::Denied(BrokerDeny::UserDenied)
            }
            ConsentChoice::AllowOnce => self.issue_permit(
                &prompt.skill_id,
                prompt.request,
                prompt.risk,
                AuthorizationSource::AllowOnce,
            ),
            ConsentChoice::AllowSession if prompt.requirement == ConsentRequirement::UserChoice => {
                let state = self
                    .skills
                    .get_mut(&prompt.skill_id)
                    .expect("skill checked above");
                if !state
                    .session_grants
                    .iter()
                    .any(|grant| grant.request == prompt.request)
                {
                    state.session_grants.push(SessionGrant {
                        request: prompt.request.clone(),
                    });
                }
                self.audit(
                    &prompt.skill_id,
                    AuditAction::SessionGranted,
                    Some(prompt.request.clone()),
                    Some(prompt.risk),
                );
                self.issue_permit(
                    &prompt.skill_id,
                    prompt.request,
                    prompt.risk,
                    AuthorizationSource::SessionGrant,
                )
            }
            ConsentChoice::AllowSession => {
                self.audit(
                    &prompt.skill_id,
                    AuditAction::InvalidConsentScope,
                    Some(prompt.request),
                    Some(prompt.risk),
                );
                BrokerDecision::Denied(BrokerDeny::InvalidConsentScope {
                    risk: prompt.risk,
                    choice,
                })
            }
        }
    }

    /// Final re-check immediately before execution. Consumes the permit so it
    /// cannot be replayed. Any revocation after issue increments the skill
    /// generation and invalidates outstanding permits.
    pub fn consume_permit(
        &mut self,
        permit: ExecutionPermit,
    ) -> Result<AuthorizedCall, BrokerDeny> {
        let Some(state) = self.skills.get(&permit.skill_id) else {
            return Err(BrokerDeny::UnknownSkill(permit.skill_id));
        };
        if state.generation != permit.generation {
            self.audit(
                &permit.skill_id,
                AuditAction::StalePermit,
                Some(permit.request),
                Some(permit.risk),
            );
            return Err(BrokerDeny::StalePermit(permit.id));
        }
        if let Err(error) = state.manifest.check_ceiling(&permit.request) {
            self.audit(
                &permit.skill_id,
                AuditAction::PolicyDenied,
                Some(permit.request),
                Some(permit.risk),
            );
            return Err(BrokerDeny::OutsideMachinePolicy(error));
        }

        self.audit(
            &permit.skill_id,
            AuditAction::PermitConsumed,
            Some(permit.request.clone()),
            Some(permit.risk),
        );
        Ok(AuthorizedCall {
            skill_id: permit.skill_id,
            request: permit.request,
            risk: permit.risk,
            source: permit.source,
        })
    }

    /// Revoke one exact session capability and invalidate all outstanding
    /// permits/prompts for that skill. Coarse generation invalidation is
    /// intentionally fail-safe; callers simply re-authorize unaffected work.
    pub fn revoke(&mut self, skill_id: &str, request: &CapabilityRequest) -> bool {
        let Some(state) = self.skills.get_mut(skill_id) else {
            return false;
        };
        let before = state.session_grants.len();
        state
            .session_grants
            .retain(|grant| grant.request != *request);
        state.generation = state.generation.saturating_add(1);
        self.pending
            .retain(|_, prompt| !(prompt.skill_id == skill_id && prompt.request == *request));
        let removed = state.session_grants.len() != before;
        self.audit(skill_id, AuditAction::Revoked, Some(request.clone()), None);
        removed
    }

    /// Clear all session grants and pending prompts for one skill and invalidate
    /// every outstanding permit for it.
    pub fn revoke_all(&mut self, skill_id: &str) -> bool {
        let Some(state) = self.skills.get_mut(skill_id) else {
            return false;
        };
        let had_state = !state.session_grants.is_empty()
            || self
                .pending
                .values()
                .any(|prompt| prompt.skill_id == skill_id);
        state.session_grants.clear();
        state.generation = state.generation.saturating_add(1);
        self.pending.retain(|_, prompt| prompt.skill_id != skill_id);
        self.audit(skill_id, AuditAction::RevokedAll, None, None);
        had_state
    }

    fn issue_permit(
        &mut self,
        skill_id: &str,
        request: CapabilityRequest,
        risk: RiskClass,
        source: AuthorizationSource,
    ) -> BrokerDecision {
        let generation = self
            .skills
            .get(skill_id)
            .expect("permit can only be issued for registered skill")
            .generation;
        let permit_id = self.allocate_id();
        self.audit(
            skill_id,
            AuditAction::PermitIssued,
            Some(request.clone()),
            Some(risk),
        );
        BrokerDecision::Allowed(ExecutionPermit {
            id: permit_id,
            skill_id: skill_id.to_owned(),
            request,
            risk,
            source,
            generation,
        })
    }

    fn allocate_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    fn audit(
        &mut self,
        skill_id: &str,
        action: AuditAction,
        request: Option<CapabilityRequest>,
        risk: Option<RiskClass>,
    ) {
        let sequence = self.audit.len() as u64 + 1;
        self.audit.push(AuditEvent {
            sequence,
            skill_id: skill_id.to_owned(),
            action,
            request,
            risk,
        });
    }
}
