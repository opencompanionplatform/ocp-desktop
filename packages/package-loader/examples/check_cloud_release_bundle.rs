use ocp_package_loader::marketplace_trust::verify_pinned_release;
use std::{
    env, fs,
    time::{SystemTime, UNIX_EPOCH},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() != 4 {
        return Err("usage: check_cloud_release_bundle <pinned-root.json> <signed-bundle.json> <minimum-sequence>".into());
    }
    let pin = fs::read_to_string(&args[1])?;
    let bundle = fs::read_to_string(&args[2])?;
    let floor: u64 = args[3].parse()?;
    let now: i64 = SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_secs()
        .try_into()?;
    let (verified, _) = verify_pinned_release(&bundle, &pin, now, false, Some(floor))
        .map_err(|code| format!("cloud release trust rejected: {code}"))?;
    println!(
        "CLOUD_NATIVE_BUNDLE_VERIFY=PASS; sequence={}; publishers={}; stale={}",
        verified.sequence, verified.publisher_count, verified.revocation_stale
    );
    Ok(())
}
