//! OCP Trigger Registry — Sprint 0.5B.
//!
//! Binding contract: ocp-architecture/06-api/TRIGGER_REGISTRY_API.md.
//! Architecture: ADR-0058 / ADR-0059.
//!
//! This crate stores metadata only. It never executes Skills, grants
//! capabilities, invokes models, or invokes MCP tools.

#![forbid(unsafe_code)]

use ocp_shared_types::validate_type_name;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TriggerMode {
    Suggest,
    AutomaticSafe,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TriggerRegistration {
    pub skill_id: String,
    pub action_id: String,
    pub event_type: String,
    pub mode: TriggerMode,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct TriggerKey {
    skill_id: String,
    action_id: String,
}

/// Exact-event metadata registry.
///
/// Resolution is deterministic because registrations are keyed in BTreeMaps
/// by event type and then Skill/action identity.
#[derive(Debug, Clone, Default)]
pub struct TriggerRegistry {
    by_event: BTreeMap<String, BTreeMap<TriggerKey, TriggerRegistration>>,
}

impl TriggerRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(
        &mut self,
        registration: TriggerRegistration,
    ) -> Result<(), TriggerRegistryError> {
        if registration.skill_id.trim().is_empty() {
            return Err(TriggerRegistryError::EmptySkillId);
        }
        if registration.action_id.trim().is_empty() {
            return Err(TriggerRegistryError::EmptyActionId);
        }
        validate_type_name(&registration.event_type)
            .map_err(|_| TriggerRegistryError::InvalidEventType(registration.event_type.clone()))?;

        let key = TriggerKey {
            skill_id: registration.skill_id.clone(),
            action_id: registration.action_id.clone(),
        };
        let entries = self
            .by_event
            .entry(registration.event_type.clone())
            .or_default();

        if entries.contains_key(&key) {
            return Err(TriggerRegistryError::DuplicateRegistration {
                skill_id: registration.skill_id,
                action_id: registration.action_id,
                event_type: registration.event_type,
            });
        }

        entries.insert(key, registration);
        Ok(())
    }

    /// Resolve exact event type to deterministic Skill/action metadata.
    #[must_use]
    pub fn resolve(&self, event_type: &str) -> Vec<TriggerRegistration> {
        self.by_event
            .get(event_type)
            .map(|entries| entries.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Remove one exact Skill/action/event registration.
    pub fn unregister(&mut self, skill_id: &str, action_id: &str, event_type: &str) -> bool {
        let key = TriggerKey {
            skill_id: skill_id.to_owned(),
            action_id: action_id.to_owned(),
        };

        let Some(entries) = self.by_event.get_mut(event_type) else {
            return false;
        };
        let removed = entries.remove(&key).is_some();
        if entries.is_empty() {
            self.by_event.remove(event_type);
        }
        removed
    }

    /// Remove all trigger metadata owned by one Skill.
    pub fn unregister_skill(&mut self, skill_id: &str) -> usize {
        let mut removed = 0;
        self.by_event.retain(|_, entries| {
            let before = entries.len();
            entries.retain(|key, _| key.skill_id != skill_id);
            removed += before - entries.len();
            !entries.is_empty()
        });
        removed
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.by_event.values().map(BTreeMap::len).sum()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_event.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TriggerRegistryError {
    EmptySkillId,
    EmptyActionId,
    InvalidEventType(String),
    DuplicateRegistration {
        skill_id: String,
        action_id: String,
        event_type: String,
    },
}

impl fmt::Display for TriggerRegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptySkillId => write!(f, "trigger skillId must not be empty"),
            Self::EmptyActionId => write!(f, "trigger actionId must not be empty"),
            Self::InvalidEventType(event_type) => {
                write!(f, "invalid EVENT_API event type: {event_type}")
            }
            Self::DuplicateRegistration {
                skill_id,
                action_id,
                event_type,
            } => write!(
                f,
                "duplicate trigger registration: {skill_id}/{action_id} for {event_type}"
            ),
        }
    }
}

impl std::error::Error for TriggerRegistryError {}
