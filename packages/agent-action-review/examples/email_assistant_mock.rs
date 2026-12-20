//! Deterministic synthetic Email Assistant exercise. No external effects.
//! Run: cargo run -p ocp-agent-action-review --example email_assistant_mock --quiet
use chrono::Utc;
use ocp_agent_action_review::{
    durable::EncryptedActionLedger,
    email_assistant::{EmailAssistantMockFlow, LocalEmailDraft},
    ActionSource, Risk, TrustedActor, UserChoice,
};
use serde_json::json;
use uuid::Uuid;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let mut key = [0u8; 32];
    getrandom::getrandom(&mut key).map_err(|_| std::io::Error::other("OS entropy unavailable"))?;
    let owner = "synthetic-qa-owner";
    let ledger = EncryptedActionLedger::open(&dir.path().join("synthetic-review.db"), owner, &key)?;
    let actor = TrustedActor::from_verified_kernel(
        owner,
        Uuid::new_v4(),
        Some("email-assistant-reference"),
        ActionSource::Agent,
    )?;
    let draft = LocalEmailDraft::compose(
        "test@example.invalid",
        "OCP Sprint 2 — Synthetic Draft",
        "This is a local test draft only. No message is delivered.",
    )?;
    let mut flow = EmailAssistantMockFlow::new(ledger);
    let now = Utc::now();
    let proposal = flow.propose_mock_send(&actor, &draft, "synthetic-mock-once", now)?;
    let receipt = flow
        .review_with_native_desktop_confirmation(&actor, proposal.proposal_id, now, |visible| {
            if visible.risk != Risk::R2 || visible.fingerprint != proposal.fingerprint {
                return Err(ocp_agent_action_review::ReviewError::Denied);
            }
            // TEST FIXTURE: the native desktop/user gesture is SIMULATED.
            Ok(UserChoice::AllowOnce)
        })?
        .ok_or("synthetic approval was denied")?;
    let result = flow.simulate_send(&actor, proposal.proposal_id, &receipt, now)?;
    let audit = flow.audit(proposal.proposal_id)?;
    let steps: Vec<_> = audit.iter().map(|item| item.event.as_str()).collect();
    if steps != ["proposed", "approved", "claimed", "succeeded"] {
        return Err("unexpected audit trail".into());
    }
    if result.external_delivery || !result.simulated {
        return Err("unsafe simulated send result".into());
    }
    let evidence = json!({
        "schema": "ocp.sprint2.email-mock-proof/1",
        "verificationMode": "synthetic-native-callback-not-physical",
        "draft": {
            "recipient": draft.to,
            "subject": draft.subject,
            "preview": draft.local_preview(),
            "externalDelivery": false,
        },
        "proposal": proposal,
        "kernelMintedReceipt": receipt,
        "result": result,
        "encryptedAudit": audit,
        "realExecutorEnabled": false,
    });
    println!("{}", serde_json::to_string_pretty(&evidence)?);
    Ok(())
}
