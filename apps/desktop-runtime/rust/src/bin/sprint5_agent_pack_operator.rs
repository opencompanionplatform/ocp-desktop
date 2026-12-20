#![forbid(unsafe_code)]
// Explicit QA/operator-only native Agent Pack boundary.
// This binary is NOT called from untrusted Store metadata or renderer IPC.
// It uses the same pinned marketplace trust policy as the Store Skill installer.
#[allow(dead_code)]
#[path = "../cloud_package.rs"]
mod cloud_package;

use ocp_agent_pack::{
    catalog::AgentPackCatalog,
    owner_lock::try_lock_pack_root,
    signed_install::{
        install_signed_pack_disabled, restore_all_signed_packs_disabled,
        uninstall_signed_pack_disabled,
    },
    update::{recover_all_interrupted_updates, update_signed_pack_without_expansion},
};
use std::{collections::BTreeSet, fs, path::PathBuf};

fn arg(name: &str) -> Result<String, String> {
    let mut args = std::env::args().skip(1);
    while let Some(item) = args.next() {
        if item == name {
            return args.next().ok_or_else(|| format!("{name} missing value"));
        }
    }
    Err(format!("{name} required"))
}

fn execute() -> Result<(), String> {
    let operation = arg("--operation")?;
    if !["install", "update", "restore", "uninstall"].contains(&operation.as_str()) {
        return Err("unsupported operation".into());
    }
    let root = PathBuf::from(arg("--root")?);
    let root_metadata = fs::symlink_metadata(&root).map_err(|_| "root unavailable")?;
    if !root_metadata.is_dir() || root_metadata.file_type().is_symlink() {
        return Err("unsafe root".into());
    }
    // Trust persistence is outside the Pack inventory; never mix the
    // marketplace revocation database with installed signed Pack assets.
    let trust_state_root = PathBuf::from(arg("--trust-state-root")?);
    let trust_meta =
        fs::symlink_metadata(&trust_state_root).map_err(|_| "trust state root unavailable")?;
    if !trust_meta.is_dir() || trust_meta.file_type().is_symlink() {
        return Err("unsafe trust state root".into());
    }
    let canonical_root = fs::canonicalize(&root).map_err(|_| "root unavailable")?;
    let canonical_trust =
        fs::canonicalize(&trust_state_root).map_err(|_| "trust state root unavailable")?;
    if canonical_trust != canonical_root.parent().ok_or("invalid Pack root")? {
        return Err("trust state must be the parent of the Pack inventory".into());
    }
    // Use the same advisory lock as the feature-gated GDExtension.
    let _owner_lock =
        try_lock_pack_root(&root).map_err(|_| "another Agent Pack operation is active")?;
    let bundle =
        fs::read_to_string(arg("--trust-bundle-file")?).map_err(|_| "trust bundle unavailable")?;
    let (trust, evidence) = cloud_package::trust(&trust_state_root, &bundle)?;
    let mut catalog = AgentPackCatalog::default();
    let connected = BTreeSet::new();
    // Complete or safely roll back any previously interrupted update before
    // exposing the signed inventory to an Owner operator.
    recover_all_interrupted_updates(&root, &trust, &connected)
        .map_err(|error| format!("recovery blocked: {error:?}"))?;

    match operation.as_str() {
        "install" => {
            let bytes = fs::read(arg("--source")?).map_err(|_| "package unavailable")?;
            let installed =
                install_signed_pack_disabled(&mut catalog, &bytes, &trust, &root, &connected)
                    .map_err(|error| format!("signed install rejected: {error:?}"))?;
            println!(
                "{}",
                serde_json::json!({
                    "schema": "ocp.agent-pack-operator/1",
                    "operation": "install",
                    "installed": true,
                    "executionEnabled": false,
                    "routingEnabled": false,
                    "publisherId": installed.publisher_id,
                    "packId": installed.review.pack_id,
                    "trustMode": evidence.mode
                })
            );
        }
        "update" => {
            let pack_id = arg("--pack-id")?;
            let bytes = fs::read(arg("--source")?).map_err(|_| "package unavailable")?;
            restore_all_signed_packs_disabled(&mut catalog, &root, &trust, &connected)
                .map_err(|error| format!("signed restore rejected: {error:?}"))?;
            let review = update_signed_pack_without_expansion(
                &mut catalog,
                &root,
                &pack_id,
                &bytes,
                &trust,
                &connected,
            )
            .map_err(|error| format!("signed update rejected: {error:?}"))?;
            println!(
                "{}",
                serde_json::json!({
                    "schema": "ocp.agent-pack-operator/1",
                    "operation": "update",
                    "packId": review.pack_id,
                    "executionEnabled": false,
                    "routingEnabled": false,
                    "trustMode": evidence.mode
                })
            );
        }
        "restore" => {
            let restored =
                restore_all_signed_packs_disabled(&mut catalog, &root, &trust, &connected)
                    .map_err(|error| format!("signed restore rejected: {error:?}"))?;
            println!(
                "{}",
                serde_json::json!({
                    "schema": "ocp.agent-pack-operator/1",
                    "operation": "restore",
                    "restoredPackIds": restored,
                    "executionEnabled": false,
                    "routingEnabled": false,
                    "trustMode": evidence.mode
                })
            );
        }
        "uninstall" => {
            let pack_id = arg("--pack-id")?;
            restore_all_signed_packs_disabled(&mut catalog, &root, &trust, &connected)
                .map_err(|error| format!("signed restore rejected: {error:?}"))?;
            let result = uninstall_signed_pack_disabled(&mut catalog, &root, &pack_id, &trust)
                .map_err(|error| format!("signed uninstall rejected: {error:?}"))?;
            println!(
                "{}",
                serde_json::json!({
                    "schema": "ocp.agent-pack-operator/1",
                    "operation": "uninstall",
                    "packId": pack_id,
                    "removed": result.removed,
                    "cleanupPending": result.cleanup_pending,
                    "trustMode": evidence.mode
                })
            );
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn main() {
    if let Err(error) = execute() {
        eprintln!("Agent Pack operation denied: {error}");
        std::process::exit(1);
    }
}
