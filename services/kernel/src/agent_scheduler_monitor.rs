//! Private, Serialize-only diagnostic projection, NOT a public wire contract.
#![forbid(unsafe_code)]

use chrono::{DateTime, Utc};
use ocp_agent_scheduler::{Job, JobState};
use serde::Serialize;
use uuid::Uuid;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ObservedEntry {
    pub(crate) worker_active: bool,
    pub(crate) job: ObservedJob,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SchedulerPageObservation {
    pub(crate) observed_at: DateTime<Utc>,
    pub(crate) host_health: HostHealth,
    pub(crate) jobs: Vec<ObservedEntry>,
    pub(crate) next_cursor: Option<Uuid>,
}

impl SchedulerPageObservation {
    pub(super) fn from_validated(
        page: &ocp_agent_task_store::SchedulePage,
        observed_at: DateTime<Utc>,
        faulted: bool,
        worker_id: Option<Uuid>,
    ) -> Self {
        let jobs = page
            .jobs
            .iter()
            .map(|job| {
                let observation = SchedulerObservation::from_validated(
                    job,
                    observed_at,
                    faulted,
                    worker_id == Some(job.id),
                );
                ObservedEntry {
                    worker_active: observation.worker_active,
                    job: observation.job,
                }
            })
            .collect();
        Self {
            observed_at,
            host_health: if faulted {
                HostHealth::Faulted
            } else {
                HostHealth::Ready
            },
            jobs,
            next_cursor: page.next_cursor,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum HostHealth {
    Ready,
    Faulted,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ObservedJob {
    pub(crate) job_id: Uuid,
    pub(crate) task_id: Uuid,
    pub(crate) due_at: DateTime<Utc>,
    pub(crate) state: JobState,
    pub(crate) revision: u64,
    pub(crate) completed_steps: u32,
    pub(crate) total_steps: u32,
    pub(crate) result_available: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SchedulerObservation {
    pub(crate) observed_at: DateTime<Utc>,
    pub(crate) host_health: HostHealth,
    pub(crate) worker_active: bool,
    pub(crate) job: ObservedJob,
}

impl SchedulerObservation {
    /// Caller MUST obtain Job through the current authorized store read,
    /// including Task/checkpoint/result validation. No untrusted constructor.
    pub(super) fn from_validated(
        job: &Job,
        observed_at: DateTime<Utc>,
        faulted: bool,
        worker_active: bool,
    ) -> Self {
        Self {
            observed_at,
            host_health: if faulted {
                HostHealth::Faulted
            } else {
                HostHealth::Ready
            },
            worker_active: worker_active && !faulted,
            job: ObservedJob {
                job_id: job.id,
                task_id: job.task_id,
                due_at: job.due_at,
                state: job.state,
                revision: job.revision,
                completed_steps: job.completed_steps,
                total_steps: job.total_steps,
                result_available: job.state == JobState::Completed && job.result_ref.is_some(),
            },
        }
    }
}
