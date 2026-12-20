//! OCP Runtime Kernel library surface.
//!
//! The production binary remains in `main.rs`. Reusable kernel-owned services
//! are exposed here so they can be tested headlessly without starting IPC,
//! stdin, voice or package loading.

#![forbid(unsafe_code)]

// Opt-in contract only; production execution and IPC remain disabled.
#[cfg(feature = "agent-delegation-experimental")]
pub use ocp_agent_delegation::{
    AgentTask, ChildResult, DelegationError, TaskContext, TaskGraph, TaskState, TaskTrace,
};

#[cfg(feature = "agent-delegation-experimental")]
pub mod agent_delegation_host;

#[cfg(all(test, feature = "agent-scheduler-experimental"))]
mod agent_scheduler_worker;
#[cfg(all(test, feature = "agent-scheduler-experimental"))]
mod agent_task_dispatch;
#[cfg(all(test, feature = "agent-scheduler-experimental"))]
mod agent_task_lease;

// S1.1C test-only opt-in contract bridge. Do not compile into production
// until a host-authenticated principal source and user-data lifecycle exist.
#[cfg(all(feature = "agent-task-experimental", test))]
mod agent_account_authority;
#[cfg(all(feature = "agent-task-experimental", test))]
mod agent_cloud_principal;
#[cfg(all(test, feature = "agent-task-experimental", windows))]
mod agent_host_handoff;
#[cfg(all(test, feature = "agent-task-experimental", windows))]
mod agent_runtime_cloud_integration;
#[cfg(all(feature = "agent-task-experimental", test))]
mod agent_session_contract;
#[cfg(all(feature = "agent-task-experimental", test))]
mod agent_task_boot;

pub mod desktop_world_boot;

pub mod companion_physics_binding;
pub mod desktop_physics_boot;
pub mod desktop_physics_host;
pub mod drag_release_policy;
#[cfg(feature = "proactive-companion-v1")]
pub mod proactive_companion;
