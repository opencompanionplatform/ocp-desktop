//! Sprint 2 opt-in Kernel-side *native callback* approval bridge.
//! This module is NOT reachable from the Agent Task IPC or renderer. The
//! production Desktop-main -> independently authenticated Kernel consent
//! channel is intentionally not registered yet.
#![forbid(unsafe_code)]
#![allow(dead_code)] // Native menu/OS gesture transport remains behind release gate.

use crate::{
    agent_task_dispatch::KernelLeasedTaskDispatcher, agent_task_lease::VerifiedTaskLease,
    agent_task_preview::PreviewIdentity,
};
use chrono::{DateTime, Utc};
use ocp_agent_action_review::{
    durable::{DurableAuditEvent, EncryptedActionLedger},
    email_assistant::{EmailAssistantMockFlow, LocalEmailDraft, SimulatedSendReceipt},
    os_keystore::open_for_verified_windows_principal,
    ActionProposal, ActionSource, ApprovalReceipt, ReviewError, TrustedActor, UserChoice,
};
use ocp_agent_runtime::AgentError;
use ocp_ipc::{
    host_bootstrap::TrustedBootstrapProcess,
    native_action_approval::{new_nonce, NativeApprovalListener, NativeApprovalOffer},
};
use std::sync::Arc;
use uuid::Uuid;

/// A verified Kernel lease plus a Task *looked up in the actual task store*.
/// A renderer-provided owner/SID or arbitrary Task UUID cannot create one.
pub(crate) struct KernelEmailApprovalBridge {
    lease: Arc<VerifiedTaskLease>,
    owner: String,
    sid: String,
    epoch: Uuid,
    actor: TrustedActor,
    flow: EmailAssistantMockFlow,
}

impl KernelEmailApprovalBridge {
    fn from_verified_ledger(
        identity: PreviewIdentity,
        task_id: Uuid,
        dispatcher: &mut KernelLeasedTaskDispatcher,
        ledger: EncryptedActionLedger,
    ) -> Result<Self, AgentError> {
        identity.verify()?;
        dispatcher.state(task_id)?;
        let actor = TrustedActor::from_verified_kernel(
            &identity.owner,
            task_id,
            Some("email-assistant-reference"),
            ActionSource::Agent,
        )
        .map_err(|_| AgentError::NotFound)?;
        Ok(Self {
            lease: identity.lease,
            owner: identity.owner,
            sid: identity.sid,
            epoch: identity.epoch,
            actor,
            flow: EmailAssistantMockFlow::new(ledger),
        })
    }

    /// Production candidate OS custody. Caller must be the verified Kernel,
    /// never Agent Task JSON. A real native consent transport must call this.
    pub(crate) fn open_after_verified_task(
        identity: PreviewIdentity,
        task_id: Uuid,
        dispatcher: &mut KernelLeasedTaskDispatcher,
    ) -> Result<Self, AgentError> {
        identity.verify()?;
        dispatcher.state(task_id)?;
        let ledger = open_for_verified_windows_principal(&identity.owner, &identity.sid)
            .map_err(|_| AgentError::NotFound)?;
        Self::from_verified_ledger(identity, task_id, dispatcher, ledger)
    }

    fn enter(&self) -> Result<crate::agent_task_lease::TaskLeasePermit, ReviewError> {
        self.lease
            .enter(&self.owner, &self.sid, self.epoch)
            .map_err(|_| ReviewError::Denied)
    }

    /// Text-only local draft: never invokes an email mailbox or outbound API.
    pub(crate) fn draft(
        &self,
        to: &str,
        subject: &str,
        body: &str,
    ) -> Result<LocalEmailDraft, ReviewError> {
        let permit = self.enter()?;
        if !permit.is_active() {
            return Err(ReviewError::Denied);
        }
        LocalEmailDraft::compose(to, subject, body)
    }

    pub(crate) fn propose_mock_send(
        &mut self,
        draft: &LocalEmailDraft,
        key: &str,
        now: DateTime<Utc>,
    ) -> Result<ActionProposal, ReviewError> {
        let permit = self.enter()?;
        if !permit.is_active() {
            return Err(ReviewError::Denied);
        }
        self.flow.propose_mock_send(&self.actor, draft, key, now)
    }

    /// Only a separately OS/user-gesture authenticated *native* Desktop
    /// handler may supply `native_prompt`. The closure MUST NOT be bridged
    /// to JavaScript, Task IPC, untrusted JSON or an LLM/tool output.
    pub(crate) fn review_from_native_desktop(
        &mut self,
        id: Uuid,
        now: DateTime<Utc>,
        native_prompt: impl FnOnce(&ActionProposal) -> Result<UserChoice, ReviewError>,
    ) -> Result<Option<ApprovalReceipt>, ReviewError> {
        let permit = self.enter()?;
        self.flow
            .review_with_native_desktop_confirmation(&self.actor, id, now, |proposal| {
                if !permit.is_active() {
                    return Err(ReviewError::Denied);
                }
                let choice = native_prompt(proposal)?;
                if !permit.is_active() {
                    return Err(ReviewError::Denied);
                }
                Ok(choice)
            })
    }

    /// Native OS-dialog exchange over the independent, single-use, pinned
    /// Electron MAIN pipe. No Renderer/Agent Task IPC approval verb exists.
    /// Listener must be given a random name and the expected Desktop process
    /// identity from the trusted Launcher, NOT from a client JSON field.
    ///
    /// This remains feature-gated and deliberately has no production caller
    /// until Launcher Desktop-PID/start/SID proof and real OS acceptance pass.
    pub(crate) async fn review_via_pinned_desktop_main(
        &mut self,
        id: Uuid,
        desktop: &TrustedBootstrapProcess,
        pipe_name: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<ApprovalReceipt>, ReviewError> {
        let permit = self.enter()?;
        if !permit.is_active() || desktop.owner_sid() != self.sid {
            return Err(ReviewError::Denied);
        }
        let proposal = self.flow.pending_proposal(&self.actor, id, now)?;
        let target = proposal
            .parameters
            .get("to")
            .and_then(|item| item.as_str())
            .ok_or(ReviewError::Denied)?;
        let subject = proposal
            .parameters
            .get("subject")
            .and_then(|item| item.as_str())
            .ok_or(ReviewError::Denied)?;
        let offer = NativeApprovalOffer {
            schema: "ocp.native-approval/1".into(),
            nonce: new_nonce().map_err(|_| ReviewError::Denied)?,
            proposal_id: id.to_string(),
            fingerprint: proposal.fingerprint.clone(),
            task_id: proposal.actor.task_id.to_string(),
            risk: format!("{:?}", proposal.risk),
            action: proposal.action.clone(),
            target: target.into(),
            subject: subject.into(),
            reason: proposal.reason.clone(),
            policy_version: proposal.policy.into(),
            expires_at: proposal.expires_at.to_rfc3339(),
        };
        offer.verify().map_err(|_| ReviewError::Denied)?;
        let endpoint = NativeApprovalListener::bind(pipe_name).map_err(|_| ReviewError::Denied)?;
        let selected = endpoint
            .decide_once(desktop, &offer, std::time::Duration::from_secs(25))
            .await
            .map_err(|_| ReviewError::Denied)?;
        if !permit.is_active() || Utc::now() >= proposal.expires_at {
            return Err(ReviewError::Denied);
        }
        let choice = match selected.choice.as_str() {
            "allow-once" => UserChoice::AllowOnce,
            "deny" => UserChoice::Deny,
            "cancel-task" => UserChoice::CancelTask,
            _ => return Err(ReviewError::Denied),
        };
        self.review_from_native_desktop(id, Utc::now(), |verified| {
            if verified.fingerprint != offer.fingerprint
                || verified.proposal_id.to_string() != offer.proposal_id
            {
                return Err(ReviewError::Denied);
            }
            Ok(choice)
        })
    }

    /// Live opt-in entrypoint: ONLY the OS-verified Launcher can provide a
    /// Desktop process proof, and only a Kernel-held verified Task can call it.
    pub(crate) async fn review_via_launcher_pinned_desktop(
        &mut self,
        id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Option<ApprovalReceipt>, ReviewError> {
        let pinned = crate::agent_desktop_pin::trusted_desktop().ok_or(ReviewError::Denied)?;
        self.review_via_pinned_desktop_main(id, pinned.process(), pinned.approval_pipe(), now)
            .await
    }

    /// No transport to SMTP/Graph/Gmail exists in this module.
    pub(crate) fn simulate_send(
        &mut self,
        id: Uuid,
        receipt: &ApprovalReceipt,
        now: DateTime<Utc>,
    ) -> Result<SimulatedSendReceipt, ReviewError> {
        let permit = self.enter()?;
        if !permit.is_active() {
            return Err(ReviewError::Denied);
        }
        self.flow.simulate_send(&self.actor, id, receipt, now)
    }

    pub(crate) fn audit(&self, id: Uuid) -> Result<Vec<DurableAuditEvent>, ReviewError> {
        let permit = self.enter()?;
        if !permit.is_active() {
            return Err(ReviewError::Denied);
        }
        self.flow.audit(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_task_lease::VerifiedTaskLease;
    use ocp_agent_task_store::InMemoryTaskKeyStore;
    use std::time::Duration;

    fn fixture() -> (
        tempfile::TempDir,
        KernelEmailApprovalBridge,
        Arc<VerifiedTaskLease>,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let owner = "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10";
        let current_sid = TrustedBootstrapProcess::from_os_process(std::process::id())
            .unwrap()
            .owner_sid()
            .to_owned();
        let sid = current_sid.as_str();
        let epoch = Uuid::new_v4();
        let lease =
            VerifiedTaskLease::after_cloud_verification(owner, sid, epoch, Duration::from_secs(25))
                .unwrap();
        let mut keys = InMemoryTaskKeyStore::new();
        let mut dispatcher = KernelLeasedTaskDispatcher::open_verified(
            Arc::clone(&lease),
            owner,
            sid,
            epoch,
            &temp.path().join("task.db"),
            &mut keys,
        )
        .unwrap();
        let task = dispatcher
            .create("Local email draft mock QA", None, "email-qa-task")
            .unwrap();
        let task_id = Uuid::parse_str(
            serde_json::to_value(task).unwrap()["taskId"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        let ledger =
            EncryptedActionLedger::open(&temp.path().join("review.db"), owner, &[19u8; 32])
                .unwrap();
        let identity = PreviewIdentity {
            lease: Arc::clone(&lease),
            owner: owner.into(),
            sid: sid.into(),
            epoch,
        };
        let bridge = KernelEmailApprovalBridge::from_verified_ledger(
            identity,
            task_id,
            &mut dispatcher,
            ledger,
        )
        .unwrap();
        (temp, bridge, lease)
    }

    #[test]
    fn verified_kernel_trusted_callback_receipt_sqlcipher_audit_mock_send_e2e() {
        let (_temp, mut bridge, _) = fixture();
        let draft = bridge
            .draft("qa@example.invalid", "Sprint 2 QA", "Local text only")
            .unwrap();
        let p = bridge
            .propose_mock_send(&draft, "email-simulation-once", Utc::now())
            .unwrap();
        let receipt = bridge
            .review_from_native_desktop(p.proposal_id, Utc::now(), |visible| {
                assert_eq!(visible.fingerprint, p.fingerprint);
                assert_eq!(visible.risk, ocp_agent_action_review::Risk::R2);
                Ok(UserChoice::AllowOnce)
            })
            .unwrap()
            .unwrap();
        let result = bridge
            .simulate_send(p.proposal_id, &receipt, Utc::now())
            .unwrap();
        assert!(result.simulated);
        assert!(!result.external_delivery);
        assert_eq!(
            bridge
                .audit(p.proposal_id)
                .unwrap()
                .iter()
                .map(|a| a.event.as_str())
                .collect::<Vec<_>>(),
            ["proposed", "approved", "claimed", "succeeded"],
        );
        assert_eq!(
            bridge.simulate_send(p.proposal_id, &receipt, Utc::now()),
            Err(ReviewError::AlreadyUsed),
        );
    }

    #[test]
    fn logout_before_confirmation_denies_and_never_mints_receipt() {
        let (_temp, mut bridge, lease) = fixture();
        let draft = bridge
            .draft("qa@example.invalid", "No send", "Local only")
            .unwrap();
        let p = bridge
            .propose_mock_send(&draft, "revocation", Utc::now())
            .unwrap();
        lease.revoke_and_drain(Duration::from_secs(1)).unwrap();
        let mut called = false;
        assert!(bridge
            .review_from_native_desktop(p.proposal_id, Utc::now(), |_| {
                called = true;
                Ok(UserChoice::AllowOnce)
            })
            .is_err());
        assert!(!called);
    }

    #[test]
    fn cancel_task_from_trusted_native_callback_is_terminal_and_never_sends() {
        let (_temp, mut bridge, _) = fixture();
        let draft = bridge
            .draft(
                "qa@example.invalid",
                "Cancelled request",
                "No external delivery",
            )
            .unwrap();
        let proposal = bridge
            .propose_mock_send(&draft, "native-cancel-task-qa", Utc::now())
            .unwrap();
        let receipt = bridge
            .review_from_native_desktop(proposal.proposal_id, Utc::now(), |visible| {
                assert_eq!(visible.fingerprint, proposal.fingerprint);
                Ok(UserChoice::CancelTask)
            })
            .unwrap();
        assert!(receipt.is_none(), "Cancel Task may not mint AllowOnce");
        assert_eq!(
            bridge
                .flow
                .audit(proposal.proposal_id)
                .unwrap()
                .iter()
                .map(|item| item.event.as_str())
                .collect::<Vec<_>>(),
            ["proposed", "cancel-task"],
        );
        let retry = bridge.review_from_native_desktop(proposal.proposal_id, Utc::now(), |_| {
            Ok(UserChoice::AllowOnce)
        });
        assert!(retry.is_err(), "Cancelled action cannot be approved later");
        assert_eq!(
            bridge
                .flow
                .audit(proposal.proposal_id)
                .unwrap()
                .iter()
                .map(|item| item.event.as_str())
                .collect::<Vec<_>>(),
            ["proposed", "cancel-task"],
        );
    }

    #[test]
    fn lease_revoked_during_native_callback_blocks_sqlcipher_approval() {
        let (_temp, mut bridge, lease) = fixture();
        let draft = bridge
            .draft("qa@example.invalid", "Mid gesture logout", "Must not send")
            .unwrap();
        let proposal = bridge
            .propose_mock_send(&draft, "native-mid-callback-revoke", Utc::now())
            .unwrap();
        let result = bridge.review_from_native_desktop(proposal.proposal_id, Utc::now(), |_| {
            // Logout begins while native UI is on-screen. Even if a
            // callback reports AllowOnce, Kernel revalidates the lease.
            lease.revoke_now();
            Ok(UserChoice::AllowOnce)
        });
        assert_eq!(result, Err(ReviewError::Denied));
        assert_eq!(
            bridge
                .flow
                .audit(proposal.proposal_id)
                .unwrap()
                .iter()
                .map(|item| item.event.as_str())
                .collect::<Vec<_>>(),
            ["proposed"],
            "Revoked session must never persist an approval or claim",
        );
    }

    /// E2E verified Windows native peer -> Kernel receipt -> SQLCipher -> mock;
    /// the Node process is explicitly a TEST FIXTURE, not a human gesture.
    #[tokio::test(flavor = "current_thread")]
    async fn os_pinned_real_process_allows_synthetic_mock_once() {
        let (_temp, mut bridge, _lease) = fixture();
        let draft = bridge
            .draft("qa@example.invalid", "OS-pinned E2E", "Synthetic test only")
            .unwrap();
        let proposal = bridge
            .propose_mock_send(&draft, "os-pin-allow-once", Utc::now())
            .unwrap();
        let name = format!("ocp-native-review-{}", Uuid::new_v4().simple());
        let fixture_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../packages/ipc/tests/native_approval_client_fixture.cjs"
        );
        let child = std::process::Command::new("node")
            .args([fixture_path, &name, "allow-once"])
            .spawn()
            .unwrap();
        let pinned = TrustedBootstrapProcess::from_os_process(child.id()).unwrap();
        let receipt = bridge
            .review_via_pinned_desktop_main(proposal.proposal_id, &pinned, &name, Utc::now())
            .await
            .unwrap()
            .unwrap();
        assert!(child.wait_with_output().unwrap().status.success());
        let result = bridge
            .simulate_send(proposal.proposal_id, &receipt, Utc::now())
            .unwrap();
        assert!(result.simulated);
        assert!(!result.external_delivery);
        assert_eq!(
            bridge
                .audit(proposal.proposal_id)
                .unwrap()
                .iter()
                .map(|r| r.event.as_str())
                .collect::<Vec<_>>(),
            ["proposed", "approved", "claimed", "succeeded"]
        );
        assert_eq!(
            bridge.simulate_send(proposal.proposal_id, &receipt, Utc::now()),
            Err(ReviewError::AlreadyUsed)
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn native_process_revoke_during_dialog_never_creates_receipt() {
        let (_temp, mut bridge, lease) = fixture();
        let draft = bridge
            .draft("qa@example.invalid", "Logout race", "No effect")
            .unwrap();
        let p = bridge
            .propose_mock_send(&draft, "revoke-during-os-dialog", Utc::now())
            .unwrap();
        let name = format!("ocp-native-review-{}", Uuid::new_v4().simple());
        let fixture_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../packages/ipc/tests/native_approval_client_fixture.cjs"
        );
        let child = std::process::Command::new("node")
            .args([fixture_path, &name, "allow-once", "500"])
            .spawn()
            .unwrap();
        let pinned = TrustedBootstrapProcess::from_os_process(child.id()).unwrap();
        let revoked = Arc::clone(&lease);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(250));
            revoked.revoke_now();
        });
        assert!(bridge
            .review_via_pinned_desktop_main(p.proposal_id, &pinned, &name, Utc::now())
            .await
            .is_err());
        let _ = child.wait_with_output();
        assert_eq!(
            bridge
                .flow
                .audit(p.proposal_id)
                .unwrap()
                .iter()
                .map(|e| e.event.as_str())
                .collect::<Vec<_>>(),
            ["proposed"],
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn pinned_native_deny_persists_terminal_sqlcipher_without_effect() {
        let (_temp, mut bridge, _lease) = fixture();
        let draft = bridge
            .draft("qa@example.invalid", "Denied email", "Never deliver")
            .unwrap();
        let p = bridge
            .propose_mock_send(&draft, "native-os-deny", Utc::now())
            .unwrap();
        let pipe = format!("ocp-native-review-{}", Uuid::new_v4().simple());
        let client = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../packages/ipc/tests/native_approval_client_fixture.cjs"
        );
        let child = std::process::Command::new("node")
            .args([client, &pipe, "deny"])
            .spawn()
            .unwrap();
        let pinned = TrustedBootstrapProcess::from_os_process(child.id()).unwrap();
        let result = bridge
            .review_via_pinned_desktop_main(p.proposal_id, &pinned, &pipe, Utc::now())
            .await
            .unwrap();
        assert!(result.is_none(), "OS-denied proposals never mint receipts");
        assert!(child.wait_with_output().unwrap().status.success());
        assert_eq!(
            bridge
                .audit(p.proposal_id)
                .unwrap()
                .iter()
                .map(|x| x.event.as_str())
                .collect::<Vec<_>>(),
            ["proposed", "deny"]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn expired_mock_never_opens_native_consent_or_mints_receipt() {
        let (_temp, mut bridge, _lease) = fixture();
        let draft = bridge
            .draft("qa@example.invalid", "Expired", "No mail")
            .unwrap();
        let p = bridge
            .propose_mock_send(&draft, "expire-os", Utc::now())
            .unwrap();
        let pinned = TrustedBootstrapProcess::from_os_process(std::process::id()).unwrap();
        assert!(bridge
            .review_via_pinned_desktop_main(
                p.proposal_id,
                &pinned,
                &format!("ocp-native-review-{}", Uuid::new_v4().simple()),
                Utc::now() + chrono::Duration::minutes(4)
            )
            .await
            .is_err());
        assert_eq!(
            bridge
                .audit(p.proposal_id)
                .unwrap()
                .iter()
                .map(|a| a.event.as_str())
                .collect::<Vec<_>>(),
            ["proposed"]
        );
    }
}
