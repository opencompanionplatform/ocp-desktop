//! Kernel-owned Proactive Companion host — Sprint 3.
//!
//! This module composes the metadata-only Trigger Registry and consent-first
//! Proactive Engine. It emits a presentation-intent event only. It has no LLM,
//! Skill executor, MCP, ActionProposal executor, network or side-effect path.

#![forbid(unsafe_code)]

use chrono::{Local, Timelike};
use ocp_proactive_engine::{
    ProactiveContext, ProactiveEngine, ProactiveError, ProactivePolicy, ProactivePreferences,
    QuietHours,
};
use ocp_shared_types::{Envelope, EnvelopeError};
use ocp_trigger_registry::{
    TriggerMode, TriggerRegistration, TriggerRegistry, TriggerRegistryError,
};
use serde::Deserialize;
use serde_json::json;
use std::{fmt, time::Instant};

pub const PROACTIVE_EVENT_TYPE: &str = "ocp.companion.proactive-suggested";
pub const PREFERENCES_EVENT_TYPE: &str = "ocp.runtime.proactive-preferences-changed";
pub const SOURCE: &str = "ocp-kernel-proactive";
const RUNTIME_SOURCE: &str = "runtime";

fn platform_interruption_state() -> (bool, bool) {
    ocp_windows_notification_context::query().suppression()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RuntimePreferencesUpdate {
    schema: String,
    enabled: bool,
    allowed_skill_ids: Vec<String>,
    quiet_hours_enabled: bool,
    quiet_start_minute: u16,
    quiet_end_minute: u16,
    cooldown_minutes: u16,
    suppress_when_do_not_disturb: bool,
    suppress_when_session_locked: bool,
}

#[derive(Debug)]
pub struct KernelProactiveCompanion {
    engine: ProactiveEngine,
    registry: TriggerRegistry,
    started: Instant,
    do_not_disturb: bool,
    session_locked: bool,
}

impl KernelProactiveCompanion {
    pub fn new(policy: ProactivePolicy) -> Result<Self, KernelProactiveError> {
        Ok(Self {
            engine: ProactiveEngine::new(policy)?,
            registry: TriggerRegistry::new(),
            started: Instant::now(),
            do_not_disturb: false,
            session_locked: false,
        })
    }

    pub fn from_preferences(
        preferences: ProactivePreferences,
    ) -> Result<Self, KernelProactiveError> {
        Self::new(preferences.into_policy()?)
    }

    pub fn disabled_with_default_triggers() -> Result<Self, KernelProactiveError> {
        let mut host = Self::new(ProactivePolicy::default())?;
        host.register_default_triggers()?;
        Ok(host)
    }

    pub fn with_policy_and_default_triggers(
        policy: ProactivePolicy,
    ) -> Result<Self, KernelProactiveError> {
        let mut host = Self::new(policy)?;
        host.register_default_triggers()?;
        Ok(host)
    }

    pub fn register_default_triggers(&mut self) -> Result<(), KernelProactiveError> {
        self.registry.register(TriggerRegistration {
            skill_id: "meeting-notes".to_owned(),
            action_id: "prepare".to_owned(),
            event_type: "ocp.activity.state-changed".to_owned(),
            mode: TriggerMode::Suggest,
        })?;
        Ok(())
    }

    pub fn register_trigger(
        &mut self,
        registration: TriggerRegistration,
    ) -> Result<(), KernelProactiveError> {
        self.registry.register(registration)?;
        Ok(())
    }

    pub fn set_do_not_disturb(&mut self, value: bool) {
        self.do_not_disturb = value;
    }

    pub fn set_session_locked(&mut self, value: bool) {
        self.session_locked = value;
    }

    pub fn set_policy(&mut self, policy: ProactivePolicy) -> Result<(), KernelProactiveError> {
        self.engine.set_policy(policy)?;
        Ok(())
    }

    pub fn apply_runtime_preferences(
        &mut self,
        envelope: &Envelope,
    ) -> Result<(), KernelProactiveError> {
        envelope
            .validate()
            .map_err(KernelProactiveError::Envelope)?;
        if envelope.event_type != PREFERENCES_EVENT_TYPE {
            return Err(KernelProactiveError::UnexpectedPreferencesEvent(
                envelope.event_type.clone(),
            ));
        }
        if envelope.source != RUNTIME_SOURCE {
            return Err(KernelProactiveError::UntrustedPreferencesSource(
                envelope.source.clone(),
            ));
        }

        let update: RuntimePreferencesUpdate =
            serde_json::from_value(envelope.data.clone()).map_err(KernelProactiveError::Json)?;
        if update.schema != "ocp.proactive-preferences/1"
            || update.allowed_skill_ids.len() > 64
            || !(1..=1440).contains(&update.cooldown_minutes)
        {
            return Err(KernelProactiveError::InvalidRuntimePreferences);
        }
        let quiet_hours = if update.quiet_hours_enabled {
            Some(QuietHours::new(
                update.quiet_start_minute,
                update.quiet_end_minute,
            )?)
        } else {
            if update.quiet_start_minute >= 1440 || update.quiet_end_minute >= 1440 {
                return Err(KernelProactiveError::InvalidRuntimePreferences);
            }
            None
        };
        let policy = ProactivePolicy {
            enabled: update.enabled,
            allowed_skill_ids: update.allowed_skill_ids.into_iter().collect(),
            quiet_hours,
            cooldown_ms: u64::from(update.cooldown_minutes) * 60_000,
            suppress_when_do_not_disturb: update.suppress_when_do_not_disturb,
            suppress_when_session_locked: update.suppress_when_session_locked,
            max_seen_events: self.engine.policy().max_seen_events,
        };
        self.engine.set_policy(policy)?;
        Ok(())
    }

    #[must_use]
    pub fn policy(&self) -> &ProactivePolicy {
        self.engine.policy()
    }

    pub fn evaluate_now(
        &mut self,
        envelope: &Envelope,
    ) -> Result<Vec<Envelope>, KernelProactiveError> {
        let now = Local::now();
        let local_minute = (now.hour() * 60 + now.minute()) as u16;
        let elapsed_ms = self.started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        let (os_do_not_disturb, os_session_unavailable) = platform_interruption_state();
        self.evaluate(
            envelope,
            ProactiveContext {
                now_ms: elapsed_ms,
                local_minute_of_day: local_minute,
                do_not_disturb: self.do_not_disturb || os_do_not_disturb,
                session_locked: self.session_locked || os_session_unavailable,
            },
        )
    }

    pub fn evaluate(
        &mut self,
        envelope: &Envelope,
        context: ProactiveContext,
    ) -> Result<Vec<Envelope>, KernelProactiveError> {
        // The default Meeting Notes trigger is more specific than its event
        // type: changing into Coding, Reading, Away, etc. is NOT a meeting.
        // Only a semantic Meeting transition from the Activity Context Engine
        // may offer Meeting Notes. Do not expose raw telemetry here.
        if envelope.event_type == "ocp.activity.state-changed"
            && (envelope.source != "activity-context"
                || envelope
                    .data
                    .get("newState")
                    .and_then(|state| state.as_str())
                    != Some("Meeting"))
        {
            return Ok(Vec::new());
        }
        let evaluation = self.engine.evaluate(envelope, &self.registry, context)?;
        let mut out = Vec::with_capacity(evaluation.suggestions.len());
        for suggestion in evaluation.suggestions {
            let event = Envelope::new(
                PROACTIVE_EVENT_TYPE,
                SOURCE,
                json!({
                    "schema": suggestion.schema,
                    "suggestionId": suggestion.suggestion_id,
                    "skillId": suggestion.skill_id,
                    "actionId": suggestion.action_id,
                    "observedEventId": suggestion.observed_event_id,
                    "observedEventType": suggestion.event_type,
                    "privacyProjection": suggestion.privacy_projection,
                    "requiresUserChoice": true
                }),
            )?
            .with_correlation(envelope.id);
            out.push(event);
        }
        Ok(out)
    }
}

#[derive(Debug)]
pub enum KernelProactiveError {
    Proactive(ProactiveError),
    Trigger(TriggerRegistryError),
    Envelope(EnvelopeError),
    Json(serde_json::Error),
    UnexpectedPreferencesEvent(String),
    UntrustedPreferencesSource(String),
    InvalidRuntimePreferences,
}

impl From<ProactiveError> for KernelProactiveError {
    fn from(value: ProactiveError) -> Self {
        Self::Proactive(value)
    }
}
impl From<TriggerRegistryError> for KernelProactiveError {
    fn from(value: TriggerRegistryError) -> Self {
        Self::Trigger(value)
    }
}
impl From<EnvelopeError> for KernelProactiveError {
    fn from(value: EnvelopeError) -> Self {
        Self::Envelope(value)
    }
}

impl fmt::Display for KernelProactiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Proactive(error) => write!(f, "proactive policy/evaluation failed: {error}"),
            Self::Trigger(error) => write!(f, "proactive trigger registration failed: {error}"),
            Self::Envelope(error) => write!(f, "proactive envelope failed: {error}"),
            Self::Json(error) => write!(f, "proactive runtime preferences JSON failed: {error}"),
            Self::UnexpectedPreferencesEvent(event_type) => {
                write!(f, "unexpected proactive preferences event: {event_type}")
            }
            Self::UntrustedPreferencesSource(source) => {
                write!(f, "untrusted proactive preferences source: {source}")
            }
            Self::InvalidRuntimePreferences => write!(f, "invalid proactive runtime preferences"),
        }
    }
}

impl std::error::Error for KernelProactiveError {}
