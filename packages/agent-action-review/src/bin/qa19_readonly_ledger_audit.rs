//! Nonpublishable QA19 forensic verifier. Existing SQLCipher ledger only.
//! Inputs are non-secret UUIDs; the caller MUST first independently verify
//! the disposable Cloud owner via Kernel HTTPS /v1/me. This tool itself
//! verifies Windows OS SID and ownership of an existing Windows Credential
//! Manager entry; it NEVER claims to do Cloud authentication.
#![forbid(unsafe_code)]

#[cfg(windows)]
fn main() {
    if let Err(error) = audit() {
        eprintln!("SPRINT2_QA19_FORENSIC=HOLD_{}", error);
        std::process::exit(1);
    }
}
#[cfg(not(windows))]
fn main() {
    eprintln!("SPRINT2_QA19_FORENSIC=HOLD_WINDOWS_ONLY");
    std::process::exit(1);
}

#[cfg(windows)]
fn audit() -> Result<(), &'static str> {
    use ocp_agent_action_review::{
        os_keystore::open_existing_read_only_for_verified_windows_principal, ReviewStatus,
    };
    use sha2::{Digest, Sha256};
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, Users};
    use uuid::Uuid;

    let mut args = std::env::args().skip(1);
    let (owner, proposal) = match args.next().as_deref() {
        Some("--stdin") => {
            if args.next().is_some() {
                return Err("ARGUMENTS");
            }
            use std::io::Read as _;
            let mut input = String::new();
            std::io::stdin()
                .take(512)
                .read_to_string(&mut input)
                .map_err(|_| "STDIN_DENIED")?;
            if input.len() > 256 {
                return Err("STDIN_OVERSIZED");
            }
            let data: serde_json::Value =
                serde_json::from_str(&input).map_err(|_| "STDIN_INVALID_JSON")?;
            let map = data.as_object().ok_or("STDIN_INVALID_OBJECT")?;
            if map.len() != 2 {
                return Err("STDIN_UNEXPECTED_KEYS");
            }
            (
                map.get("owner")
                    .and_then(|v| v.as_str())
                    .ok_or("STDIN_OWNER_MISSING")?
                    .to_owned(),
                map.get("proposal")
                    .and_then(|v| v.as_str())
                    .ok_or("STDIN_PROPOSAL_MISSING")?
                    .to_owned(),
            )
        }
        Some("--owner") => {
            let owner = args.next().ok_or("ARGUMENTS")?;
            if args.next().as_deref() != Some("--proposal") {
                return Err("ARGUMENTS");
            }
            let proposal = args.next().ok_or("ARGUMENTS")?;
            if args.next().is_some() {
                return Err("ARGUMENTS");
            }
            (owner, proposal)
        }
        _ => return Err("ARGUMENTS"),
    };
    let owner_id = Uuid::parse_str(&owner).map_err(|_| "INVALID_OWNER")?;
    let proposal_id = Uuid::parse_str(&proposal).map_err(|_| "INVALID_PROPOSAL")?;
    if owner_id.is_nil() || proposal_id.is_nil() {
        return Err("INVALID_UUID");
    }
    let mut system = System::new();
    let pid = Pid::from_u32(std::process::id());
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::everything(),
    );
    let current = system.process(pid).ok_or("PROCESS_NOT_VERIFIED")?;
    let sid = current.user_id().ok_or("OS_SID_UNAVAILABLE")?;
    let users = Users::new_with_refreshed_list();
    let user = users
        .iter()
        .find(|candidate| candidate.id() == sid)
        .ok_or("OS_USER_UNAVAILABLE")?;
    if !user.name().eq_ignore_ascii_case("OCP-QA") {
        return Err("DISPOSABLE_WINDOWS_ACCOUNT_REQUIRED");
    }
    let sid_text = sid.to_string();
    if !sid_text.starts_with("S-1-") {
        return Err("OS_SID_INVALID");
    }
    let owner_text = owner_id.to_string();
    let ledger = open_existing_read_only_for_verified_windows_principal(&owner_text, &sid_text)
        .map_err(|_| "SQLCIPHER_EXISTING_READONLY_DENIED")?;
    let snapshot = ledger
        .owner_scoped_proposal_snapshot(proposal_id)
        .map_err(|_| "PROPOSAL_NOT_OWNED_OR_NOT_FOUND")?;
    if snapshot["actor"]["owner"] != owner_text
        || snapshot["proposalId"] != proposal_id.to_string()
        || snapshot["capability"] != "email.send"
        || snapshot["action"] != "email.send"
        || snapshot["resource"] != "mailbox:mock-only"
        || snapshot["parameters"]["simulationOnly"] != true
        || snapshot["parameters"]["to"] != "qa@example.invalid"
    {
        return Err("PROPOSAL_NOT_QA_MOCK_ONLY");
    }
    let task = Uuid::parse_str(
        snapshot["actor"]["taskId"]
            .as_str()
            .ok_or("TASK_BINDING_MISSING")?,
    )
    .map_err(|_| "TASK_BINDING_INVALID")?;
    if task.is_nil() {
        return Err("TASK_BINDING_INVALID");
    }
    let status = ledger.status(proposal_id).map_err(|_| "STATUS_DENIED")?;
    let entries = ledger.audit(proposal_id).map_err(|_| "AUDIT_DENIED")?;
    let sequence: Vec<&str> = entries.iter().map(|e| e.event.as_str()).collect();
    let expected = match status {
        ReviewStatus::Pending => vec!["proposed"],
        ReviewStatus::Approved => vec!["proposed", "approved"],
        ReviewStatus::Claimed => vec!["proposed", "approved", "claimed"],
        ReviewStatus::Succeeded => vec!["proposed", "approved", "claimed", "succeeded"],
        ReviewStatus::OutcomeUnknown => vec!["proposed", "approved", "claimed", "outcome-unknown"],
        ReviewStatus::Denied => {
            if sequence == ["proposed", "cancel-task"] {
                vec!["proposed", "cancel-task"]
            } else {
                vec!["proposed", "deny"]
            }
        }
    };
    if sequence != expected {
        return Err("SQLCIPHER_AUDIT_SEQUENCE_MISMATCH");
    }
    let claims = entries.iter().filter(|e| e.event == "claimed").count();
    let effects = entries
        .iter()
        .filter(|e| e.event == "succeeded" || e.event == "outcome-unknown")
        .count();
    if claims > 1 || effects > 1 {
        return Err("DUPLICATE_CLAIM_OR_EFFECT");
    }
    let correlation =
        Sha256::digest(format!("ocp.sprint2.qa19.binding/1|{task}|{proposal_id}").as_bytes());
    // Event sequence and monotonically increasing OS DB sequence IDs are
    // sufficient for a comparison; never serialize result_reference,
    // owner UUID, task ID, email content, or any native consent receipt.
    let audit_projection = entries
        .iter()
        .map(|e| format!("{}:{}", e.seq, e.event))
        .collect::<Vec<_>>()
        .join("|");
    let audit_digest = Sha256::digest(audit_projection.as_bytes());
    println!("SPRINT2_QA19_FORENSIC=PASS_EXISTING_READ_ONLY");
    println!("SPRINT2_QA19_BINDING_SHA256={correlation:x}");
    println!("SPRINT2_QA19_AUDIT_DIGEST_SHA256={audit_digest:x}");
    println!("SPRINT2_QA19_AUDIT_EVENTS={}", entries.len());
    println!("SPRINT2_QA19_CLAIM_COUNT={claims}");
    println!("SPRINT2_QA19_EFFECT_COUNT={effects}");
    println!(
        "SPRINT2_QA19_MOCK_OUTCOME={}",
        if status == ReviewStatus::Succeeded {
            "SUCCEEDED_MOCK_ONLY"
        } else {
            "OTHER_INERT_OR_UNCERTAIN"
        }
    );
    println!("SPRINT2_QA19_CLOUD_OWNER=CALLER_MUST_VERIFY_SEPARATELY");
    println!("SPRINT2_QA19_EXTERNAL_DELIVERY=FALSE");
    println!("SPRINT2_QA19_PRODUCTION_EXIT=OPEN");
    Ok(())
}
