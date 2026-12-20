//! ADR-0067 internal safe-point worker. Not wired to startup or IPC.
#![forbid(unsafe_code)]
#![allow(dead_code)] // Live dispatcher/startup wiring is a later slice.

use crate::agent_task_lease::{TaskLeasePermit, VerifiedTaskLease};
use ocp_agent_runtime::{AgentError, HostCaller};
use ocp_agent_scheduler::{Job, JobState};
use ocp_agent_task_store::{WorkerCommit, WorkerUpdate};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use uuid::Uuid;

/// Host-local outcomes, not serialized receipts or Task completion authority.
pub(crate) enum WorkerBoundary {
    Checkpoint(Job),
    SafeStop(Job),
    ReadyForCompletion(Job),
}

/// The authenticated host must read/claim registered work in SQLCipher first
/// and give each committed claim to exactly one worker. This primitive does
/// not accept wire input, grant capabilities, open storage or start a thread.
pub(crate) struct ReferenceWorker {
    committed: Job,
    caller: HostCaller,
    permit: Option<TaskLeasePermit>,
    last_step_digest: Option<[u8; 32]>,
    #[cfg(test)]
    after_step: Option<Box<dyn FnOnce() + Send>>,
}

impl ReferenceWorker {
    pub(crate) fn from_committed_claim(
        lease: Arc<VerifiedTaskLease>,
        cloud_user: &str,
        sid: &str,
        epoch: Uuid,
        claimed: &Job,
    ) -> Result<Self, AgentError> {
        let permit = lease
            .enter(cloud_user, sid, epoch)
            .map_err(|_| AgentError::NotFound)?;
        let caller = HostCaller::new(&format!("ocp-cloud-{cloud_user}"))?;
        if claimed.owner_profile_id != caller.profile_id() || !permit.is_active() {
            return Err(AgentError::NotFound);
        }
        claimed
            .validate()
            .map_err(|_| AgentError::CheckpointCorrupt)?;
        if claimed.state != JobState::Running || claimed.revision == 0 {
            return Err(AgentError::InvalidTransition);
        }
        Ok(Self {
            committed: claimed.clone(),
            caller,
            permit: Some(permit),
            last_step_digest: None,
            #[cfg(test)]
            after_step: None,
        })
    }

    /// Explicit single safe-point advance, never a loop. `current` and the
    /// persistence callback must come from the authenticated host/store, not
    /// a renderer or worker reply. Permit spans computation AND transaction.
    /// Any uncertain failure retires this worker; host must reconcile storage
    /// under new authority before it can resume, not blindly retry execution.
    pub(crate) fn advance(
        &mut self,
        current: &Job,
        persist: impl FnOnce(&WorkerCommit) -> Result<Job, AgentError>,
    ) -> Result<WorkerBoundary, AgentError> {
        let outcome = self.advance_inner(current, persist);
        if outcome.is_err() || matches!(&outcome, Ok(WorkerBoundary::SafeStop(_))) {
            self.permit.take();
        }
        outcome
    }

    /// Explicit finalization of fully committed reference work. The host's
    /// persistence callback must atomically bind the result to Job AND parent
    /// Task (schema 1.3). Readiness alone is never a completion receipt. Any
    /// outcome retires the permit; an uncertain commit requires reconciliation.
    pub(crate) fn finish(
        &mut self,
        current: &Job,
        persist: impl FnOnce(&WorkerCommit) -> Result<Job, AgentError>,
    ) -> Result<Job, AgentError> {
        let outcome = (|| {
            self.validate_current(current)?;
            if current.state != JobState::Running || current.completed_steps != current.total_steps
            {
                return Err(AgentError::InvalidTransition);
            }
            let attempt = current.attempt_id.ok_or(AgentError::InvalidTransition)?;
            self.active()?;
            let done = persist(&WorkerCommit {
                job_id: current.id,
                expected_revision: current.revision,
                attempt_id: attempt,
                update: WorkerUpdate::Complete,
                idempotency_key: format!("{attempt}:complete"),
            })?;
            let reference = done.result_ref.ok_or(AgentError::CheckpointCorrupt)?;
            let expected = current
                .complete(&self.caller, current.revision, attempt, reference)
                .map_err(|_| AgentError::InvalidTransition)?;
            if done != expected {
                return Err(AgentError::CheckpointCorrupt);
            }
            self.active()?;
            self.committed = done.clone();
            Ok(done)
        })();
        self.permit.take();
        outcome
    }

    fn active(&self) -> Result<(), AgentError> {
        if self.permit.as_ref().is_some_and(TaskLeasePermit::is_active) {
            Ok(())
        } else {
            Err(AgentError::NotFound)
        }
    }

    fn validate_current(&self, current: &Job) -> Result<(), AgentError> {
        self.active()?;
        if current.owner_profile_id != self.caller.profile_id() {
            return Err(AgentError::NotFound);
        }
        current
            .validate()
            .map_err(|_| AgentError::CheckpointCorrupt)?;
        let old = &self.committed;
        if current.id != old.id
            || current.task_id != old.task_id
            || current.task_revision != old.task_revision
            || current.work_ref != old.work_ref
            || current.due_at != old.due_at
            || current.total_steps != old.total_steps
            || current.attempt_id != old.attempt_id
            || current.completed_steps != old.completed_steps
        {
            return Err(AgentError::InvalidTransition);
        }
        let delta = current
            .revision
            .checked_sub(old.revision)
            .ok_or(AgentError::RevisionConflict)?;
        let valid = match current.state {
            JobState::Running => delta == 0,
            JobState::PauseRequested => delta == 1,
            JobState::CancelRequested => (1..=2).contains(&delta),
            _ => false,
        };
        if !valid {
            return Err(AgentError::RevisionConflict);
        }
        Ok(())
    }

    fn advance_inner(
        &mut self,
        current: &Job,
        persist: impl FnOnce(&WorkerCommit) -> Result<Job, AgentError>,
    ) -> Result<WorkerBoundary, AgentError> {
        self.validate_current(current)?;
        let attempt = current.attempt_id.ok_or(AgentError::InvalidTransition)?;
        let stopping = current.state != JobState::Running;
        let (update, expected, key, digest) = if stopping {
            let next = current
                .acknowledge_stop(&self.caller, current.revision, attempt)
                .map_err(|_| AgentError::InvalidTransition)?;
            (
                WorkerUpdate::AcknowledgeStop,
                next,
                format!("{attempt}:stop:{}", current.revision),
                None,
            )
        } else {
            if current.completed_steps == current.total_steps {
                // Not a completed Job/Task. Only explicit finish() can request
                // the host's atomic parent Task/result persistence.
                return Ok(WorkerBoundary::ReadyForCompletion(current.clone()));
            }
            let step = current.completed_steps + 1;
            let mut hash = Sha256::new();
            hash.update(b"ocp.deterministic-reference-step/1");
            hash.update(current.work_ref.as_bytes());
            hash.update(current.task_id.as_bytes());
            hash.update(step.to_le_bytes());
            let digest: [u8; 32] = hash.finalize().into();
            #[cfg(test)]
            if let Some(hook) = self.after_step.take() {
                hook();
            }
            self.active()?; // Mid-step revocation cannot persist new progress.
            let next = current
                .checkpoint(&self.caller, current.revision, attempt, step)
                .map_err(|_| AgentError::InvalidTransition)?;
            (
                WorkerUpdate::Checkpoint {
                    completed_steps: step,
                },
                next,
                format!("{attempt}:step:{step}"),
                Some(digest),
            )
        };
        self.active()?;
        let committed = persist(&WorkerCommit {
            job_id: current.id,
            expected_revision: current.revision,
            attempt_id: attempt,
            update,
            idempotency_key: key,
        })?;
        // A callback is trusted host code but cannot manufacture a success
        // snapshot. Lease remains held until any in-flight commit retires;
        // logout cannot ACK across it, even if revocation races the transaction.
        if committed != expected {
            return Err(AgentError::CheckpointCorrupt);
        }
        self.active()?;
        self.committed = committed.clone();
        if let Some(digest) = digest {
            self.last_step_digest = Some(digest);
        }
        Ok(if stopping {
            WorkerBoundary::SafeStop(committed)
        } else {
            WorkerBoundary::Checkpoint(committed)
        })
    }
}

#[cfg(test)]
#[path = "agent_scheduler_worker_tests.rs"]
mod tests;
