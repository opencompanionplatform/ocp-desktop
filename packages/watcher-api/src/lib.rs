//! OCP Watcher API — Sprint 0.5B.
//!
//! Binding contract: ocp-architecture/06-api/WATCHER_API.md.
//! Architecture: ADR-0058.
//!
//! A Watcher observes one source and emits normalized OCP Envelopes. This
//! crate deliberately has no Skill, LLM, MCP, or privileged-executor
//! dependency.

#![forbid(unsafe_code)]

use ocp_event_bus::{BusError, InProcessBus};
use ocp_shared_types::Envelope;
use std::fmt;

/// Minimal lifecycle/health state exposed by a Watcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatcherState {
    Stopped,
    Running,
    Degraded,
}

/// Narrow Watcher lifecycle contract.
///
/// Implementations own their source-specific subscription/callback/polling
/// mechanism. The interface intentionally contains no Skill/LLM/MCP hooks.
pub trait Watcher {
    fn id(&self) -> &str;
    fn state(&self) -> WatcherState;
    fn start(&mut self) -> Result<(), WatcherError>;
    fn stop(&mut self) -> Result<(), WatcherError>;
}

/// The only output surface a Watcher needs: publish a normalized OCP event.
pub trait WatcherEventSink: Send + Sync {
    fn emit(&self, envelope: Envelope) -> Result<usize, WatcherError>;
}

/// Reference sink that delegates to the existing ADR-0005 in-process Event
/// Bus. EVENT_API / SEC-041 validation remains owned by the bus.
#[derive(Clone)]
pub struct EventBusSink {
    bus: InProcessBus,
}

impl EventBusSink {
    #[must_use]
    pub fn new(bus: InProcessBus) -> Self {
        Self { bus }
    }
}

impl WatcherEventSink for EventBusSink {
    fn emit(&self, envelope: Envelope) -> Result<usize, WatcherError> {
        self.bus.publish(envelope).map_err(WatcherError::from)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatcherError {
    /// Existing Event Bus rejected the envelope before delivery (SEC-041).
    EventRejected(String),
    /// Source-specific/lifecycle failure surfaced by a concrete Watcher.
    Source(String),
}

impl From<BusError> for WatcherError {
    fn from(value: BusError) -> Self {
        Self::EventRejected(value.to_string())
    }
}

impl fmt::Display for WatcherError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EventRejected(message) => write!(f, "watcher event rejected: {message}"),
            Self::Source(message) => write!(f, "watcher source failed: {message}"),
        }
    }
}

impl std::error::Error for WatcherError {}
