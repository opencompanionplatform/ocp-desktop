//! OCP Local Router — Sprint 0.5A.
//!
//! Binding contract: ocp-architecture/06-api/LOCAL_ROUTER_API.md.
//! Architecture: ADR-0058.
//!
//! This crate owns two small, provider-independent seams:
//! - a deterministic Fast Gate for exact registered aliases; and
//! - the neutral Local Router contract used by model-specific adapters.
//!
//! It does not authorize, execute, call providers, or depend on the existing
//! AI Provider Router.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fmt;

/// OCP-neutral origin of a routable action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ActionSource {
    Core,
    Skill,
    Mcp,
}

/// Lightweight routing metadata. Presence in this catalog grants no capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionDescriptor {
    pub action_id: String,
    pub description: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    pub source: ActionSource,
    #[serde(default)]
    pub requires_reasoning: bool,
}

/// Neutral route kinds returned by a Local Router implementation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RouteKind {
    Action,
    Rule,
    Mcp,
    Agent,
    Llm,
    Clarify,
    Unsupported,
}

/// Provider/model-independent input to the Local Router.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouterRequest {
    pub text: String,
    pub locale: String,
}

impl RouterRequest {
    #[must_use]
    pub fn new(text: impl Into<String>, locale: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            locale: locale.into(),
        }
    }
}

/// Provider/model-independent Local Router result.
///
/// This value is only a routing proposal. It is not authorization and cannot
/// be executed directly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouterDecision {
    pub route: RouteKind,
    pub intent: String,
    #[serde(default)]
    pub action_id: Option<String>,
    #[serde(default)]
    pub arguments: Value,
    pub confidence: f64,
    #[serde(default)]
    pub requires_reasoning: bool,
}

/// Model-specific adapters implement this trait and return only OCP-neutral
/// decisions. Provider-native tool/function-call types stop at the adapter.
pub trait RouterEngine {
    fn route(
        &self,
        request: &RouterRequest,
        catalog: &ActionCatalog,
    ) -> Result<RouterDecision, RouterError>;
}

/// Validates adapter output before any caller may consume it.
pub fn route_validated(
    engine: &dyn RouterEngine,
    request: &RouterRequest,
    catalog: &ActionCatalog,
) -> Result<RouterDecision, RouterError> {
    let decision = engine.route(request, catalog)?;
    catalog.validate_decision(&decision)?;
    Ok(decision)
}

/// Lightweight in-memory action catalog used only for routing.
#[derive(Debug, Clone, Default)]
pub struct ActionCatalog {
    actions: BTreeMap<String, ActionDescriptor>,
}

impl ActionCatalog {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, descriptor: ActionDescriptor) -> Result<(), RouterError> {
        if descriptor.action_id.trim().is_empty() {
            return Err(RouterError::EmptyActionId);
        }
        if self.actions.contains_key(&descriptor.action_id) {
            return Err(RouterError::DuplicateAction(descriptor.action_id));
        }
        self.actions
            .insert(descriptor.action_id.clone(), descriptor);
        Ok(())
    }

    #[must_use]
    pub fn contains(&self, action_id: &str) -> bool {
        self.actions.contains_key(action_id)
    }

    #[must_use]
    pub fn get(&self, action_id: &str) -> Option<&ActionDescriptor> {
        self.actions.get(action_id)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.actions.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.actions.is_empty()
    }

    /// Host-side validation rejects hallucinated actions and malformed
    /// confidence before a decision reaches orchestration.
    pub fn validate_decision(&self, decision: &RouterDecision) -> Result<(), RouterError> {
        if !decision.confidence.is_finite() || !(0.0..=1.0).contains(&decision.confidence) {
            return Err(RouterError::InvalidConfidence(decision.confidence));
        }

        if decision.route == RouteKind::Action && decision.action_id.is_none() {
            return Err(RouterError::MissingActionId);
        }

        if let Some(action_id) = decision.action_id.as_deref() {
            if !self.contains(action_id) {
                return Err(RouterError::UnknownAction(action_id.to_owned()));
            }
        }

        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
struct FastGateMatch {
    action_id: String,
    arguments: BTreeMap<String, Value>,
}

/// Deterministic exact-alias gate. It intentionally performs no fuzzy,
/// semantic, or model-assisted matching.
#[derive(Debug, Clone, Default)]
pub struct FastGate {
    aliases: HashMap<String, FastGateMatch>,
}

impl FastGate {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_alias(
        &mut self,
        alias: impl AsRef<str>,
        action_id: impl Into<String>,
        arguments: BTreeMap<String, Value>,
    ) -> Result<(), RouterError> {
        let normalized = normalize_alias(alias.as_ref());
        if normalized.is_empty() {
            return Err(RouterError::EmptyAlias);
        }

        let action_id = action_id.into();
        if action_id.trim().is_empty() {
            return Err(RouterError::EmptyActionId);
        }

        if let Some(existing) = self.aliases.get(&normalized) {
            if existing.action_id != action_id {
                return Err(RouterError::DuplicateAlias {
                    alias: normalized,
                    existing_action: existing.action_id.clone(),
                    requested_action: action_id,
                });
            }
            return Ok(());
        }

        self.aliases.insert(
            normalized,
            FastGateMatch {
                action_id,
                arguments,
            },
        );
        Ok(())
    }

    #[must_use]
    pub fn route(&self, input: &str) -> FastGateDecision {
        let normalized = normalize_alias(input);
        self.aliases
            .get(&normalized)
            .map_or(FastGateDecision::Miss, |matched| {
                FastGateDecision::Matched {
                    action_id: matched.action_id.clone(),
                    arguments: matched.arguments.clone(),
                }
            })
    }
}

/// Fast Gate result. A miss means "continue to the Local Router", not error.
#[derive(Debug, Clone, PartialEq)]
pub enum FastGateDecision {
    Matched {
        action_id: String,
        arguments: BTreeMap<String, Value>,
    },
    Miss,
}

fn normalize_alias(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[derive(Debug, Clone, PartialEq)]
pub enum RouterError {
    EmptyActionId,
    EmptyAlias,
    DuplicateAction(String),
    DuplicateAlias {
        alias: String,
        existing_action: String,
        requested_action: String,
    },
    MissingActionId,
    UnknownAction(String),
    InvalidConfidence(f64),
    Engine(String),
}

impl fmt::Display for RouterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyActionId => write!(f, "action id must not be empty"),
            Self::EmptyAlias => write!(f, "fast-gate alias must not be empty"),
            Self::DuplicateAction(action) => write!(f, "duplicate action id: {action}"),
            Self::DuplicateAlias {
                alias,
                existing_action,
                requested_action,
            } => write!(
                f,
                "alias '{alias}' already routes to '{existing_action}', not '{requested_action}'"
            ),
            Self::MissingActionId => write!(f, "action route is missing actionId"),
            Self::UnknownAction(action) => {
                write!(
                    f,
                    "router selected action outside current catalog: {action}"
                )
            }
            Self::InvalidConfidence(confidence) => {
                write!(
                    f,
                    "router confidence must be finite and within 0..=1: {confidence}"
                )
            }
            Self::Engine(message) => write!(f, "router engine failed: {message}"),
        }
    }
}

impl std::error::Error for RouterError {}
