//! OCP Proactive Engine — Sprint 3.1.
//!
//! Watchers remain event-only. This engine consumes validated EVENT_API
//! envelopes plus metadata-only Trigger Registry registrations and may emit
//! *suggestions* only. It never invokes a Skill, LLM, MCP tool, Action
//! Proposal executor, or any side-effect path.
//!
//! Privacy contract: raw Watcher payloads are never copied into a proactive
//! suggestion. The projection contains only event identity/type/source and
//! registered Skill/action metadata.

#![forbid(unsafe_code)]

use ocp_shared_types::{Envelope, EnvelopeError};
use ocp_trigger_registry::{TriggerMode, TriggerRegistry};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;
use uuid::Uuid;

const SUGGESTION_SCHEMA: &str = "ocp.proactive-suggestion/1";
pub const PREFERENCES_SCHEMA: &str = "ocp.proactive-preferences/1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PrivacyProjection {
    MetadataOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuietHours {
    pub start_minute: u16,
    pub end_minute: u16,
}

impl QuietHours {
    pub fn new(start_minute: u16, end_minute: u16) -> Result<Self, ProactiveError> {
        if start_minute >= 1440 || end_minute >= 1440 || start_minute == end_minute {
            return Err(ProactiveError::InvalidQuietHours {
                start_minute,
                end_minute,
            });
        }
        Ok(Self {
            start_minute,
            end_minute,
        })
    }

    #[must_use]
    pub fn contains(self, minute: u16) -> bool {
        if self.start_minute < self.end_minute {
            (self.start_minute..self.end_minute).contains(&minute)
        } else {
            minute >= self.start_minute || minute < self.end_minute
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProactivePolicy {
    /// Global user opt-in. Default is fail-closed/off.
    pub enabled: bool,
    /// A Skill must be explicitly consented even when proactive mode is on.
    pub allowed_skill_ids: BTreeSet<String>,
    pub quiet_hours: Option<QuietHours>,
    pub cooldown_ms: u64,
    pub suppress_when_do_not_disturb: bool,
    pub suppress_when_session_locked: bool,
    /// Bounds in-session EVENT_API dedupe memory.
    pub max_seen_events: usize,
}

impl Default for ProactivePolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            allowed_skill_ids: BTreeSet::new(),
            quiet_hours: None,
            cooldown_ms: 5 * 60 * 1000,
            suppress_when_do_not_disturb: true,
            suppress_when_session_locked: true,
            max_seen_events: 4096,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProactivePreferences {
    pub schema: String,
    pub enabled: bool,
    #[serde(default)]
    pub allowed_skill_ids: BTreeSet<String>,
    #[serde(default)]
    pub quiet_hours: Option<QuietHours>,
    pub cooldown_ms: u64,
    pub suppress_when_do_not_disturb: bool,
    pub suppress_when_session_locked: bool,
    pub max_seen_events: usize,
}

impl ProactivePreferences {
    #[must_use]
    pub fn from_policy(policy: &ProactivePolicy) -> Self {
        Self {
            schema: PREFERENCES_SCHEMA.to_owned(),
            enabled: policy.enabled,
            allowed_skill_ids: policy.allowed_skill_ids.clone(),
            quiet_hours: policy.quiet_hours,
            cooldown_ms: policy.cooldown_ms,
            suppress_when_do_not_disturb: policy.suppress_when_do_not_disturb,
            suppress_when_session_locked: policy.suppress_when_session_locked,
            max_seen_events: policy.max_seen_events,
        }
    }

    pub fn into_policy(self) -> Result<ProactivePolicy, ProactiveError> {
        if self.schema != PREFERENCES_SCHEMA {
            return Err(ProactiveError::UnsupportedPreferencesSchema(self.schema));
        }
        let policy = ProactivePolicy {
            enabled: self.enabled,
            allowed_skill_ids: self.allowed_skill_ids,
            quiet_hours: self.quiet_hours,
            cooldown_ms: self.cooldown_ms,
            suppress_when_do_not_disturb: self.suppress_when_do_not_disturb,
            suppress_when_session_locked: self.suppress_when_session_locked,
            max_seen_events: self.max_seen_events,
        };
        policy.validate()?;
        Ok(policy)
    }
}

impl ProactivePolicy {
    #[must_use]
    pub fn opt_in(skills: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            enabled: true,
            allowed_skill_ids: skills.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    pub fn validate(&self) -> Result<(), ProactiveError> {
        if self.max_seen_events == 0 {
            return Err(ProactiveError::InvalidDedupeCapacity);
        }
        if let Some(quiet) = self.quiet_hours {
            QuietHours::new(quiet.start_minute, quiet.end_minute)?;
        }
        if self
            .allowed_skill_ids
            .iter()
            .any(|skill_id| skill_id.trim().is_empty())
        {
            return Err(ProactiveError::InvalidSkillConsent);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProactiveContext {
    /// Host monotonic/session clock projection used only for cooldown ordering.
    pub now_ms: u64,
    /// User-local wall-clock minute, 0..=1439, supplied by the host.
    pub local_minute_of_day: u16,
    pub do_not_disturb: bool,
    pub session_locked: bool,
}

impl ProactiveContext {
    #[must_use]
    pub fn available(now_ms: u64, local_minute_of_day: u16) -> Self {
        Self {
            now_ms,
            local_minute_of_day,
            do_not_disturb: false,
            session_locked: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProactiveSuggestion {
    pub schema: String,
    pub suggestion_id: Uuid,
    pub observed_event_id: Uuid,
    pub event_type: String,
    pub event_source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<Uuid>,
    pub skill_id: String,
    pub action_id: String,
    pub created_at_ms: u64,
    pub privacy_projection: PrivacyProjection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SuppressionReason {
    ProactiveDisabled,
    SkillNotConsented,
    QuietHours,
    DoNotDisturb,
    SessionLocked,
    Cooldown,
    AutomaticExecutionBlocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SuppressedTrigger {
    pub skill_id: String,
    pub action_id: String,
    pub reason: SuppressionReason,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProactiveEvaluation {
    pub event_id: Uuid,
    pub duplicate_event: bool,
    pub trigger_count: usize,
    pub suggestions: Vec<ProactiveSuggestion>,
    pub suppressed: Vec<SuppressedTrigger>,
}

#[derive(Debug)]
pub struct ProactiveEngine {
    policy: ProactivePolicy,
    seen_ids: HashSet<Uuid>,
    seen_order: VecDeque<Uuid>,
    last_suggested_ms: HashMap<(String, String), u64>,
}

impl ProactiveEngine {
    pub fn new(policy: ProactivePolicy) -> Result<Self, ProactiveError> {
        policy.validate()?;
        Ok(Self {
            policy,
            seen_ids: HashSet::new(),
            seen_order: VecDeque::new(),
            last_suggested_ms: HashMap::new(),
        })
    }

    #[must_use]
    pub fn policy(&self) -> &ProactivePolicy {
        &self.policy
    }

    pub fn set_policy(&mut self, policy: ProactivePolicy) -> Result<(), ProactiveError> {
        policy.validate()?;
        self.policy = policy;
        while self.seen_order.len() > self.policy.max_seen_events {
            if let Some(id) = self.seen_order.pop_front() {
                self.seen_ids.remove(&id);
            }
        }
        Ok(())
    }

    pub fn evaluate(
        &mut self,
        envelope: &Envelope,
        registry: &TriggerRegistry,
        context: ProactiveContext,
    ) -> Result<ProactiveEvaluation, ProactiveError> {
        envelope
            .validate()
            .map_err(ProactiveError::InvalidEnvelope)?;
        if context.local_minute_of_day >= 1440 {
            return Err(ProactiveError::InvalidLocalMinute(
                context.local_minute_of_day,
            ));
        }

        let triggers = registry.resolve(&envelope.event_type);
        if !self.remember_event(envelope.id) {
            return Ok(ProactiveEvaluation {
                event_id: envelope.id,
                duplicate_event: true,
                trigger_count: triggers.len(),
                suggestions: Vec::new(),
                suppressed: Vec::new(),
            });
        }

        let mut suggestions = Vec::new();
        let mut suppressed = Vec::new();

        for trigger in triggers.iter() {
            if let Some(reason) = self.suppression_reason(trigger, context) {
                suppressed.push(SuppressedTrigger {
                    skill_id: trigger.skill_id.clone(),
                    action_id: trigger.action_id.clone(),
                    reason,
                });
                continue;
            }

            let suggestion = ProactiveSuggestion {
                schema: SUGGESTION_SCHEMA.to_owned(),
                suggestion_id: Uuid::now_v7(),
                observed_event_id: envelope.id,
                event_type: envelope.event_type.clone(),
                event_source: envelope.source.clone(),
                correlation_id: envelope.correlation_id,
                skill_id: trigger.skill_id.clone(),
                action_id: trigger.action_id.clone(),
                created_at_ms: context.now_ms,
                privacy_projection: PrivacyProjection::MetadataOnly,
            };
            self.last_suggested_ms.insert(
                (trigger.skill_id.clone(), trigger.action_id.clone()),
                context.now_ms,
            );
            suggestions.push(suggestion);
        }

        Ok(ProactiveEvaluation {
            event_id: envelope.id,
            duplicate_event: false,
            trigger_count: triggers.len(),
            suggestions,
            suppressed,
        })
    }

    fn suppression_reason(
        &self,
        trigger: &ocp_trigger_registry::TriggerRegistration,
        context: ProactiveContext,
    ) -> Option<SuppressionReason> {
        if !self.policy.enabled {
            return Some(SuppressionReason::ProactiveDisabled);
        }
        if !self.policy.allowed_skill_ids.contains(&trigger.skill_id) {
            return Some(SuppressionReason::SkillNotConsented);
        }
        if self.policy.suppress_when_session_locked && context.session_locked {
            return Some(SuppressionReason::SessionLocked);
        }
        if self.policy.suppress_when_do_not_disturb && context.do_not_disturb {
            return Some(SuppressionReason::DoNotDisturb);
        }
        if self
            .policy
            .quiet_hours
            .is_some_and(|quiet| quiet.contains(context.local_minute_of_day))
        {
            return Some(SuppressionReason::QuietHours);
        }
        if trigger.mode == TriggerMode::AutomaticSafe {
            // Sprint 3 v1 never turns an event into execution. Even metadata
            // previously marked automatic-safe must be re-reviewed later.
            return Some(SuppressionReason::AutomaticExecutionBlocked);
        }
        if let Some(last) = self
            .last_suggested_ms
            .get(&(trigger.skill_id.clone(), trigger.action_id.clone()))
        {
            if context.now_ms.saturating_sub(*last) < self.policy.cooldown_ms {
                return Some(SuppressionReason::Cooldown);
            }
        }
        None
    }

    fn remember_event(&mut self, id: Uuid) -> bool {
        if !self.seen_ids.insert(id) {
            return false;
        }
        self.seen_order.push_back(id);
        while self.seen_order.len() > self.policy.max_seen_events {
            if let Some(oldest) = self.seen_order.pop_front() {
                self.seen_ids.remove(&oldest);
            }
        }
        true
    }
}

#[derive(Debug)]
pub enum ProactiveError {
    InvalidEnvelope(EnvelopeError),
    InvalidLocalMinute(u16),
    InvalidQuietHours { start_minute: u16, end_minute: u16 },
    InvalidDedupeCapacity,
    InvalidSkillConsent,
    UnsupportedPreferencesSchema(String),
}

impl fmt::Display for ProactiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidEnvelope(error) => write!(f, "invalid proactive event: {error}"),
            Self::InvalidLocalMinute(minute) => {
                write!(f, "local minute must be within 0..=1439: {minute}")
            }
            Self::InvalidQuietHours {
                start_minute,
                end_minute,
            } => write!(
                f,
                "quiet hours require two distinct minutes within 0..=1439: {start_minute}..{end_minute}"
            ),
            Self::InvalidDedupeCapacity => {
                write!(f, "proactive event dedupe capacity must be at least one")
            }
            Self::InvalidSkillConsent => write!(f, "proactive Skill consent id must not be empty"),
            Self::UnsupportedPreferencesSchema(schema) => {
                write!(f, "unsupported proactive preferences schema: {schema}")
            }
        }
    }
}

impl std::error::Error for ProactiveError {}
