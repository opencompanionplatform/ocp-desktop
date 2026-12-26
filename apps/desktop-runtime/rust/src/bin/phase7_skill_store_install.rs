#![forbid(unsafe_code)]

#[allow(dead_code)]
#[path = "../cloud_package.rs"]
mod cloud_package;

use std::{fs, path::PathBuf};

fn arg(name: &str) -> Result<String, String> {
    let mut args = std::env::args().skip(1);
    while let Some(item) = args.next() {
        if item == name {
            return args
                .next()
                .ok_or_else(|| format!("{name} requires a value"));
        }
    }
    Err(format!("missing required argument {name}"))
}

fn main() -> Result<(), String> {
    let source = PathBuf::from(arg("--source")?);
    let root = PathBuf::from(arg("--root")?);
    let sha256 = arg("--sha256")?.to_ascii_lowercase();
    let signature_key_id = arg("--signature-key-id")?;
    let signature = arg("--signature")?;
    let trust_bundle_file = PathBuf::from(arg("--trust-bundle-file")?);
    let expected_package_id = arg("--package-id")?;
    let expected_version = arg("--version")?;

    let trust_bundle = fs::read_to_string(&trust_bundle_file)
        .map_err(|error| format!("cannot read marketplace trust bundle: {error}"))?;
    let (installed, trust) = cloud_package::install(
        &source,
        &root,
        &sha256,
        &signature_key_id,
        &signature,
        &trust_bundle,
    )?;
    if installed.id != expected_package_id
        || installed.version != expected_version
        || installed.package_type != "skill"
    {
        return Err(format!(
            "installed Store identity mismatch: expected {expected_package_id}@{expected_version} skill, got {}@{} {}",
            installed.id, installed.version, installed.package_type
        ));
    }

    let verified_target = root.join(&installed.id).join(&installed.version);
    if cloud_package::verify_installed_with_evidence(&verified_target)?.is_none() {
        return Err(
            "installed Store Skill did not classify as Cloud-managed verified bytes".into(),
        );
    }
    let skill_id = installed
        .id
        .strip_prefix("skill.")
        .ok_or_else(|| "installed package does not use skill.<skillId> identity".to_owned())?;
    let runtime_skill_root = root.join(".runtime").join(skill_id);
    if !runtime_skill_root.join("ocp.skill.json").is_file()
        || !runtime_skill_root.join("ocp.tool.json").is_file()
        || !runtime_skill_root.join("SKILL.md").is_file()
    {
        return Err("verified Store Skill Runtime projection is incomplete".into());
    }

    println!(
        "{}",
        serde_json::json!({
            "schema":"ocp.phase7-store-skill-install/1",
            "ok":true,
            "packageId":installed.id,
            "version":installed.version,
            "skillId":skill_id,
            "alreadyInstalled":installed.already_installed,
            "trust":{
                "mode":trust.mode,
                "sequence":trust.sequence,
                "publisherCount":trust.publisher_count,
                "revocationStale":trust.revocation_stale,
            },
            "runtimeSkillRoot":runtime_skill_root,
            "verifiedStoreManaged":true,
        })
    );
    Ok(())
}
