use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use ed25519_dalek::SigningKey;
use ocp_package_builder::{build, AssetInput, BuildRequest, PackageIdentity, PackageType};
use ocp_package_loader::{load, PackageType as LoadedPackageType, TrustStore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    env, fs,
    io::{Cursor, Read, Seek},
    path::Path,
};
use zip::ZipArchive;

const SKILL_REQUEST_SCHEMA: &str = "ocp.creator-skill-sign/1";
const SKILL_RESULT_SCHEMA: &str = "ocp.creator-skill-sign-result/1";
const MAX_SKILL_FILES: usize = 64;
const MAX_SKILL_FILE_BYTES: usize = 512 * 1024;
const MAX_SKILL_TOTAL_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Deserialize)]
struct InputManifest {
    #[serde(rename = "manifestVersion")]
    manifest_version: String,
    id: String,
    #[serde(rename = "type")]
    package_type: String,
    version: String,
    publisher: Publisher,
    license: String,
    entry: String,
    assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
struct Publisher {
    id: String,
    #[serde(rename = "keyId")]
    key_id: String,
}

#[derive(Debug, Deserialize)]
struct Asset {
    path: String,
    sha256: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SkillSignRequest {
    schema: String,
    skill_id: String,
    version: String,
    license: String,
    files: Vec<SkillSignFile>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SkillSignFile {
    path: String,
    bytes_base64: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SkillSignResult<'a> {
    schema: &'static str,
    package_id: &'a str,
    skill_id: &'a str,
    version: &'a str,
    publisher_id: &'a str,
    key_id: &'a str,
    sha256: String,
    bytes: usize,
    verified: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct LocalSecurityReport<'a> {
    schema: &'static str,
    skill_id: &'a str,
    gate: &'static str,
    local_only: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct LocalStoreMetadata<'a> {
    schema: &'static str,
    skill_id: &'a str,
    version: &'a str,
    channel: &'static str,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn read_zip_member<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    for index in 0..archive.len() {
        let mut file = archive.by_index(index)?;
        if file.name()?.replace('\\', "/") == name.replace('\\', "/") {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            return Ok(bytes);
        }
    }
    Err(format!("ZIP member is unavailable: {name}").into())
}

fn decode_key(value: &str) -> Result<SigningKey, String> {
    let value = value.strip_prefix("hex:").unwrap_or(value);
    let bytes = hex_decode(value)?;
    if bytes.len() != 32 {
        return Err("signing key must be exactly 32 bytes".into());
    }
    let mut fixed = [0u8; 32];
    fixed.copy_from_slice(&bytes);
    Ok(SigningKey::from_bytes(&fixed))
}

fn hex_decode(value: &str) -> Result<Vec<u8>, String> {
    if !value.len().is_multiple_of(2) {
        return Err("hex value must have an even length".into());
    }
    (0..value.len())
        .step_by(2)
        .map(|index| {
            u8::from_str_radix(&value[index..index + 2], 16).map_err(|_| "invalid hex".to_owned())
        })
        .collect()
}

fn package_type(value: &str) -> Result<PackageType, String> {
    match value {
        "character" => Ok(PackageType::Character),
        "plugin" => Ok(PackageType::Plugin),
        "voice" => Ok(PackageType::Voice),
        "effect-pack" => Ok(PackageType::EffectPack),
        "skill" => Ok(PackageType::Skill),
        _ => Err(format!("unsupported package type: {value}")),
    }
}

fn safe_skill_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && !value.starts_with('-')
        && !value.ends_with('-')
        && !value.contains("--")
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn safe_skill_file_path(value: &str) -> bool {
    value.starts_with("skill/")
        && value.len() > "skill/".len()
        && !value.contains('\\')
        && !value.starts_with('/')
        && value
            .split('/')
            .all(|component| !component.is_empty() && component != "." && component != "..")
}

fn verify_signed_package(
    signed: &[u8],
    package_id: &str,
    skill_id: &str,
    version: &str,
    publisher_id: &str,
    key_id: &str,
    key: &SigningKey,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut trust = TrustStore::new();
    trust.add_publisher_key(
        key_id.to_owned(),
        publisher_id.to_owned(),
        key.verifying_key(),
    );
    let loaded = load(signed, &trust)?;
    if loaded.manifest.id != package_id
        || loaded.manifest.version != version
        || loaded.manifest.publisher.id != publisher_id
        || loaded.manifest.publisher.key_id != key_id
        || !matches!(loaded.manifest.package_type, LoadedPackageType::Skill)
        || loaded.manifest.entry != "assets/skill/SKILL.md"
    {
        return Err("signed Skill package identity verification failed".into());
    }
    let policy = loaded
        .manifest
        .assets
        .iter()
        .find(|asset| asset.path == "assets/skill/ocp.skill.json")
        .ok_or("signed Skill package is missing capability policy")?;
    if policy.path.is_empty() || skill_id.is_empty() {
        return Err("signed Skill package policy identity is invalid".into());
    }
    Ok(())
}

fn build_signed_skill_request(
    request: SkillSignRequest,
    publisher_id: &str,
    key_id: &str,
    key: &SigningKey,
) -> Result<(Vec<u8>, String, String), Box<dyn std::error::Error>> {
    if request.schema != SKILL_REQUEST_SCHEMA {
        return Err("unsupported Skill sign request schema".into());
    }
    if !safe_skill_id(&request.skill_id) {
        return Err("Skill sign request has invalid skillId".into());
    }
    if request.version.is_empty() || request.version.len() > 80 {
        return Err("Skill sign request has invalid version".into());
    }
    if request.files.is_empty() || request.files.len() > MAX_SKILL_FILES {
        return Err("Skill sign request file count is invalid".into());
    }

    let mut seen = BTreeSet::new();
    let mut total_bytes = 0usize;
    let mut assets = Vec::with_capacity(request.files.len() + 2);
    for file in request.files {
        if !safe_skill_file_path(&file.path) || !seen.insert(file.path.clone()) {
            return Err(format!("unsafe or duplicate Skill file path: {}", file.path).into());
        }
        let bytes = B64.decode(file.bytes_base64.as_bytes())?;
        if bytes.len() > MAX_SKILL_FILE_BYTES {
            return Err(format!("Skill file exceeds size limit: {}", file.path).into());
        }
        total_bytes = total_bytes
            .checked_add(bytes.len())
            .ok_or("Skill file size overflow")?;
        if total_bytes > MAX_SKILL_TOTAL_BYTES {
            return Err("Skill sign request exceeds total size limit".into());
        }
        if file.path == "skill/ocp.skill.json" {
            let policy: serde_json::Value = serde_json::from_slice(&bytes)?;
            if policy.get("skillId").and_then(serde_json::Value::as_str)
                != Some(request.skill_id.as_str())
            {
                return Err("Skill capability policy identity does not match sign request".into());
            }
        }
        assets.push(AssetInput {
            path: format!("assets/{}", file.path),
            bytes,
        });
    }
    for required in ["skill/SKILL.md", "skill/ocp.skill.json"] {
        if !seen.contains(required) {
            return Err(format!("Skill sign request is missing required file: {required}").into());
        }
    }

    let security_report = serde_json::to_vec(&LocalSecurityReport {
        schema: "ocp.skill-security/1",
        skill_id: &request.skill_id,
        gate: "creator-local-preflight",
        local_only: true,
    })?;
    let store_metadata = serde_json::to_vec(&LocalStoreMetadata {
        schema: "ocp.store-skill/1",
        skill_id: &request.skill_id,
        version: &request.version,
        channel: "creator-local",
    })?;
    assets.push(AssetInput {
        path: "assets/SECURITY_REPORT.json".into(),
        bytes: security_report,
    });
    assets.push(AssetInput {
        path: "assets/STORE_METADATA.json".into(),
        bytes: store_metadata,
    });

    let package_id = format!("skill.{}", request.skill_id);
    let license = if request.license.trim().is_empty() {
        "NOASSERTION".to_owned()
    } else {
        request.license.trim().to_owned()
    };
    let asset_paths = assets
        .iter()
        .map(|asset| asset.path.clone())
        .collect::<Vec<_>>();
    let signed = build(
        &BuildRequest {
            identity: PackageIdentity {
                id: package_id.clone(),
                package_type: PackageType::Skill,
                version: request.version.clone(),
                publisher_id: publisher_id.to_owned(),
                key_id: key_id.to_owned(),
                license,
                entry: "assets/skill/SKILL.md".into(),
            },
            asset_paths,
            assets,
        },
        key,
    )?;
    verify_signed_package(
        &signed,
        &package_id,
        &request.skill_id,
        &request.version,
        publisher_id,
        key_id,
        key,
    )?;
    Ok((signed, package_id, request.version))
}

fn sign_existing_package(
    input_path: &Path,
    output_path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let input = fs::read(input_path)?;
    let mut archive = ZipArchive::new(Cursor::new(&input))?;
    let manifest_bytes = read_zip_member(&mut archive, "manifest.json")?;
    let manifest: InputManifest = serde_json::from_slice(&manifest_bytes)?;
    if manifest.manifest_version != "0.1" {
        return Err("unsupported manifest version".into());
    }
    let key = decode_key(&env::var("OCP_SIGNING_KEY_HEX")?)?;
    let key_id =
        env::var("OCP_SIGNING_KEY_ID").unwrap_or_else(|_| manifest.publisher.key_id.clone());
    let publisher_id =
        env::var("OCP_SIGNING_PUBLISHER_ID").unwrap_or_else(|_| manifest.publisher.id.clone());
    let mut assets = Vec::with_capacity(manifest.assets.len());
    for declared in &manifest.assets {
        let bytes = read_zip_member(&mut archive, &declared.path)?;
        let digest = hex(&Sha256::digest(&bytes));
        if digest != declared.sha256 {
            return Err(format!("asset digest mismatch: {}", declared.path).into());
        }
        assets.push(AssetInput {
            path: declared.path.clone(),
            bytes,
        });
    }
    let expected_id = manifest.id.clone();
    let expected_version = manifest.version.clone();
    let expected_package_type = manifest.package_type.clone();
    let request = BuildRequest {
        identity: PackageIdentity {
            id: manifest.id,
            package_type: package_type(&manifest.package_type)?,
            version: manifest.version,
            publisher_id: publisher_id.clone(),
            key_id: key_id.clone(),
            license: manifest.license,
            entry: manifest.entry,
        },
        asset_paths: assets.iter().map(|asset| asset.path.clone()).collect(),
        assets,
    };
    let signed = build(&request, &key)?;
    let mut trust = TrustStore::new();
    trust.add_publisher_key(key_id.clone(), publisher_id.clone(), key.verifying_key());
    let verified = load(&signed, &trust)?;
    if verified.manifest.id != expected_id
        || verified.manifest.version != expected_version
        || verified.manifest.publisher.id != publisher_id
        || verified.manifest.publisher.key_id != key_id
        || match expected_package_type.as_str() {
            "character" => !matches!(verified.manifest.package_type, LoadedPackageType::Character),
            "plugin" => !matches!(verified.manifest.package_type, LoadedPackageType::Plugin),
            "voice" => !matches!(verified.manifest.package_type, LoadedPackageType::Voice),
            "effect-pack" => !matches!(
                verified.manifest.package_type,
                LoadedPackageType::EffectPack
            ),
            "skill" => !matches!(verified.manifest.package_type, LoadedPackageType::Skill),
            _ => true,
        }
    {
        return Err("signed package local verification failed".into());
    }
    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(output_path, signed)?;
    println!("signed package: {}", output_path.display());
    Ok(())
}

fn sign_skill_request(
    input_path: &Path,
    output_path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let request: SkillSignRequest = serde_json::from_slice(&fs::read(input_path)?)?;
    let skill_id = request.skill_id.clone();
    let publisher_id = env::var("OCP_SIGNING_PUBLISHER_ID")?;
    let key_id = env::var("OCP_SIGNING_KEY_ID")?;
    let key = decode_key(&env::var("OCP_SIGNING_KEY_HEX")?)?;
    let (signed, package_id, version) =
        build_signed_skill_request(request, &publisher_id, &key_id, &key)?;
    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(output_path, &signed)?;
    println!(
        "{}",
        serde_json::to_string(&SkillSignResult {
            schema: SKILL_RESULT_SCHEMA,
            package_id: &package_id,
            skill_id: &skill_id,
            version: &version,
            publisher_id: &publisher_id,
            key_id: &key_id,
            sha256: hex(&Sha256::digest(&signed)),
            bytes: signed.len(),
            verified: true,
        })?
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = env::args().collect::<Vec<_>>();
    match args.as_slice() {
        [_, flag, input, output] if flag == "--sign-skill-request" => {
            sign_skill_request(Path::new(input), Path::new(output))
        }
        [_, input, output] => sign_existing_package(Path::new(input), Path::new(output)),
        _ => Err("usage: ocp-package-signer <unsigned.ocp> <signed.ocp> | --sign-skill-request <request.json> <signed.ocp>".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> SkillSignRequest {
        SkillSignRequest {
            schema: SKILL_REQUEST_SCHEMA.into(),
            skill_id: "demo-skill".into(),
            version: "1.2.3".into(),
            license: "Apache-2.0".into(),
            files: vec![
                SkillSignFile {
                    path: "skill/SKILL.md".into(),
                    bytes_base64: B64.encode(b"---\nname: demo-skill\ndescription: demo\n---\nDo the thing.\n"),
                },
                SkillSignFile {
                    path: "skill/ocp.skill.json".into(),
                    bytes_base64: B64.encode(br#"{"schema":"ocp.skill/1","skillId":"demo-skill","execution":{"backend":"prompt-only"}}"#),
                },
            ],
        }
    }

    #[test]
    fn skill_sign_request_is_deterministic_and_loader_verified() {
        let key = SigningKey::from_bytes(&[9; 32]);
        let (first, package_id, version) = build_signed_skill_request(
            request(),
            "creator.example",
            "ed25519:creator-example",
            &key,
        )
        .unwrap();
        let (second, _, _) = build_signed_skill_request(
            request(),
            "creator.example",
            "ed25519:creator-example",
            &key,
        )
        .unwrap();
        assert_eq!(first, second);
        assert_eq!(package_id, "skill.demo-skill");
        assert_eq!(version, "1.2.3");
    }

    #[test]
    fn legacy_studio_sign_path_rebuilds_and_loader_verifies_output() {
        let temp = tempfile::tempdir().unwrap();
        let input_path = temp.path().join("candidate.ocp");
        let output_path = temp.path().join("signed.ocp");
        let candidate_key = SigningKey::from_bytes(&[3; 32]);
        let assets = vec![AssetInput {
            path: "assets/readme.txt".into(),
            bytes: b"candidate".to_vec(),
        }];
        let candidate = build(
            &BuildRequest {
                identity: PackageIdentity {
                    id: "plugin.signer-smoke".into(),
                    package_type: PackageType::Plugin,
                    version: "1.0.0".into(),
                    publisher_id: "candidate.publisher".into(),
                    key_id: "ed25519:candidate".into(),
                    license: "Apache-2.0".into(),
                    entry: "assets/readme.txt".into(),
                },
                asset_paths: vec!["assets/readme.txt".into()],
                assets,
            },
            &candidate_key,
        )
        .unwrap();
        fs::write(&input_path, candidate).unwrap();

        let signing_key = SigningKey::from_bytes(&[17; 32]);
        let previous_seed = env::var_os("OCP_SIGNING_KEY_HEX");
        let previous_key_id = env::var_os("OCP_SIGNING_KEY_ID");
        let previous_publisher = env::var_os("OCP_SIGNING_PUBLISHER_ID");
        env::set_var("OCP_SIGNING_KEY_HEX", hex(&[17u8; 32]));
        env::set_var("OCP_SIGNING_KEY_ID", "ed25519:creator-smoke");
        env::set_var("OCP_SIGNING_PUBLISHER_ID", "creator.smoke");
        let result = sign_existing_package(&input_path, &output_path);
        match previous_seed {
            Some(value) => env::set_var("OCP_SIGNING_KEY_HEX", value),
            None => env::remove_var("OCP_SIGNING_KEY_HEX"),
        }
        match previous_key_id {
            Some(value) => env::set_var("OCP_SIGNING_KEY_ID", value),
            None => env::remove_var("OCP_SIGNING_KEY_ID"),
        }
        match previous_publisher {
            Some(value) => env::set_var("OCP_SIGNING_PUBLISHER_ID", value),
            None => env::remove_var("OCP_SIGNING_PUBLISHER_ID"),
        }
        result.unwrap();

        let signed = fs::read(output_path).unwrap();
        let mut trust = TrustStore::new();
        trust.add_publisher_key(
            "ed25519:creator-smoke".into(),
            "creator.smoke".into(),
            signing_key.verifying_key(),
        );
        let loaded = load(&signed, &trust).unwrap();
        assert_eq!(loaded.manifest.id, "plugin.signer-smoke");
        assert_eq!(loaded.manifest.publisher.id, "creator.smoke");
        assert_eq!(loaded.manifest.publisher.key_id, "ed25519:creator-smoke");
    }

    #[test]
    fn skill_sign_request_rejects_traversal_and_missing_policy() {
        let key = SigningKey::from_bytes(&[9; 32]);
        let mut unsafe_request = request();
        unsafe_request.files[0].path = "skill/../escape".into();
        assert!(build_signed_skill_request(
            unsafe_request,
            "creator.example",
            "ed25519:creator-example",
            &key,
        )
        .is_err());

        let mut missing = request();
        missing
            .files
            .retain(|file| file.path != "skill/ocp.skill.json");
        assert!(build_signed_skill_request(
            missing,
            "creator.example",
            "ed25519:creator-example",
            &key,
        )
        .is_err());
    }
}
