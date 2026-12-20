//! S7 kernel-owned, opt-in delegation facade. No IPC or executable authority.
use ocp_agent_delegation::{DelegationError, TaskContext, TaskGraph, TaskState};
use std::collections::BTreeSet;
use std::path::Path;

pub struct DelegationHost {
    graph: TaskGraph,
}

impl DelegationHost {
    pub fn new() -> Self {
        Self {
            graph: TaskGraph::default(),
        }
    }

    pub fn recover(path: &Path) -> Result<Self, DelegationError> {
        Ok(Self {
            graph: TaskGraph::load_checkpoint(path)?,
        })
    }

    pub fn save(&self, path: &Path) -> Result<(), DelegationError> {
        self.graph.save_checkpoint(path)
    }

    /// SQLCipher store uses these validated, bounded bytes for encrypted custody.
    pub fn snapshot_bytes(&self) -> Result<Vec<u8>, DelegationError> {
        self.graph.snapshot_bytes()
    }

    pub fn recover_bytes(bytes: &[u8]) -> Result<Self, DelegationError> {
        Ok(Self {
            graph: TaskGraph::restore_bytes(bytes)?,
        })
    }

    pub fn register_host_authorized_root(
        &mut self,
        task_id: &str,
        agent_id: &str,
        grants: BTreeSet<String>,
        provenance: &str,
    ) -> Result<(), DelegationError> {
        self.graph
            .register_root(task_id, agent_id, grants, provenance)
    }

    pub fn delegate_scoped(
        &mut self,
        parent: &str,
        child: &str,
        agent: &str,
        exact_grants: BTreeSet<String>,
        provenance: &str,
    ) -> Result<(), DelegationError> {
        self.graph
            .delegate(parent, child, agent, exact_grants, provenance)
    }

    pub fn set_context(&mut self, task: &str, context: TaskContext) -> Result<(), DelegationError> {
        self.graph.set_context(task, context)
    }

    pub fn transition(&mut self, task: &str, state: TaskState) -> Result<(), DelegationError> {
        self.graph.transition(task, state)
    }

    pub fn cancel(&mut self, task: &str) -> Result<Vec<String>, DelegationError> {
        self.graph.cancel_subtree(task)
    }

    pub fn handoff(
        &mut self,
        parent: &str,
        child: &str,
        result: &str,
        provenance: &str,
    ) -> Result<(), DelegationError> {
        self.graph
            .handoff_result(parent, child, result, provenance)?;
        Ok(())
    }

    pub fn trace(
        &mut self,
        task: &str,
        event: &str,
        operation: &str,
        provenance: &str,
    ) -> Result<(), DelegationError> {
        self.graph.record_trace(task, event, operation, provenance)
    }

    /// Execute one explicitly-scoped child operation. This is a Kernel-local
    /// contract, NOT a permission to call arbitrary Skills or external tools.
    /// The supplied executor must independently enforce its own host capability
    /// and Action Review decisions; no external I/O runs in this facade.
    pub fn execute_scoped<F>(
        &mut self,
        child: &str,
        capability: &str,
        event_id: &str,
        provenance: &str,
        operation: F,
    ) -> Result<(), DelegationError>
    where
        F: FnOnce() -> Result<String, DelegationError>,
    {
        let task = self
            .graph
            .task(child)
            .ok_or(DelegationError::MissingParent)?;
        let parent = task
            .parent_id
            .clone()
            .ok_or(DelegationError::InvalidTransition)?;
        if task.state != TaskState::Pending || !task.grants.contains(capability) {
            return Err(DelegationError::Escalation);
        }
        if !matches!(self.graph.task(&parent), Some(p) if !p.state.is_terminal()) {
            return Err(DelegationError::ParentInactive);
        }
        self.graph
            .record_trace(child, event_id, capability, provenance)?;
        self.graph.transition(child, TaskState::Running)?;
        match operation() {
            Ok(result_ref) => {
                self.graph.transition(child, TaskState::Succeeded)?;
                self.graph
                    .handoff_result(&parent, child, &result_ref, provenance)?;
                Ok(())
            }
            Err(error) => {
                self.graph.transition(child, TaskState::Failed)?;
                Err(error)
            }
        }
    }

    pub fn graph(&self) -> &TaskGraph {
        &self.graph
    }
}

impl Default for DelegationHost {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn grants(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn scoped_execution_returns_child_result_only_to_parent() {
        let mut host = DelegationHost::new();
        host.register_host_authorized_root(
            "root",
            "primary",
            grants(&["read", "write"]),
            "trusted",
        )
        .unwrap();
        host.delegate_scoped("root", "child", "research", grants(&["read"]), "trusted")
            .unwrap();
        let mut invoked = false;
        assert_eq!(
            host.execute_scoped("child", "write", "event-w", "proof", || {
                invoked = true;
                Ok("result-illicit".to_owned())
            }),
            Err(DelegationError::Escalation)
        );
        assert!(!invoked);
        host.execute_scoped("child", "read", "event-r", "proof", || {
            invoked = true;
            Ok("result-verified".to_owned())
        })
        .unwrap();
        assert!(invoked);
        assert_eq!(host.graph().result("child").unwrap().parent_id, "root");
        assert_eq!(host.graph().trace("event-r").unwrap().task_id, "child");
        assert_eq!(
            host.execute_scoped("child", "read", "event-again", "proof", || {
                Ok("dup".to_owned())
            }),
            Err(DelegationError::Escalation)
        );
    }

    #[test]
    fn scoped_execution_failure_is_terminal_and_does_not_handoff() {
        let mut host = DelegationHost::new();
        host.register_host_authorized_root("root", "primary", grants(&["read"]), "trusted")
            .unwrap();
        host.delegate_scoped("root", "child", "research", grants(&["read"]), "trusted")
            .unwrap();
        assert_eq!(
            host.execute_scoped("child", "read", "fail-event", "proof", || Err(
                DelegationError::IoFailure
            )),
            Err(DelegationError::IoFailure)
        );
        assert_eq!(host.graph().task("child").unwrap().state, TaskState::Failed);
        assert!(host.graph().result("child").is_none());
    }

    #[test]
    fn host_delegates_within_grants_and_handoffs_after_success() {
        let mut host = DelegationHost::new();
        host.register_host_authorized_root(
            "primary",
            "companion",
            grants(&["read", "write"]),
            "host-authorized",
        )
        .unwrap();
        host.delegate_scoped(
            "primary",
            "research",
            "researcher",
            grants(&["read"]),
            "delegation-1",
        )
        .unwrap();
        assert_eq!(
            host.delegate_scoped(
                "research",
                "escape",
                "researcher",
                grants(&["write"]),
                "delegation-2"
            ),
            Err(DelegationError::Escalation)
        );
        host.transition("research", TaskState::Running).unwrap();
        host.transition("research", TaskState::Succeeded).unwrap();
        host.handoff("primary", "research", "result-1", "evidence-1")
            .unwrap();
        assert_eq!(
            host.handoff("primary", "research", "result-2", "evidence-2"),
            Err(DelegationError::ResultAlreadyRecorded)
        );
    }

    #[test]
    fn host_cancel_prevents_child_execution() {
        let mut host = DelegationHost::new();
        host.register_host_authorized_root("root", "companion", grants(&["read"]), "host")
            .unwrap();
        host.delegate_scoped("root", "child", "researcher", grants(&["read"]), "host")
            .unwrap();
        assert_eq!(host.cancel("root").unwrap(), vec!["root", "child"]);
        assert_eq!(
            host.transition("child", TaskState::Running),
            Err(DelegationError::InvalidTransition)
        );
    }
}
