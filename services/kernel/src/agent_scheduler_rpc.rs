//! Scheduler-purpose private verified pipe handler; never grants native consent.
#![forbid(unsafe_code)]
use super::*;
use crate::agent_task_dispatch::scheduler_host::{monitor, KernelSchedulerHost};
use ocp_agent_scheduler::{Job, ScheduleCommand, ScheduleCommandInput};
use ocp_ipc::agent_scheduler_wire as wire;

fn health(value: monitor::HostHealth) -> wire::HostHealth {
    match value {
        monitor::HostHealth::Ready => wire::HostHealth::Ready,
        monitor::HostHealth::Faulted => wire::HostHealth::Faulted,
    }
}
fn job(value: monitor::ObservedJob) -> wire::JobView {
    use ocp_agent_scheduler::JobState as S;
    use wire::JobState as W;
    let state = match value.state {
        S::Scheduled => W::Scheduled,
        S::Running => W::Running,
        S::PauseRequested => W::PauseRequested,
        S::CancelRequested => W::CancelRequested,
        S::Paused => W::Paused,
        S::Completed => W::Completed,
        S::Cancelled => W::Cancelled,
        S::Quarantined => W::Quarantined,
    };
    wire::JobView {
        job_id: value.job_id,
        task_id: value.task_id,
        due_at: value.due_at,
        state,
        revision: wire::WireRevision(value.revision),
        completed_steps: value.completed_steps,
        total_steps: value.total_steps,
        result_available: value.result_available,
    }
}
fn receipt(value: Job) -> wire::SchedulerReply {
    wire::SchedulerReply::Commit {
        schema: wire::ReplySchema::V1,
        receipt: wire::CommitReceipt {
            job_id: value.id,
            revision: wire::WireRevision(value.revision),
        },
    }
}
impl PreviewTaskExecutor {
    pub(super) fn scheduler_checked(
        &mut self,
        request: wire::SchedulerRequest,
    ) -> Result<Value, AgentError> {
        request.validate().map_err(|_| AgentError::NotFound)?;
        let guard = self
            .identity
            .lease
            .enter(
                &self.identity.owner,
                &self.identity.sid,
                self.identity.epoch,
            )
            .map_err(|_| AgentError::NotFound)?;
        if !guard.is_active() || self.preview_used {
            return Err(AgentError::NotFound);
        }
        if !matches!(&request, wire::SchedulerRequest::Enable { .. }) && !self.scheduler_mode {
            return Err(AgentError::InvalidTransition);
        }
        let response = match request {
            wire::SchedulerRequest::Enable { .. } => {
                if self.scheduler_mode {
                    return Err(AgentError::InvalidTransition);
                }
                // Purpose is latched even if enable fails; never fall back to
                // preview/Model authority on this consent-scoped connection.
                self.scheduler_mode = true;
                self.ensure_open()?;
                let dispatcher = self.dispatcher.take().ok_or(AgentError::NotFound)?;
                self.scheduler = Some(KernelSchedulerHost::activate(dispatcher)?);
                wire::SchedulerReply::Session {
                    schema: wire::ReplySchema::V1,
                    enabled: true,
                }
            }
            wire::SchedulerRequest::Disable { .. } => {
                let host = self.scheduler.as_mut().ok_or(AgentError::NotFound)?;
                host.shutdown()?; // Retain host/lock on error; NO false disabled ACK.
                self.scheduler.take();
                wire::SchedulerReply::Session {
                    schema: wire::ReplySchema::V1,
                    enabled: false,
                }
            }
            wire::SchedulerRequest::ReferenceCreate {
                due_at,
                idempotency_key,
                ..
            } => receipt(
                self.scheduler
                    .as_ref()
                    .ok_or(AgentError::NotFound)?
                    .create_reference(due_at, &idempotency_key)?,
            ),
            wire::SchedulerRequest::Control {
                job_id,
                command,
                expected_revision,
                idempotency_key,
                ..
            } => {
                let command = match command {
                    wire::SchedulerControl::Pause => ScheduleCommand::Pause,
                    wire::SchedulerControl::Resume => ScheduleCommand::Resume,
                    wire::SchedulerControl::Cancel => ScheduleCommand::Cancel,
                };
                receipt(
                    self.scheduler
                        .as_ref()
                        .ok_or(AgentError::NotFound)?
                        .command(ScheduleCommandInput {
                            job_id,
                            command,
                            expected_revision: expected_revision.0,
                            idempotency_key,
                        })?,
                )
            }
            wire::SchedulerRequest::Inspect { job_id, .. } => {
                let observed = self
                    .scheduler
                    .as_ref()
                    .ok_or(AgentError::NotFound)?
                    .observe(job_id)?;
                wire::SchedulerReply::Observation {
                    schema: wire::ReplySchema::V1,
                    observation: wire::Observation {
                        observed_at: observed.observed_at,
                        host_health: health(observed.host_health),
                        worker_active: observed.worker_active,
                        job: job(observed.job),
                    },
                }
            }
            wire::SchedulerRequest::List {
                after_job_id,
                limit,
                ..
            } => {
                let page = self
                    .scheduler
                    .as_ref()
                    .ok_or(AgentError::NotFound)?
                    .observe_page(after_job_id, limit)?;
                wire::SchedulerReply::Page {
                    schema: wire::ReplySchema::V1,
                    observed_at: page.observed_at,
                    host_health: health(page.host_health),
                    jobs: page
                        .jobs
                        .into_iter()
                        .map(|entry| wire::PageEntry {
                            worker_active: entry.worker_active,
                            job: job(entry.job),
                        })
                        .collect(),
                    next_cursor: page.next_cursor,
                }
            }
        };
        let encoded = wire::encode_reply(&response).map_err(|_| AgentError::NotFound)?;
        let payload = serde_json::from_slice(&encoded).map_err(|_| AgentError::NotFound)?;
        if !guard.is_active() {
            return Err(AgentError::NotFound);
        }
        Ok(payload)
    }
}
