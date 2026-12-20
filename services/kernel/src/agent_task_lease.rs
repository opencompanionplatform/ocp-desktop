//! S1.1M next: fail-closed Kernel Task lease revocation barrier.
//!
//! Internal policy primitive only. This module does NOT register a Task IPC
//! command, create a database or grant any Agent tool capability. A real Task
//! dispatcher must hold the returned permit throughout each authenticated
//! operation, check is_active() before side effects, and retire its permit
//! before successful logout/revocation ACK.
#![forbid(unsafe_code)]
// Pre-Task-route lease API deliberately implemented before live task dispatch.
#![allow(dead_code)]

use std::{
    collections::HashMap,
    io,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

fn deny() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Kernel Agent Task lease denied",
    )
}
fn timeout() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "Kernel Agent Task lease still in flight",
    )
}

/// Account and generation originate ONLY from a successfully verified Cloud
/// response and Kernel-minted session epoch. Never from Task JSON or the UI.
pub(crate) struct VerifiedTaskLease {
    owner: String,
    sid: String,
    epoch: Uuid,
    expiry: Instant,
    status: Mutex<LeaseStatus>,
    drained: Condvar,
}

#[derive(Default)]
struct LeaseStatus {
    revoked: bool,
    in_flight: usize,
    #[cfg(feature = "agent-scheduler-experimental")]
    scheduler_wakes: Vec<std::sync::mpsc::SyncSender<()>>,
}

#[cfg(feature = "agent-scheduler-experimental")]
fn wake_schedulers(state: &mut LeaseStatus) {
    use std::sync::mpsc::TrySendError;
    state
        .scheduler_wakes
        .retain(|wake| !matches!(wake.try_send(()), Err(TrySendError::Disconnected(_))));
}

impl VerifiedTaskLease {
    /// This constructor must be called only after Kernel HTTPS /v1/me proof.
    pub(crate) fn after_cloud_verification(
        owner: &str,
        sid: &str,
        kernel_epoch: Uuid,
        ttl: Duration,
    ) -> io::Result<Arc<Self>> {
        if owner.is_empty()
            || owner.len() > 160
            || Uuid::parse_str(owner).is_err()
            || !sid.starts_with("S-1-")
            || sid.len() > 192
            || kernel_epoch.is_nil()
            || ttl.is_zero()
            || ttl > Duration::from_secs(300)
        {
            return Err(deny());
        }
        let expiry = Instant::now().checked_add(ttl).ok_or_else(deny)?;
        Ok(Arc::new(Self {
            owner: owner.to_owned(),
            sid: sid.to_owned(),
            epoch: kernel_epoch,
            expiry,
            status: Mutex::new(LeaseStatus::default()),
            drained: Condvar::new(),
        }))
    }

    /// Lock serializes new work with revocation. The correct owner/SID/epoch
    /// are independently bound to the OS-verified connection.
    pub(crate) fn enter(
        self: &Arc<Self>,
        owner: &str,
        sid: &str,
        kernel_epoch: Uuid,
    ) -> io::Result<TaskLeasePermit> {
        let mut state = self.status.lock().map_err(|_| deny())?;
        if state.revoked
            || Instant::now() >= self.expiry
            || self.owner != owner
            || self.sid != sid
            || self.epoch != kernel_epoch
        {
            return Err(deny());
        }
        state.in_flight = state.in_flight.checked_add(1).ok_or_else(deny)?;
        Ok(TaskLeasePermit {
            lease: Arc::clone(self),
        })
    }

    /// The caller MUST stop/cancel async work and quiesce its real Task
    /// executor before invoking this. It immediately denies new operations
    /// and waits for permits to exit. A deadline failure means NO success ACK.
    pub(crate) fn revoke_and_drain(&self, deadline: Duration) -> io::Result<()> {
        // Even an invalid timeout must close admission first. Never leave a
        // previously obtained Arc usable after a failed revoke attempt.
        let mut state = self.status.lock().map_err(|_| deny())?;
        state.revoked = true;
        #[cfg(feature = "agent-scheduler-experimental")]
        wake_schedulers(&mut state);
        if deadline.is_zero() || deadline > Duration::from_secs(30) {
            return Err(deny());
        }
        let end = Instant::now().checked_add(deadline).ok_or_else(deny)?;
        while state.in_flight != 0 {
            let remaining = end.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(timeout());
            }
            let (next, result) = self
                .drained
                .wait_timeout(state, remaining)
                .map_err(|_| deny())?;
            state = next;
            if result.timed_out() && state.in_flight != 0 {
                return Err(timeout());
            }
        }
        Ok(())
    }

    /// EOF/crash/drop must mark the lease unusable immediately even if no
    /// caller can safely wait for the drain. Never promote this to a success ACK.
    pub(crate) fn revoke_now(&self) {
        let mut state = self
            .status
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state.revoked = true;
        #[cfg(feature = "agent-scheduler-experimental")]
        wake_schedulers(&mut state);
        self.drained.notify_all();
    }

    #[cfg(feature = "agent-task-preview")]
    pub(crate) fn kernel_epoch(&self) -> Uuid {
        self.epoch
    }

    #[cfg(test)]
    pub(crate) fn fixture_enter(self: &Arc<Self>) -> io::Result<TaskLeasePermit> {
        self.enter(&self.owner, &self.sid, self.epoch)
    }

    pub(crate) fn active_count(&self) -> usize {
        self.status
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .in_flight
    }

    #[cfg(feature = "agent-scheduler-experimental")]
    pub(crate) fn observe_scheduler(
        &self,
        wake: std::sync::mpsc::SyncSender<()>,
    ) -> io::Result<()> {
        let mut state = self.status.lock().map_err(|_| deny())?;
        if state.revoked || Instant::now() >= self.expiry {
            return Err(deny());
        }
        wake_schedulers(&mut state); // Retire closed observers; never block revocation.
        if state.scheduler_wakes.len() >= 32 {
            return Err(deny());
        }
        state.scheduler_wakes.push(wake);
        Ok(())
    }
    #[cfg(feature = "agent-scheduler-experimental")]
    pub(crate) fn scheduler_deadline(&self) -> Instant {
        self.expiry
    }
}

pub(crate) struct TaskLeasePermit {
    lease: Arc<VerifiedTaskLease>,
}
impl TaskLeasePermit {
    /// Re-check at each side-effect boundary. An accepted permit is NOT an
    /// irrevocable capability; it becomes invalid as soon as logout starts.
    pub(crate) fn is_active(&self) -> bool {
        let Ok(state) = self.lease.status.lock() else {
            return false;
        };
        !state.revoked && Instant::now() < self.lease.expiry
    }
}
impl Drop for TaskLeasePermit {
    fn drop(&mut self) {
        let mut state = self
            .lease
            .status
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state.in_flight -= 1;
        self.lease.drained.notify_all();
    }
}

#[derive(Default)]
pub(crate) struct KernelAgentTaskLeaseRegistry {
    sessions: HashMap<Uuid, Arc<VerifiedTaskLease>>,
}
impl KernelAgentTaskLeaseRegistry {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn bind_verified(&mut self, verified: Arc<VerifiedTaskLease>) -> Uuid {
        let id = Uuid::new_v4();
        self.sessions.insert(id, verified);
        id
    }

    pub(crate) fn get(&self, id: Uuid) -> Option<Arc<VerifiedTaskLease>> {
        self.sessions.get(&id).cloned()
    }

    /// Removes registry identity first, then performs the drain barrier.
    /// Timed-out revocations remain inaccessible; caller must never ACK.
    pub(crate) fn revoke_and_drain(&mut self, id: Uuid, deadline: Duration) -> io::Result<()> {
        let lease = self.sessions.remove(&id).ok_or_else(deny)?;
        lease.revoke_and_drain(deadline)
    }

    pub(crate) fn revoke_now(&mut self, id: Uuid) {
        if let Some(lease) = self.sessions.remove(&id) {
            lease.revoke_now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread};

    #[cfg(feature = "agent-scheduler-experimental")]
    #[test]
    fn scheduler_observers_are_bounded_nonblocking_and_retire_closed_channels() {
        let (registry, id, _) = bound();
        let lease = registry.get(id).unwrap();
        let mut receivers = Vec::new();
        for _ in 0..32 {
            let (tx, rx) = mpsc::sync_channel(1);
            lease.observe_scheduler(tx).unwrap();
            receivers.push(rx);
        }
        let (extra, _rx) = mpsc::sync_channel(1);
        assert!(lease.observe_scheduler(extra).is_err());
        receivers.pop();
        let (fresh, rx) = mpsc::sync_channel(1);
        lease.observe_scheduler(fresh).unwrap();
        receivers.push(rx);
        for rx in &receivers {
            let _ = rx.try_recv();
        }
        lease.revoke_now();
        for rx in receivers {
            rx.recv_timeout(Duration::from_millis(100)).unwrap();
        }
        let (late, _) = mpsc::sync_channel(1);
        assert!(lease.observe_scheduler(late).is_err());
    }

    const OWNER: &str = "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10";
    const OTHER: &str = "0a229015-6a5d-7f31-8d5f-b3904c3b6b10";
    const SID: &str = "S-1-5-21-100";
    fn bound() -> (KernelAgentTaskLeaseRegistry, Uuid, Uuid) {
        let epoch = Uuid::new_v4();
        let mut sessions = KernelAgentTaskLeaseRegistry::new();
        let id = sessions.bind_verified(
            VerifiedTaskLease::after_cloud_verification(OWNER, SID, epoch, Duration::from_secs(10))
                .unwrap(),
        );
        (sessions, id, epoch)
    }

    #[test]
    fn denies_wrong_owner_sid_generation_and_unauthenticated_input() {
        let (registry, id, epoch) = bound();
        let lease = registry.get(id).unwrap();
        assert!(lease.enter(OWNER, SID, epoch).is_ok());
        assert!(lease.enter(OTHER, SID, epoch).is_err());
        assert!(lease.enter(OWNER, "S-1-5-21-101", epoch).is_err());
        assert!(lease.enter(OWNER, SID, Uuid::new_v4()).is_err());
        assert!(VerifiedTaskLease::after_cloud_verification(
            "forged-user",
            SID,
            epoch,
            Duration::from_secs(10)
        )
        .is_err());
        assert!(VerifiedTaskLease::after_cloud_verification(
            OWNER,
            SID,
            Uuid::nil(),
            Duration::from_secs(10)
        )
        .is_err());
    }

    #[test]
    fn logout_barrier_waits_for_inflight_permit_then_all_future_ops_deny() {
        let (mut registry, id, epoch) = bound();
        let lease = registry.get(id).unwrap();
        let permit = lease.enter(OWNER, SID, epoch).unwrap();
        let (signal, received) = mpsc::channel();
        let worker = thread::spawn(move || {
            signal.send(()).unwrap();
            registry
                .revoke_and_drain(id, Duration::from_secs(2))
                .unwrap();
            registry
        });
        received.recv().unwrap();
        let until = Instant::now() + Duration::from_secs(1);
        while permit.is_active() && Instant::now() < until {
            thread::yield_now();
        }
        assert!(
            !permit.is_active(),
            "in-flight permission cancelled on logout"
        );
        assert!(lease.enter(OWNER, SID, epoch).is_err());
        assert_eq!(lease.active_count(), 1);
        drop(permit);
        let emptied = worker.join().unwrap();
        assert!(
            emptied.get(id).is_none(),
            "no old lease survives logout ACK"
        );
    }

    #[test]
    fn outstanding_task_timeout_never_allows_success_receipt() {
        let (mut registry, id, epoch) = bound();
        let lease = registry.get(id).unwrap();
        let permit = lease.enter(OWNER, SID, epoch).unwrap();
        let error = registry
            .revoke_and_drain(id, Duration::from_millis(10))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(!permit.is_active());
        assert!(lease.enter(OWNER, SID, epoch).is_err());
        assert!(registry.get(id).is_none());
        drop(permit);
    }

    #[test]
    fn invalid_revoke_deadline_still_disables_existing_permit() {
        let (mut registry, id, epoch) = bound();
        let lease = registry.get(id).unwrap();
        let permit = lease.enter(OWNER, SID, epoch).unwrap();
        assert_eq!(
            registry
                .revoke_and_drain(id, Duration::ZERO)
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(!permit.is_active());
        assert!(lease.enter(OWNER, SID, epoch).is_err());
        assert!(registry.get(id).is_none());
        drop(permit);
    }

    #[test]
    fn crashing_connection_revokes_synchronously_and_new_epoch_cannot_reuse_old_lease() {
        let (mut registry, id, epoch) = bound();
        let old = registry.get(id).unwrap();
        let permit = old.enter(OWNER, SID, epoch).unwrap();
        registry.revoke_now(id);
        assert!(!permit.is_active());
        assert!(old.enter(OWNER, SID, epoch).is_err());
        let new_epoch = Uuid::new_v4();
        let other_id = registry.bind_verified(
            VerifiedTaskLease::after_cloud_verification(
                OTHER,
                SID,
                new_epoch,
                Duration::from_secs(5),
            )
            .unwrap(),
        );
        assert!(registry
            .get(other_id)
            .unwrap()
            .enter(OWNER, SID, epoch)
            .is_err());
        assert!(registry
            .get(other_id)
            .unwrap()
            .enter(OTHER, SID, new_epoch)
            .is_ok());
        drop(permit);
    }

    #[test]
    fn already_revoked_or_unregistered_lease_does_not_ack() {
        let (mut registry, id, _) = bound();
        assert!(registry
            .revoke_and_drain(id, Duration::from_millis(50))
            .is_ok());
        assert_eq!(
            registry
                .revoke_and_drain(id, Duration::from_millis(50))
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
    }
}
