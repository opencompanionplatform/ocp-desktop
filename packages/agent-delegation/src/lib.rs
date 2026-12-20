//! Sprint 7 foundation: fail-closed, execution-free task delegation contracts.
//! This crate only models authority and lifecycle. It never executes a Skill or action.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DelegationError {
    InvalidId,
    DuplicateTask,
    MissingParent,
    ParentInactive,
    EmptyGrant,
    Escalation,
    InvalidTransition,
    InvalidHandoff,
    ResultAlreadyRecorded,
    ContextViolation,
    TraceAlreadyRecorded,
    InvalidSnapshot,
    IoFailure,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum TaskState {
    Pending,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
}

impl TaskState {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::Cancelled | Self::TimedOut
        )
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AgentTask {
    pub id: String,
    pub parent_id: Option<String>,
    pub agent_id: String,
    pub grants: BTreeSet<String>,
    pub state: TaskState,
    pub provenance: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ChildResult {
    pub child_id: String,
    pub parent_id: String,
    pub result_ref: String,
    pub provenance: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TaskTrace {
    pub task_id: String,
    pub event_id: String,
    pub operation: String,
    pub provenance: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskContext {
    pub private_refs: BTreeSet<String>,
    pub shared_refs: BTreeSet<String>,
}

#[derive(Serialize, Deserialize, Default)]
pub struct TaskGraph {
    tasks: BTreeMap<String, AgentTask>,
    results: BTreeMap<String, ChildResult>,
    contexts: BTreeMap<String, TaskContext>,
    traces: BTreeMap<String, TaskTrace>,
}

#[derive(Serialize)]
struct Checkpoint<'a> {
    version: u32,
    graph: &'a TaskGraph,
}

#[derive(Deserialize)]
struct OwnedCheckpoint {
    version: u32,
    graph: TaskGraph,
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

impl TaskGraph {
    /// A bounded, versioned checkpoint. Caller must provide a private host-owned path.
    /// The temporary file is replaced atomically on the same volume.
    pub fn snapshot_bytes(&self) -> Result<Vec<u8>, DelegationError> {
        self.validate_checkpoint()?;
        let encoded = serde_json::to_vec(&Checkpoint {
            version: 1,
            graph: self,
        })
        .map_err(|_| DelegationError::InvalidSnapshot)?;
        if encoded.len() > 1024 * 1024 {
            return Err(DelegationError::InvalidSnapshot);
        }
        Ok(encoded)
    }

    pub fn restore_bytes(bytes: &[u8]) -> Result<Self, DelegationError> {
        if bytes.len() > 1024 * 1024 {
            return Err(DelegationError::InvalidSnapshot);
        }
        let mut checkpoint: OwnedCheckpoint =
            serde_json::from_slice(bytes).map_err(|_| DelegationError::InvalidSnapshot)?;
        if checkpoint.version != 1 {
            return Err(DelegationError::InvalidSnapshot);
        }
        checkpoint.graph.validate_checkpoint()?;
        checkpoint.graph.fail_inflight_on_restart();
        Ok(checkpoint.graph)
    }

    pub fn save_checkpoint(&self, path: &Path) -> Result<(), DelegationError> {
        let encoded = self.snapshot_bytes()?;
        let tmp = path.with_extension("ocp-s7-tmp");
        {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
                .map_err(|_| DelegationError::IoFailure)?;
            if file
                .write_all(&encoded)
                .and_then(|_| file.sync_all())
                .is_err()
            {
                let _ = std::fs::remove_file(&tmp);
                return Err(DelegationError::IoFailure);
            }
        }
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(&tmp);
            return Err(DelegationError::IoFailure);
        }
        Ok(())
    }

    /// Recover state without resuming unacknowledged in-flight side effects.
    pub fn load_checkpoint(path: &Path) -> Result<Self, DelegationError> {
        use std::io::Read;
        let file = std::fs::File::open(path).map_err(|_| DelegationError::IoFailure)?;
        let mut bytes = Vec::new();
        file.take(1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| DelegationError::IoFailure)?;
        Self::restore_bytes(&bytes)
    }

    fn validate_checkpoint(&self) -> Result<(), DelegationError> {
        if self.tasks.len() > 4096 || self.results.len() > 4096 || self.traces.len() > 16384 {
            return Err(DelegationError::InvalidSnapshot);
        }
        for (id, task) in &self.tasks {
            if id != &task.id
                || !valid_id(id)
                || !valid_id(&task.agent_id)
                || !valid_id(&task.provenance)
                || task.grants.is_empty()
                || task.grants.iter().any(|g| !valid_id(g))
            {
                return Err(DelegationError::InvalidSnapshot);
            }
            if let Some(parent_id) = &task.parent_id {
                let parent = self
                    .tasks
                    .get(parent_id)
                    .ok_or(DelegationError::InvalidSnapshot)?;
                if parent_id == id || !task.grants.is_subset(&parent.grants) {
                    return Err(DelegationError::InvalidSnapshot);
                }
                let mut seen = BTreeSet::from([id.as_str()]);
                let mut cursor = Some(parent_id.as_str());
                while let Some(current) = cursor {
                    if !seen.insert(current) {
                        return Err(DelegationError::InvalidSnapshot);
                    }
                    cursor = self
                        .tasks
                        .get(current)
                        .ok_or(DelegationError::InvalidSnapshot)?
                        .parent_id
                        .as_deref();
                }
            }
        }
        for (id, context) in &self.contexts {
            let task = self.tasks.get(id).ok_or(DelegationError::InvalidSnapshot)?;
            if !context.private_refs.is_disjoint(&context.shared_refs)
                || context
                    .private_refs
                    .iter()
                    .chain(context.shared_refs.iter())
                    .any(|r| !valid_id(r))
            {
                return Err(DelegationError::InvalidSnapshot);
            }
            if let Some(parent_id) = &task.parent_id {
                let parent = self.contexts.get(parent_id).cloned().unwrap_or_default();
                if !context.shared_refs.is_subset(&parent.shared_refs)
                    || !context.private_refs.is_disjoint(&parent.private_refs)
                {
                    return Err(DelegationError::InvalidSnapshot);
                }
            }
        }
        for (id, result) in &self.results {
            let task = self.tasks.get(id).ok_or(DelegationError::InvalidSnapshot)?;
            if id != &result.child_id
                || task.parent_id.as_deref() != Some(result.parent_id.as_str())
                || task.state != TaskState::Succeeded
                || !valid_id(&result.result_ref)
                || !valid_id(&result.provenance)
            {
                return Err(DelegationError::InvalidSnapshot);
            }
        }
        for (id, trace) in &self.traces {
            if id != &trace.event_id
                || !valid_id(id)
                || !valid_id(&trace.operation)
                || !valid_id(&trace.provenance)
                || !self.tasks.contains_key(&trace.task_id)
            {
                return Err(DelegationError::InvalidSnapshot);
            }
        }
        Ok(())
    }
    /// A root receives explicit host-validated grants, not renderer-inferred authority.
    pub fn register_root(
        &mut self,
        id: &str,
        agent_id: &str,
        grants: BTreeSet<String>,
        provenance: &str,
    ) -> Result<(), DelegationError> {
        if !valid_id(id) || !valid_id(agent_id) || !valid_id(provenance) {
            return Err(DelegationError::InvalidId);
        }
        if self.tasks.contains_key(id) {
            return Err(DelegationError::DuplicateTask);
        }
        if grants.is_empty() {
            return Err(DelegationError::EmptyGrant);
        }
        self.tasks.insert(
            id.into(),
            AgentTask {
                id: id.into(),
                parent_id: None,
                agent_id: agent_id.into(),
                grants,
                state: TaskState::Pending,
                provenance: provenance.into(),
            },
        );
        Ok(())
    }

    /// Delegation never copies the parent's entire grant set. A child must request
    /// a nonempty explicit subset and still needs downstream host authorization.
    pub fn delegate(
        &mut self,
        parent_id: &str,
        child_id: &str,
        agent_id: &str,
        requested: BTreeSet<String>,
        provenance: &str,
    ) -> Result<(), DelegationError> {
        if !valid_id(child_id) || !valid_id(agent_id) || !valid_id(provenance) {
            return Err(DelegationError::InvalidId);
        }
        if self.tasks.contains_key(child_id) {
            return Err(DelegationError::DuplicateTask);
        }
        let parent = self
            .tasks
            .get(parent_id)
            .ok_or(DelegationError::MissingParent)?;
        if parent.state.is_terminal() {
            return Err(DelegationError::ParentInactive);
        }
        if requested.is_empty() {
            return Err(DelegationError::EmptyGrant);
        }
        if !requested.is_subset(&parent.grants) {
            return Err(DelegationError::Escalation);
        }
        self.tasks.insert(
            child_id.into(),
            AgentTask {
                id: child_id.into(),
                parent_id: Some(parent_id.into()),
                agent_id: agent_id.into(),
                grants: requested,
                state: TaskState::Pending,
                provenance: provenance.into(),
            },
        );
        Ok(())
    }

    pub fn task(&self, id: &str) -> Option<&AgentTask> {
        self.tasks.get(id)
    }

    /// Child hands an opaque reference to its real parent, never authority.
    pub fn handoff_result(
        &mut self,
        parent_id: &str,
        child_id: &str,
        result_ref: &str,
        provenance: &str,
    ) -> Result<&ChildResult, DelegationError> {
        if !valid_id(result_ref) || !valid_id(provenance) {
            return Err(DelegationError::InvalidId);
        }
        let child = self
            .tasks
            .get(child_id)
            .ok_or(DelegationError::MissingParent)?;
        if child.parent_id.as_deref() != Some(parent_id)
            || child.state != TaskState::Succeeded
            || self
                .tasks
                .get(parent_id)
                .is_none_or(|parent| parent.state.is_terminal())
        {
            return Err(DelegationError::InvalidHandoff);
        }
        if self.results.contains_key(child_id) {
            return Err(DelegationError::ResultAlreadyRecorded);
        }
        self.results.insert(
            child_id.to_owned(),
            ChildResult {
                child_id: child_id.to_owned(),
                parent_id: parent_id.to_owned(),
                result_ref: result_ref.to_owned(),
                provenance: provenance.to_owned(),
            },
        );
        Ok(self.results.get(child_id).expect("inserted result"))
    }

    pub fn result(&self, child_id: &str) -> Option<&ChildResult> {
        self.results.get(child_id)
    }

    /// Context references are scoped to one task; no parent private context is
    /// inherited. Shared refs are explicitly selected from the parent's shared
    /// set, and the child cannot select a parent's private reference.
    pub fn set_context(
        &mut self,
        task_id: &str,
        context: TaskContext,
    ) -> Result<(), DelegationError> {
        let task = self
            .tasks
            .get(task_id)
            .ok_or(DelegationError::MissingParent)?;
        if task.state.is_terminal()
            || !context.private_refs.is_disjoint(&context.shared_refs)
            || context
                .private_refs
                .iter()
                .chain(context.shared_refs.iter())
                .any(|r| !valid_id(r))
        {
            return Err(DelegationError::ContextViolation);
        }
        if let Some(parent_id) = &task.parent_id {
            let parent = self.contexts.get(parent_id).cloned().unwrap_or_default();
            if !context.shared_refs.is_subset(&parent.shared_refs)
                || !context.private_refs.is_disjoint(&parent.private_refs)
            {
                return Err(DelegationError::ContextViolation);
            }
        }
        self.contexts.insert(task_id.to_owned(), context);
        Ok(())
    }

    pub fn context(&self, task_id: &str) -> Option<&TaskContext> {
        self.contexts.get(task_id)
    }

    /// Append-once correlation of a task operation with an opaque provenance ID.
    /// A duplicate event ID is rejected to avoid double-accounting audit entries.
    pub fn record_trace(
        &mut self,
        task_id: &str,
        event_id: &str,
        operation: &str,
        provenance: &str,
    ) -> Result<(), DelegationError> {
        if !valid_id(event_id) || !valid_id(operation) || !valid_id(provenance) {
            return Err(DelegationError::InvalidId);
        }
        if !self.tasks.contains_key(task_id) {
            return Err(DelegationError::MissingParent);
        }
        if self.traces.contains_key(event_id) {
            return Err(DelegationError::TraceAlreadyRecorded);
        }
        self.traces.insert(
            event_id.into(),
            TaskTrace {
                task_id: task_id.into(),
                event_id: event_id.into(),
                operation: operation.into(),
                provenance: provenance.into(),
            },
        );
        Ok(())
    }

    pub fn trace(&self, event_id: &str) -> Option<&TaskTrace> {
        self.traces.get(event_id)
    }

    /// Never replay an in-flight task after a crash without new host approval.
    pub fn fail_inflight_on_restart(&mut self) -> Vec<String> {
        let mut failed = Vec::new();
        for (id, task) in &mut self.tasks {
            if task.state == TaskState::Running {
                task.state = TaskState::Failed;
                failed.push(id.clone());
            }
        }
        // Fail-closed recovery: pending descendants of a crashed parent must
        // not remain runnable after the parent has become terminal.
        for id in &failed {
            let children: Vec<String> = self
                .tasks
                .values()
                .filter(|task| task.parent_id.as_deref() == Some(id.as_str()))
                .map(|task| task.id.clone())
                .collect();
            for child in children {
                let _ = self.cancel_subtree(&child);
            }
        }
        failed
    }

    pub fn transition(&mut self, id: &str, next: TaskState) -> Result<(), DelegationError> {
        let task = self.tasks.get(id).ok_or(DelegationError::MissingParent)?;
        let allowed = matches!(
            (&task.state, &next),
            (TaskState::Pending, TaskState::Running)
                | (TaskState::Pending, TaskState::Cancelled)
                | (TaskState::Pending, TaskState::TimedOut)
                | (TaskState::Running, TaskState::Succeeded)
                | (TaskState::Running, TaskState::Failed)
                | (TaskState::Running, TaskState::Cancelled)
                | (TaskState::Running, TaskState::TimedOut)
        );
        if !allowed {
            return Err(DelegationError::InvalidTransition);
        }
        if let Some(parent_id) = task.parent_id.as_deref() {
            if self
                .tasks
                .get(parent_id)
                .is_none_or(|parent| parent.state.is_terminal())
                && matches!(next, TaskState::Running | TaskState::Succeeded)
            {
                return Err(DelegationError::ParentInactive);
            }
        }
        if next == TaskState::Succeeded
            && self
                .tasks
                .values()
                .any(|child| child.parent_id.as_deref() == Some(id) && !child.state.is_terminal())
        {
            return Err(DelegationError::InvalidTransition);
        }
        self.tasks.get_mut(id).expect("validated task").state = next.clone();
        if matches!(
            next,
            TaskState::Failed | TaskState::Cancelled | TaskState::TimedOut
        ) {
            // Invalidate all live descendants, preserving already-terminal evidence.
            let descendants: Vec<String> = self
                .tasks
                .values()
                .filter(|child| child.parent_id.as_deref() == Some(id))
                .map(|child| child.id.clone())
                .collect();
            for child in descendants {
                let _ = self.cancel_subtree(&child)?;
            }
        }
        Ok(())
    }

    /// Revoke parent and descendants together; terminal nodes remain immutable.
    /// Returns IDs newly cancelled, providing a deterministic audit handoff.
    pub fn cancel_subtree(&mut self, id: &str) -> Result<Vec<String>, DelegationError> {
        if !self.tasks.contains_key(id) {
            return Err(DelegationError::MissingParent);
        }
        let mut affected = vec![id.to_owned()];
        let mut index = 0;
        while index < affected.len() {
            let parent = affected[index].clone();
            for (child_id, task) in &self.tasks {
                if task.parent_id.as_deref() == Some(parent.as_str()) {
                    affected.push(child_id.clone());
                }
            }
            index += 1;
        }
        let mut cancelled = Vec::new();
        for task_id in affected {
            let task = self.tasks.get_mut(&task_id).expect("collected from graph");
            if !task.state.is_terminal() {
                task.state = TaskState::Cancelled;
                cancelled.push(task_id);
            }
        }
        Ok(cancelled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn grants(values: &[&str]) -> BTreeSet<String> {
        values.iter().map(|s| (*s).to_owned()).collect()
    }
    #[test]
    fn handoff_is_parent_bound_single_use_and_traceable() {
        let mut g = TaskGraph::default();
        g.register_root("root", "primary", grants(&["read"]), "host")
            .unwrap();
        g.delegate("root", "child", "research", grants(&["read"]), "host")
            .unwrap();
        assert_eq!(
            g.handoff_result("wrong", "child", "ref-1", "run-1"),
            Err(DelegationError::InvalidHandoff)
        );
        g.transition("child", TaskState::Running).unwrap();
        assert_eq!(
            g.handoff_result("root", "child", "ref-1", "run-1"),
            Err(DelegationError::InvalidHandoff)
        );
        g.transition("child", TaskState::Succeeded).unwrap();
        let result = g.handoff_result("root", "child", "ref-1", "run-1").unwrap();
        assert_eq!(result.parent_id, "root");
        assert_eq!(result.provenance, "run-1");
        assert_eq!(
            g.handoff_result("root", "child", "ref-2", "run-2"),
            Err(DelegationError::ResultAlreadyRecorded)
        );
    }

    #[test]
    fn restart_fails_inflight_without_replaying_side_effects() {
        let mut g = TaskGraph::default();
        g.register_root("root", "primary", grants(&["read"]), "host")
            .unwrap();
        g.delegate("root", "pending", "research", grants(&["read"]), "host")
            .unwrap();
        g.delegate("root", "running", "research", grants(&["read"]), "host")
            .unwrap();
        g.transition("running", TaskState::Running).unwrap();
        assert_eq!(g.fail_inflight_on_restart(), vec!["running"]);
        assert_eq!(g.task("running").unwrap().state, TaskState::Failed);
        assert_eq!(g.task("pending").unwrap().state, TaskState::Pending);
        assert!(g.fail_inflight_on_restart().is_empty());
        assert_eq!(
            g.transition("running", TaskState::Succeeded),
            Err(DelegationError::InvalidTransition)
        );
    }

    #[test]
    fn context_isolated_and_shared_refs_must_be_explicit() {
        let mut g = TaskGraph::default();
        g.register_root("root", "primary", grants(&["read"]), "host")
            .unwrap();
        g.delegate("root", "child", "research", grants(&["read"]), "host")
            .unwrap();
        g.set_context(
            "root",
            TaskContext {
                private_refs: grants(&["secret"]),
                shared_refs: grants(&["public"]),
            },
        )
        .unwrap();
        assert_eq!(
            g.set_context(
                "child",
                TaskContext {
                    private_refs: grants(&["secret"]),
                    shared_refs: grants(&["public"])
                }
            ),
            Err(DelegationError::ContextViolation)
        );
        assert_eq!(
            g.set_context(
                "child",
                TaskContext {
                    private_refs: BTreeSet::new(),
                    shared_refs: grants(&["unapproved"])
                }
            ),
            Err(DelegationError::ContextViolation)
        );
        g.set_context(
            "child",
            TaskContext {
                private_refs: grants(&["child-private"]),
                shared_refs: grants(&["public"]),
            },
        )
        .unwrap();
        assert!(!g.context("child").unwrap().private_refs.contains("secret"));
    }

    #[test]
    fn trace_records_provenance_once_and_links_task() {
        let mut g = TaskGraph::default();
        g.register_root("root", "primary", grants(&["read"]), "host")
            .unwrap();
        g.record_trace("root", "event-1", "delegate", "host-run-1")
            .unwrap();
        assert_eq!(g.trace("event-1").unwrap().task_id, "root");
        assert_eq!(
            g.record_trace("root", "event-1", "delegate", "host-run-2"),
            Err(DelegationError::TraceAlreadyRecorded)
        );
        assert_eq!(
            g.record_trace("missing", "event-2", "delegate", "host-run-2"),
            Err(DelegationError::MissingParent)
        );
    }

    #[test]
    fn checkpoint_roundtrip_fails_inflight_closed() {
        let mut graph = TaskGraph::default();
        graph
            .register_root("root", "primary", grants(&["read"]), "host")
            .unwrap();
        graph
            .delegate("root", "child", "research", grants(&["read"]), "host")
            .unwrap();
        graph.transition("child", TaskState::Running).unwrap();
        graph
            .record_trace("child", "event-1", "invoke", "host-run-1")
            .unwrap();
        let path =
            std::env::temp_dir().join(format!("ocp-s7-checkpoint-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        graph.save_checkpoint(&path).unwrap();
        let recovered = TaskGraph::load_checkpoint(&path).unwrap();
        assert_eq!(recovered.task("child").unwrap().state, TaskState::Failed);
        assert_eq!(recovered.trace("event-1").unwrap().provenance, "host-run-1");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn invalid_snapshot_is_rejected() {
        let path = std::env::temp_dir().join(format!("ocp-s7-invalid-{}.json", std::process::id()));
        std::fs::write(&path, b"{\"version\":2,\"graph\":{}}").unwrap();
        assert!(matches!(
            TaskGraph::load_checkpoint(&path),
            Err(DelegationError::InvalidSnapshot)
        ));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn parent_failure_and_timeout_cancel_all_descendants() {
        for terminal in [TaskState::Failed, TaskState::TimedOut, TaskState::Cancelled] {
            let mut graph = TaskGraph::default();
            graph
                .register_root("root", "primary", grants(&["read"]), "host")
                .unwrap();
            graph
                .delegate("root", "a", "research", grants(&["read"]), "host")
                .unwrap();
            graph
                .delegate("a", "b", "audit", grants(&["read"]), "host")
                .unwrap();
            graph.transition("root", TaskState::Running).unwrap();
            graph.transition("a", TaskState::Running).unwrap();
            graph.transition("root", terminal.clone()).unwrap();
            assert_eq!(graph.task("a").unwrap().state, TaskState::Cancelled);
            assert_eq!(graph.task("b").unwrap().state, TaskState::Cancelled);
            assert_eq!(
                graph.transition("b", TaskState::Running),
                Err(DelegationError::InvalidTransition)
            );
        }
    }

    #[test]
    fn parent_cannot_finish_with_active_child_or_child_run_after_parent_finishes() {
        let mut graph = TaskGraph::default();
        graph
            .register_root("root", "primary", grants(&["read"]), "host")
            .unwrap();
        graph
            .delegate("root", "child", "research", grants(&["read"]), "host")
            .unwrap();
        graph.transition("root", TaskState::Running).unwrap();
        assert_eq!(
            graph.transition("root", TaskState::Succeeded),
            Err(DelegationError::InvalidTransition)
        );
        graph.transition("child", TaskState::Running).unwrap();
        graph.transition("child", TaskState::Succeeded).unwrap();
        graph.transition("root", TaskState::Succeeded).unwrap();
        assert_eq!(
            graph.delegate("root", "another", "research", grants(&["read"]), "host"),
            Err(DelegationError::ParentInactive)
        );
    }

    #[test]
    fn restart_cancels_pending_descendants_of_crashed_parent() {
        let mut graph = TaskGraph::default();
        graph
            .register_root("root", "primary", grants(&["read"]), "host")
            .unwrap();
        graph
            .delegate(
                "root",
                "pending-child",
                "research",
                grants(&["read"]),
                "host",
            )
            .unwrap();
        graph
            .delegate(
                "pending-child",
                "grandchild",
                "audit",
                grants(&["read"]),
                "host",
            )
            .unwrap();
        graph.transition("root", TaskState::Running).unwrap();
        assert_eq!(graph.fail_inflight_on_restart(), vec!["root"]);
        assert_eq!(graph.task("root").unwrap().state, TaskState::Failed);
        assert_eq!(
            graph.task("pending-child").unwrap().state,
            TaskState::Cancelled
        );
        assert_eq!(
            graph.task("grandchild").unwrap().state,
            TaskState::Cancelled
        );
        assert_eq!(
            graph.transition("pending-child", TaskState::Running),
            Err(DelegationError::InvalidTransition)
        );
    }

    #[test]
    fn terminal_parent_cannot_accept_late_child_handoff() {
        let mut graph = TaskGraph::default();
        graph
            .register_root("root", "primary", grants(&["read"]), "host")
            .unwrap();
        graph
            .delegate("root", "child", "research", grants(&["read"]), "host")
            .unwrap();
        graph.transition("child", TaskState::Running).unwrap();
        graph.transition("child", TaskState::Succeeded).unwrap();
        graph.transition("root", TaskState::Running).unwrap();
        graph.transition("root", TaskState::Succeeded).unwrap();
        assert_eq!(
            graph.handoff_result("root", "child", "late-result", "proof"),
            Err(DelegationError::InvalidHandoff)
        );
        assert!(graph.result("child").is_none());
    }

    #[test]
    fn delegation_requires_explicit_narrow_scope() {
        let mut g = TaskGraph::default();
        g.register_root("root", "primary", grants(&["read", "write"]), "host")
            .unwrap();
        assert_eq!(
            g.delegate("root", "child", "research", grants(&["admin"]), "host"),
            Err(DelegationError::Escalation)
        );
        assert_eq!(
            g.delegate("root", "child", "research", grants(&[]), "host"),
            Err(DelegationError::EmptyGrant)
        );
        g.delegate("root", "child", "research", grants(&["read"]), "host")
            .unwrap();
        assert_eq!(g.task("child").unwrap().grants, grants(&["read"]));
        assert_eq!(
            g.delegate(
                "child",
                "grandchild",
                "developer",
                grants(&["write"]),
                "host"
            ),
            Err(DelegationError::Escalation)
        );
    }
    #[test]
    fn cancellation_propagates_and_never_restarts_terminal_children() {
        let mut g = TaskGraph::default();
        g.register_root("root", "primary", grants(&["read"]), "host")
            .unwrap();
        g.delegate("root", "a", "research", grants(&["read"]), "host")
            .unwrap();
        g.delegate("a", "b", "research", grants(&["read"]), "host")
            .unwrap();
        assert_eq!(g.cancel_subtree("root").unwrap(), vec!["root", "a", "b"]);
        assert_eq!(
            g.transition("b", TaskState::Running),
            Err(DelegationError::InvalidTransition)
        );
        assert!(g.cancel_subtree("root").unwrap().is_empty());
    }
    #[test]
    fn state_machine_rejects_duplicate_completion_and_duplicate_ids() {
        let mut g = TaskGraph::default();
        g.register_root("root", "primary", grants(&["read"]), "host")
            .unwrap();
        assert_eq!(
            g.register_root("root", "primary", grants(&["read"]), "host"),
            Err(DelegationError::DuplicateTask)
        );
        g.transition("root", TaskState::Running).unwrap();
        g.transition("root", TaskState::Succeeded).unwrap();
        assert_eq!(
            g.transition("root", TaskState::Succeeded),
            Err(DelegationError::InvalidTransition)
        );
        assert_eq!(
            g.delegate("root", "child", "research", grants(&["read"]), "host"),
            Err(DelegationError::ParentInactive)
        );
    }
}
