use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use ocp_release_core::{
    decode_signing_key, decode_verifying_key, parse_manifest, sign_manifest, verify_artifact,
    verify_manifest, UnsignedUpdateManifest,
};
use std::{env, fs, process::ExitCode};

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("sign") if args.len() == 4 => sign(&args[2], &args[3]),
        Some("verify") if args.len() == 6 => verify(&args[2], &args[3], &args[4], &args[5]),
        Some("verify-manifest") if args.len() == 3 => verify_manifest_only(&args[2]),
        Some("verify-handoff") if args.len() == 6 => {
            verify_handoff(&args[2], &args[3], &args[4], &args[5])
        }
        _ => Err("usage: ocp-update-manifest sign <unsigned.json> <signed.json> | verify-manifest <signed.json> | verify <signed.json> <artifact> <platform> <arch> | verify-handoff <unsigned.json> <signed.json> <arm64.zip> <x86_64.zip>".into()),
    }
}

fn sign(input: &str, output_path: &str) -> Result<(), String> {
    let encoded = env::var("OCP_UPDATE_SIGNING_KEY_B64")
        .map_err(|_| "OCP_UPDATE_SIGNING_KEY_B64 is not set".to_owned())?;
    let key = decode_signing_key(&encoded).map_err(|error| error.to_string())?;
    let unsigned: UnsignedUpdateManifest =
        serde_json::from_slice(&fs::read(input).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
    let key_id =
        env::var("OCP_UPDATE_SIGNING_KEY_ID").unwrap_or_else(|_| "ocp-update-dev-1".to_owned());
    let manifest = sign_manifest(unsigned, key_id, &key).map_err(|error| error.to_string())?;
    let output = serde_json::to_vec_pretty(&manifest).map_err(|error| error.to_string())?;
    fs::write(output_path, output).map_err(|error| error.to_string())?;
    println!("signed manifest written to {output_path}");
    println!(
        "publicKeyBase64={}",
        B64.encode(key.verifying_key().to_bytes())
    );
    Ok(())
}

// Signature-only verification is used when mirroring an already offline-signed
// update feed onto Cloudflare Pages. No private key or application ZIP is needed.
fn verify_manifest_only(manifest_path: &str) -> Result<(), String> {
    let manifest = parse_manifest(&fs::read(manifest_path).map_err(|error| error.to_string())?)
        .map_err(|error| error.to_string())?;
    let key_id = env::var("OCP_UPDATE_SIGNING_KEY_ID")
        .map_err(|_| "OCP_UPDATE_SIGNING_KEY_ID is not set".to_owned())?;
    let public_key = decode_verifying_key(
        &env::var("OCP_UPDATE_PUBLIC_KEY_B64")
            .map_err(|_| "OCP_UPDATE_PUBLIC_KEY_B64 is not set".to_owned())?,
    )
    .map_err(|error| error.to_string())?;
    verify_manifest(&manifest, &key_id, &public_key).map_err(|error| error.to_string())?;
    if manifest.channel != "preview" {
        return Err("Pages preview mirror refuses a non-preview manifest".to_owned());
    }
    if manifest.artifacts.len() != 2 {
        return Err("Pages preview mirror requires both architecture artifacts".to_owned());
    }
    println!("signed preview manifest verified for {}", manifest.version);
    Ok(())
}

fn verify(
    manifest_path: &str,
    artifact_path: &str,
    platform: &str,
    arch: &str,
) -> Result<(), String> {
    let manifest = parse_manifest(&fs::read(manifest_path).map_err(|error| error.to_string())?)
        .map_err(|error| error.to_string())?;
    if manifest.artifacts.len() != 1 {
        return Err("U1 release workflow requires exactly one artifact per manifest".to_owned());
    }
    let key_id = env::var("OCP_UPDATE_SIGNING_KEY_ID")
        .map_err(|_| "OCP_UPDATE_SIGNING_KEY_ID is not set".to_owned())?;
    let public_key = decode_verifying_key(
        &env::var("OCP_UPDATE_PUBLIC_KEY_B64")
            .map_err(|_| "OCP_UPDATE_PUBLIC_KEY_B64 is not set".to_owned())?,
    )
    .map_err(|error| error.to_string())?;
    verify_manifest(&manifest, &key_id, &public_key).map_err(|error| error.to_string())?;
    let artifact = &manifest.artifacts[0];
    if artifact.platform != platform || artifact.arch != arch {
        return Err(format!(
            "target mismatch: manifest={}/{}, requested={platform}/{arch}",
            artifact.platform, artifact.arch
        ));
    }
    let file_name = std::path::Path::new(artifact_path)
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| "artifact path has no UTF-8 filename".to_owned())?;
    let declared_name = artifact
        .url
        .rsplit('/')
        .next()
        .ok_or_else(|| "artifact URL has no filename".to_owned())?;
    if file_name != declared_name {
        return Err(format!(
            "artifact filename mismatch: manifest={declared_name}, file={file_name}"
        ));
    }
    verify_artifact(
        artifact,
        &fs::read(artifact_path).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    println!("signed metadata and artifact verified for {platform}/{arch}");
    Ok(())
}

// The GitHub publisher must never have the private signing seed. This verifies
// the offline-signed, two-architecture manifest against the exact unsigned
// payload prepared from accepted build artifacts and against both ZIP bytes.
fn verify_handoff(
    unsigned_path: &str,
    signed_path: &str,
    arm64_path: &str,
    x64_path: &str,
) -> Result<(), String> {
    let unsigned: UnsignedUpdateManifest =
        serde_json::from_slice(&fs::read(unsigned_path).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
    let manifest = parse_manifest(&fs::read(signed_path).map_err(|error| error.to_string())?)
        .map_err(|error| error.to_string())?;
    let unsigned_from_signature = UnsignedUpdateManifest {
        schema: manifest.schema.clone(),
        channel: manifest.channel.clone(),
        version: manifest.version.clone(),
        published_at: manifest.published_at.clone(),
        release_notes_url: manifest.release_notes_url.clone(),
        artifacts: manifest.artifacts.clone(),
    };
    if unsigned != unsigned_from_signature {
        return Err("offline-signed manifest does not match the accepted unsigned payload".into());
    }
    if manifest.artifacts.len() != 2 {
        return Err("offline handoff requires exactly ARM64 and x86_64 artifacts".into());
    }
    let key_id = env::var("OCP_UPDATE_SIGNING_KEY_ID")
        .map_err(|_| "OCP_UPDATE_SIGNING_KEY_ID is not set".to_owned())?;
    let public_key = decode_verifying_key(
        &env::var("OCP_UPDATE_PUBLIC_KEY_B64")
            .map_err(|_| "OCP_UPDATE_PUBLIC_KEY_B64 is not set".to_owned())?,
    )
    .map_err(|error| error.to_string())?;
    verify_manifest(&manifest, &key_id, &public_key).map_err(|error| error.to_string())?;
    for (arch, path) in [("arm64", arm64_path), ("x86_64", x64_path)] {
        let artifact = manifest
            .artifacts
            .iter()
            .find(|artifact| artifact.platform == "windows" && artifact.arch == arch)
            .ok_or_else(|| format!("offline handoff is missing windows/{arch}"))?;
        let name = std::path::Path::new(path)
            .file_name()
            .and_then(|part| part.to_str())
            .ok_or_else(|| format!("invalid artifact path for {arch}"))?;
        let expected_url = format!(
            "https://github.com/opencompanionplatform/ocp-releases/releases/download/v{}/{}",
            manifest.version, name
        );
        if artifact.url != expected_url {
            return Err(format!("artifact URL or filename mismatch for {arch}"));
        }
        verify_artifact(
            artifact,
            &fs::read(path).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
    }
    println!("offline signature, exact claims and ARM64/x86_64 ZIPs verified");
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ocp-update-manifest: {error}");
            ExitCode::FAILURE
        }
    }
}
