//! Runtime-owned immutable Store archive and verified filesystem projection.
#![forbid(unsafe_code)]

#[cfg(all(feature = "local-beta-trust", feature = "staging-marketplace-trust"))]
compile_error!("local-beta-trust and staging-marketplace-trust are mutually exclusive");
#[cfg(all(feature = "local-beta-trust", feature = "store-basic-trust"))]
compile_error!("local-beta-trust and store-basic-trust are mutually exclusive");
use ed25519_dalek::VerifyingKey;
use ocp_local_packages::{Installer, RevocationStatus};
use ocp_package_loader::{load, LoadedPackage, PackageType, TrustStore};
use ocp_skill_capability::CapabilityManifest;
use ocp_skill_loader::load_metadata;
use rusqlite::OptionalExtension;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Cursor, Read},
    path::Path,
    time::Instant,
};

pub struct Installed {
    pub id: String,
    pub version: String,
    pub package_type: &'static str,
    pub already_installed: bool,
}

pub struct TrustEvidence {
    pub mode: &'static str,
    pub sequence: u64,
    pub publisher_count: usize,
    pub revocation_stale: bool,
}

fn storage(error: impl std::fmt::Display) -> String {
    format!("Verified package storage: {error}")
}

#[cfg(not(feature = "local-beta-trust"))]
fn marketplace_bundle_path(root: &Path) -> std::path::PathBuf {
    root.join(".cloud-verified/trust/marketplace-bundle.json")
}

#[cfg(not(feature = "local-beta-trust"))]
fn persist_marketplace_bundle(root: &Path, bundle_json: &str) -> Result<(), String> {
    let path = marketplace_bundle_path(root);
    fs::create_dir_all(path.parent().ok_or("Invalid trust bundle path")?).map_err(storage)?;
    let temporary = path.with_extension("json.tmp");
    fs::write(&temporary, bundle_json.as_bytes()).map_err(storage)?;
    if path.exists() {
        fs::remove_file(&path).map_err(storage)?;
    }
    fs::rename(&temporary, &path).map_err(storage)?;
    Ok(())
}

#[cfg(not(feature = "local-beta-trust"))]
fn cached_marketplace_bundle(root: &Path) -> Result<String, String> {
    fs::read_to_string(marketplace_bundle_path(root))
        .map_err(|_| "Marketplace trust bundle is not cached for this installation".to_owned())
}

fn persist_revocation_sequence(root: &Path, root_id: &str, sequence: u64) -> Result<(), String> {
    fs::create_dir_all(root.join(".cloud-verified")).map_err(storage)?;
    let db =
        rusqlite::Connection::open(root.join(".cloud-verified/trust.sqlite")).map_err(storage)?;
    db.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(storage)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS revocation_sequence (root TEXT PRIMARY KEY, sequence INTEGER NOT NULL)")
        .map_err(storage)?;
    let sequence = i64::try_from(sequence).map_err(storage)?;
    let changed = db
        .execute(
            "INSERT INTO revocation_sequence(root,sequence) VALUES (?1,?2) ON CONFLICT(root) DO UPDATE SET sequence=excluded.sequence WHERE revocation_sequence.sequence<=excluded.sequence",
            rusqlite::params![root_id, sequence],
        )
        .map_err(storage)?;
    if changed != 1 {
        return Err("revocation-sequence-rollback".into());
    }
    Ok(())
}

pub fn trust(
    root: &Path,
    marketplace_bundle_json: &str,
) -> Result<(TrustStore, TrustEvidence), String> {
    #[cfg(feature = "local-beta-trust")]
    {
        let _ = marketplace_bundle_json;
        let verified = ocp_package_loader::beta_trust::verify(
            include_str!("../trust/local-beta-bundle.json"),
            include_str!("../trust/local-beta-root.json"),
            chrono::Utc::now().timestamp(),
        )
        .map_err(str::to_owned)?;
        let pin: serde_json::Value =
            serde_json::from_str(include_str!("../trust/local-beta-root.json")).map_err(storage)?;
        let root_id = pin["keyId"].as_str().ok_or("invalid-root-pin")?;
        persist_revocation_sequence(root, root_id, verified.sequence)?;
        Ok((
            verified.store,
            TrustEvidence {
                mode: "local-beta",
                sequence: verified.sequence,
                publisher_count: 1,
                revocation_stale: verified.revocation_stale,
            },
        ))
    }
    #[cfg(all(
        not(feature = "local-beta-trust"),
        feature = "staging-marketplace-trust"
    ))]
    {
        if marketplace_bundle_json.trim().is_empty() {
            return Err("Marketplace staging trust bundle is missing".into());
        }
        let pinned_root = option_env!("OCP_MARKETPLACE_STAGING_TRUST_ROOT_JSON")
            .ok_or("Marketplace staging trust root is not configured in this Runtime build")?;
        let now = chrono::Utc::now().timestamp();
        let verified = if cfg!(feature = "store-basic-trust") {
            ocp_package_loader::marketplace_trust::verify_staging_store_basic(
                marketplace_bundle_json,
                pinned_root,
                now,
            )
        } else {
            ocp_package_loader::marketplace_trust::verify_staging(
                marketplace_bundle_json,
                pinned_root,
                now,
            )
        }
        .map_err(str::to_owned)?;
        persist_revocation_sequence(root, &verified.root_key_id, verified.sequence)?;
        persist_marketplace_bundle(root, marketplace_bundle_json)?;
        Ok((
            verified.store,
            TrustEvidence {
                mode: if cfg!(feature = "store-basic-trust") {
                    "store-basic-staging"
                } else {
                    "marketplace-staging"
                },
                sequence: verified.sequence,
                publisher_count: verified.publisher_count,
                revocation_stale: verified.revocation_stale,
            },
        ))
    }
    #[cfg(not(any(feature = "local-beta-trust", feature = "staging-marketplace-trust")))]
    {
        if marketplace_bundle_json.trim().is_empty() {
            return Err("Marketplace trust bundle is missing".into());
        }
        let pinned_root = option_env!("OCP_MARKETPLACE_TRUST_ROOT_JSON")
            .ok_or("Marketplace trust root is not configured in this Runtime build")?;
        let now = chrono::Utc::now().timestamp();
        let cloud_min_sequence = option_env!("OCP_MARKETPLACE_TRUST_MIN_SEQUENCE")
            .map(|v| v.parse::<u64>().map_err(|_| "invalid-cloud-release-floor"))
            .transpose()
            .map_err(str::to_owned)?;
        let (verified, mode) = ocp_package_loader::marketplace_trust::verify_pinned_release(
            marketplace_bundle_json,
            pinned_root,
            now,
            cfg!(feature = "store-basic-trust"),
            cloud_min_sequence,
        )
        .map_err(str::to_owned)?;
        persist_revocation_sequence(root, &verified.root_key_id, verified.sequence)?;
        persist_marketplace_bundle(root, marketplace_bundle_json)?;
        Ok((
            verified.store,
            TrustEvidence {
                mode,
                sequence: verified.sequence,
                publisher_count: verified.publisher_count,
                revocation_stale: verified.revocation_stale,
            },
        ))
    }
}

pub fn install_local_creator_skill(
    source: &Path,
    root: &Path,
    expected_sha256: &str,
    publisher_id: &str,
    key_id: &str,
    public_key_hex: &str,
) -> Result<Installed, String> {
    let bytes = fs::read(source).map_err(storage)?;
    if expected_sha256.len() != 64
        || format!("{:x}", Sha256::digest(&bytes)) != expected_sha256.to_ascii_lowercase()
    {
        return Err("Local Creator Skill SHA-256 mismatch".into());
    }
    if publisher_id.is_empty() || key_id.is_empty() || public_key_hex.len() != 64 {
        return Err("Local Creator Skill trust identity is invalid".into());
    }
    let decoded = (0..public_key_hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&public_key_hex[index..index + 2], 16))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "Local Creator Skill public key is invalid".to_owned())?;
    let key_bytes: [u8; 32] = decoded
        .try_into()
        .map_err(|_| "Local Creator Skill public key must be 32 bytes".to_owned())?;
    let verifying_key = VerifyingKey::from_bytes(&key_bytes)
        .map_err(|_| "Local Creator Skill public key is invalid".to_owned())?;
    let mut trust = TrustStore::new();
    trust.add_publisher_key(key_id.to_owned(), publisher_id.to_owned(), verifying_key);
    let package = load(&bytes, &trust).map_err(|error| format!("Package verification: {error}"))?;
    if !matches!(package.manifest.package_type, PackageType::Skill)
        || package.manifest.publisher.id != publisher_id
        || package.manifest.publisher.key_id != key_id
    {
        return Err("Local Creator Skill package identity mismatch".into());
    }
    let policy = member(&package, "assets/skill/ocp.skill.json")?;
    let skill_id = skill_id_from_policy_bytes(&policy)?;
    if package.manifest.id != format!("skill.{skill_id}") {
        return Err("Local Creator Skill package id does not match signed skillId".into());
    }
    install_bytes(&bytes, root, &trust)
}

fn valid_store_skill_package_id(package_id: &str) -> bool {
    let Some(skill_id) = package_id.strip_prefix("skill.") else {
        return false;
    };
    !skill_id.is_empty()
        && skill_id.len() <= 64
        && !skill_id.starts_with('-')
        && !skill_id.ends_with('-')
        && !skill_id.contains("--")
        && skill_id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

pub fn uninstall_store_skill(
    root: &Path,
    package_id: &str,
    version: &str,
) -> Result<String, String> {
    if !valid_store_skill_package_id(package_id) {
        return Err("Store Skill package id is invalid".into());
    }
    semver::Version::parse(version).map_err(|_| "Store Skill version is invalid".to_owned())?;

    let installer_root = root.join(".cloud-verified");
    let db_path = installer_root.join("installer.sqlite");
    if !db_path.is_file() {
        return Err("Store Skill installer state is unavailable".into());
    }
    let connection = rusqlite::Connection::open(&db_path).map_err(storage)?;
    let active: Option<String> = connection
        .query_row(
            "SELECT version FROM installed WHERE id=?1 AND active=1",
            [package_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage)?;
    if active.as_deref() != Some(version) {
        return Err(
            "Store Skill uninstall version does not match the active verified package".into(),
        );
    }

    let target = root.join(package_id).join(version);
    let policy = fs::read(target.join("assets/skill/ocp.skill.json")).map_err(storage)?;
    let skill_id = skill_id_from_policy_bytes(&policy)?;
    if package_id != format!("skill.{skill_id}") {
        return Err("Store Skill package id does not match the verified capability policy".into());
    }

    let marker = root
        .join(".runtime-sources")
        .join(format!("{skill_id}.txt"));
    let owner = fs::read_to_string(&marker).map_err(storage)?;
    if owner.trim() != package_id {
        return Err("Store Skill Runtime projection is owned by another package".into());
    }
    let runtime_skill = root.join(".runtime").join(&skill_id);
    if !runtime_skill.is_dir() {
        return Err("Store Skill Runtime projection is missing".into());
    }

    drop(connection);
    let mut installer = Installer::open(installer_root).map_err(storage)?;
    installer.uninstall(package_id).map_err(storage)?;
    let package_root = root.join(package_id);
    if package_root.exists() {
        fs::remove_dir_all(&package_root).map_err(storage)?;
    }
    if runtime_skill.exists() {
        fs::remove_dir_all(&runtime_skill).map_err(storage)?;
    }
    if marker.exists() {
        fs::remove_file(&marker).map_err(storage)?;
    }
    Ok(skill_id)
}

pub fn install(
    source: &Path,
    root: &Path,
    sha: &str,
    key: &str,
    signature: &str,
    marketplace_bundle_json: &str,
) -> Result<(Installed, TrustEvidence), String> {
    let bytes = fs::read(source).map_err(storage)?;
    if sha.len() != 64 || format!("{:x}", Sha256::digest(&bytes)) != sha.to_ascii_lowercase() {
        return Err("Cloud package SHA-256 mismatch".into());
    }
    let (trust, evidence) = trust(root, marketplace_bundle_json)?;
    let package = load(&bytes, &trust).map_err(|e| format!("Package verification: {e}"))?;
    if package.manifest.signature.key_id != key || package.manifest.signature.value != signature {
        return Err("Cloud signature metadata mismatch".into());
    }
    Ok((install_bytes(&bytes, root, &trust)?, evidence))
}

fn archive_path(root: &Path, id: &str, version: &str) -> std::path::PathBuf {
    root.join(".cloud-verified/archives")
        .join(id)
        .join(format!("{version}.ocp"))
}

pub(super) fn member(package: &LoadedPackage, name: &str) -> Result<Vec<u8>, String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(&package.archive_bytes)).map_err(storage)?;
    let mut data = Vec::new();
    zip.by_name(name)
        .map_err(storage)?
        .read_to_end(&mut data)
        .map_err(storage)?;
    Ok(data)
}

fn skill_id_from_policy_bytes(bytes: &[u8]) -> Result<String, String> {
    let source = std::str::from_utf8(bytes).map_err(storage)?;
    let value: serde_json::Value = serde_json::from_str(source).map_err(storage)?;
    let skill_id = value
        .get("skillId")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "Skill capability manifest is missing skillId".to_owned())?
        .to_owned();
    CapabilityManifest::parse(source, &skill_id)
        .map_err(|error| format!("Skill capability policy: {error}"))?;
    Ok(skill_id)
}

fn safe_skill_relative_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && !path.is_absolute()
        && path
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
}

fn validate_skill_archive(package: &LoadedPackage, root: &Path) -> Result<(), String> {
    const SKILL_PREFIX: &str = "assets/skill/";
    const SKILL_ENTRY: &str = "assets/skill/SKILL.md";
    const POLICY_PATH: &str = "assets/skill/ocp.skill.json";
    if package.manifest.entry != SKILL_ENTRY {
        return Err("Skill package entry must be assets/skill/SKILL.md".into());
    }
    let declared: std::collections::BTreeSet<&str> = package
        .manifest
        .assets
        .iter()
        .map(|asset| asset.path.as_str())
        .collect();
    for required in [
        SKILL_ENTRY,
        POLICY_PATH,
        "assets/SECURITY_REPORT.json",
        "assets/STORE_METADATA.json",
    ] {
        if !declared.contains(required) {
            return Err(format!(
                "Skill package is missing required signed asset: {required}"
            ));
        }
    }

    let policy = member(package, POLICY_PATH)?;
    let skill_id = skill_id_from_policy_bytes(&policy)?;
    let validation_parent = root.join(format!(
        ".skill-validation-{}-{}",
        package.manifest.id, package.manifest.version
    ));
    let validation_root = validation_parent.join(&skill_id);
    if validation_parent.exists() {
        fs::remove_dir_all(&validation_parent).map_err(storage)?;
    }
    fs::create_dir_all(&validation_root).map_err(storage)?;
    let validation = (|| {
        for asset in &package.manifest.assets {
            let Some(relative) = asset.path.strip_prefix(SKILL_PREFIX) else {
                continue;
            };
            let relative_path = Path::new(relative);
            if !safe_skill_relative_path(relative_path) {
                return Err(format!("Unsafe Skill package path: {}", asset.path));
            }
            let output = validation_root.join(relative_path);
            fs::create_dir_all(output.parent().ok_or("Invalid Skill destination")?)
                .map_err(storage)?;
            fs::write(&output, member(package, &asset.path)?).map_err(storage)?;
        }
        let metadata = load_metadata(&validation_root)
            .map_err(|error| format!("Agent Skill metadata: {error}"))?;
        if metadata.name != skill_id {
            return Err("Skill metadata name does not match OCP capability policy".into());
        }
        Ok(())
    })();
    let _ = fs::remove_dir_all(&validation_parent);
    validation
}

fn copy_skill_tree(source: &Path, destination: &Path) -> Result<(), String> {
    fs::create_dir_all(destination).map_err(storage)?;
    for entry in fs::read_dir(source).map_err(storage)? {
        let entry = entry.map_err(storage)?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).map_err(storage)?;
        if metadata.file_type().is_symlink() {
            return Err(format!(
                "Skill runtime projection rejects symlink: {}",
                path.display()
            ));
        }
        let target = destination.join(entry.file_name());
        if metadata.is_dir() {
            copy_skill_tree(&path, &target)?;
        } else if metadata.is_file() {
            fs::copy(&path, &target).map_err(storage)?;
        } else {
            return Err(format!(
                "Skill runtime projection rejects special file: {}",
                path.display()
            ));
        }
    }
    Ok(())
}

fn refresh_skill_runtime_projection(
    root: &Path,
    target: &Path,
    package_id: &str,
    version: &str,
) -> Result<(), String> {
    let source = target.join("assets/skill");
    let policy_bytes = fs::read(source.join("ocp.skill.json")).map_err(storage)?;
    let skill_id = skill_id_from_policy_bytes(&policy_bytes)?;

    let runtime_root = root.join(".runtime");
    let marker_root = root.join(".runtime-sources");
    fs::create_dir_all(&runtime_root).map_err(storage)?;
    fs::create_dir_all(&marker_root).map_err(storage)?;
    let marker = marker_root.join(format!("{skill_id}.txt"));
    if marker.is_file() {
        let owner = fs::read_to_string(&marker).map_err(storage)?;
        if owner.trim() != package_id {
            return Err(format!(
                "Skill id '{skill_id}' is already owned by Store package '{}'",
                owner.trim()
            ));
        }
    }

    let staging_parent = root.join(format!(".runtime-staging-{package_id}-{version}"));
    let staging_skill = staging_parent.join(&skill_id);
    if staging_parent.exists() {
        fs::remove_dir_all(&staging_parent).map_err(storage)?;
    }
    copy_skill_tree(&source, &staging_skill)?;
    let metadata = load_metadata(&staging_skill)
        .map_err(|error| format!("Installed Agent Skill metadata: {error}"))?;
    if metadata.name != skill_id {
        let _ = fs::remove_dir_all(&staging_parent);
        return Err("Installed Skill metadata does not match OCP capability policy".into());
    }

    let final_skill = runtime_root.join(&skill_id);
    let backup = root.join(format!(".runtime-backup-{skill_id}"));
    if backup.exists() {
        fs::remove_dir_all(&backup).map_err(storage)?;
    }
    if final_skill.exists() {
        fs::rename(&final_skill, &backup).map_err(storage)?;
    }
    if let Err(error) = fs::rename(&staging_skill, &final_skill) {
        if backup.exists() {
            let _ = fs::rename(&backup, &final_skill);
        }
        let _ = fs::remove_dir_all(&staging_parent);
        return Err(storage(error));
    }
    let _ = fs::remove_dir_all(&staging_parent);
    if backup.exists() {
        fs::remove_dir_all(&backup).map_err(storage)?;
    }
    fs::write(&marker, package_id.as_bytes()).map_err(storage)?;
    Ok(())
}

// Same directory lease as the Godot embedded starter installer. Keep it
// across Store verification, metadata writes and projection commit. Never
// take ownership of a preexisting (possibly crash-retained) lease.
struct EmbeddedBibleInstallLease(std::path::PathBuf);

impl EmbeddedBibleInstallLease {
    fn acquire(root: &Path, id: &str, version: &str) -> Result<Option<Self>, String> {
        if id != "character.bible" || !matches!(version, "1.0.0" | "1.0.1") {
            return Ok(None);
        }
        fs::create_dir_all(root).map_err(storage)?;
        let lock = root.join(".bible-install-lock");
        fs::create_dir(&lock).map_err(|e| format!("Embedded Bible installation/recovery is already owned or unavailable: {e}"))?;
        Ok(Some(Self(lock)))
    }
}

impl Drop for EmbeddedBibleInstallLease {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir(&self.0) {
            eprintln!("[StarterRepair] lock retained: {error}");
        }
    }
}

fn install_bytes(bytes: &[u8], root: &Path, trust: &TrustStore) -> Result<Installed, String> {
    let package = load(bytes, trust).map_err(|e| format!("Package verification: {e}"))?;
    let entry = member(&package, &package.manifest.entry)?;
    let declared: Vec<&str> = package
        .manifest
        .assets
        .iter()
        .map(|a| a.path.as_str())
        .collect();
    let package_type = match package.manifest.package_type {
        PackageType::Character => {
            let resolved =
                ocp_character_package::parse_and_resolve(&entry, &declared).map_err(storage)?;
            if resolved
                .id
                .as_ref()
                .is_some_and(|id| id != &package.manifest.id)
                || resolved
                    .version
                    .as_ref()
                    .is_some_and(|version| version != &package.manifest.version)
            {
                return Err("Character entry identity does not match the signed manifest".into());
            }
            "character"
        }
        PackageType::EffectPack => {
            ocp_effect_package::parse_and_validate(
                &entry,
                &package.manifest.id,
                &package.manifest.version,
                &declared,
            )
            .map_err(storage)?;
            "effect-pack"
        }
        PackageType::Skill => {
            validate_skill_archive(&package, root)?;
            "skill"
        }
        _ => return Err("Package type is not installable by the desktop marketplace".into()),
    };
    let id = &package.manifest.id;
    let version = &package.manifest.version;
    let _starter_lease = EmbeddedBibleInstallLease::acquire(root, id, version)?;
    let target = root.join(id).join(version);
    let archive = archive_path(root, id, version);
    let already_installed = target.exists();
    if already_installed {
        // Never replace an unsigned local POC or silently heal a corrupt version.
        if !archive.is_file() {
            return Err(
                "Existing version has no verified Store archive; preserve it before installing"
                    .into(),
            );
        }
        verify_projection(&target, &package)?;
    }
    if archive.exists() && fs::read(&archive).map_err(storage)? != bytes {
        return Err("Immutable Store archive mismatch".into());
    }
    let mut installer = Installer::open(root.join(".cloud-verified")).map_err(storage)?;
    let db = rusqlite::Connection::open(root.join(".cloud-verified/installer.sqlite"))
        .map_err(storage)?;
    let active: Option<String> = db
        .query_row(
            "SELECT version FROM installed WHERE id=?1 AND active=1",
            [id],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage)?;
    if let Some(active) = active {
        if semver::Version::parse(version).map_err(storage)?
            < semver::Version::parse(&active).map_err(storage)?
        {
            return Err("DowngradeRejected: use explicit rollback".into());
        }
    }
    installer
        .install(bytes, trust, &RevocationStatus::Fresh(Default::default()))
        .map_err(storage)?;
    // AlreadyInstalled in the shared installer does not validate the stored file.
    if fs::read(&archive).map_err(storage)? != bytes {
        return Err("Stored archive mismatch".into());
    }
    if !already_installed {
        let staging = root.join(format!(".staging-{id}-{version}"));
        fs::create_dir(&staging).map_err(storage)?;
        for relative in std::iter::once("manifest.json").chain(declared.iter().copied()) {
            let output = staging.join(relative);
            fs::create_dir_all(output.parent().ok_or("Invalid destination")?).map_err(storage)?;
            fs::write(output, member(&package, relative)?).map_err(storage)?;
        }
        verify_projection(&staging, &package)?;
        fs::create_dir_all(target.parent().ok_or("Invalid destination")?).map_err(storage)?;
        fs::rename(&staging, &target).map_err(storage)?;
    }
    verify_projection(&target, &package)?;
    if package_type == "skill" {
        refresh_skill_runtime_projection(root, &target, id, version)?;
    }
    Ok(Installed {
        id: id.clone(),
        version: version.clone(),
        package_type,
        already_installed,
    })
}

fn verify_projection(target: &Path, package: &LoadedPackage) -> Result<(), String> {
    let canonical = fs::canonicalize(target).map_err(storage)?;
    // Parse the immutable archive once for the whole projection check. The old
    // implementation rebuilt ZipArchive for every member, which made a
    // 60+ asset managed character spend seconds repeatedly reparsing the same
    // central directory during startup. Security semantics stay identical:
    // every projected byte is still compared with its signed archive member.
    let mut zip = zip::ZipArchive::new(Cursor::new(&package.archive_bytes)).map_err(storage)?;
    for relative in std::iter::once("manifest.json")
        .chain(package.manifest.assets.iter().map(|a| a.path.as_str()))
    {
        let file = target.join(relative);
        if !fs::canonicalize(&file)
            .map_err(storage)?
            .starts_with(&canonical)
        {
            return Err("Installed asset escapes package directory".into());
        }
        let installed = fs::read(file).map_err(storage)?;
        let mut archived = Vec::new();
        zip.by_name(relative)
            .map_err(storage)?
            .read_to_end(&mut archived)
            .map_err(storage)?;
        if installed != archived {
            return Err(format!("Installed file verification failed: {relative}"));
        }
    }
    Ok(())
}

fn installer_tracks_version(root: &Path, id: &str, version: &str) -> Result<bool, String> {
    let db_path = root.join(".cloud-verified/installer.sqlite");
    if !db_path.is_file() {
        return Ok(false);
    }
    let db =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(storage)?;
    let tracked: Option<i64> = db
        .query_row(
            "SELECT 1 FROM installed WHERE id=?1 AND version=?2 LIMIT 1",
            rusqlite::params![id, version],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage)?;
    Ok(tracked.is_some())
}

/// Local/manual packages may be signed by Studio, but a signature alone does
/// not make them Store-managed. Cloud management is established only by the
/// immutable Store archive or the installer database. Once an installer row
/// exists, a missing/tampered archive still fails closed below.
/// Returns the loaded package and read-only badge evidence from the same
/// successful package and trust check, or None for an unmanaged package.
pub fn verify_installed_with_evidence(target: &Path) -> Result<Option<(LoadedPackage, TrustEvidence)>, String> {
    let verify_started = Instant::now();
    let version = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Invalid package version")?;
    let parent = target.parent().ok_or("Invalid package directory")?;
    let id = parent
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Invalid package id")?;
    let root = parent.parent().ok_or("Invalid repository")?;
    // Classification must not parse local projection files. Local/manual
    // packages can use different JSON encodings and are validated by their
    // package-specific service. Store-managed identity comes only from
    // immutable installer evidence.
    let exact_archive = archive_path(root, id, version);
    let managed = id == "character.sabai-sompoo"
        || exact_archive.is_file()
        || installer_tracks_version(root, id, version)?;
    if !managed {
        return Ok(None);
    }
    #[cfg(feature = "local-beta-trust")]
    let marketplace_bundle = String::new();
    #[cfg(not(feature = "local-beta-trust"))]
    let marketplace_bundle = cached_marketplace_bundle(root)?;
    let trust_started = Instant::now();
    let (trust, evidence) = trust(root, &marketplace_bundle)?;
    let trust_ms = trust_started.elapsed().as_millis();
    let archive_started = Instant::now();
    let bytes = fs::read(archive_path(root, id, version)).map_err(storage)?;
    let db = rusqlite::Connection::open_with_flags(
        root.join(".cloud-verified/installer.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(storage)?;
    let expected: String = db
        .query_row(
            "SELECT digest FROM installed WHERE id=?1 AND version=?2",
            rusqlite::params![id, version],
            |row| row.get(0),
        )
        .map_err(storage)?;
    if format!("{:x}", Sha256::digest(&bytes)) != expected {
        return Err("Immutable installed archive digest mismatch".into());
    }
    let archive_ms = archive_started.elapsed().as_millis();
    let package_started = Instant::now();
    let package = load(&bytes, &trust).map_err(|e| format!("Package verification: {e}"))?;
    let package_ms = package_started.elapsed().as_millis();
    if package.manifest.id != id || package.manifest.version != version {
        return Err("Installed identity mismatch".into());
    }
    let projection_started = Instant::now();
    verify_projection(target, &package)?;
    let projection_ms = projection_started.elapsed().as_millis();
    println!(
        "[PackageVerifyTiming] package={id}@{version} trust_ms={trust_ms} archive_ms={archive_ms} package_ms={package_ms} projection_ms={projection_ms} total_ms={}",
        verify_started.elapsed().as_millis()
    );
    Ok(Some((package, evidence)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use ocp_package_builder::{
        build, AssetInput, BuildRequest, PackageIdentity, PackageType as BuilderPackageType,
    };
    use ocp_package_loader::load;

    #[test]
    fn embedded_bible_install_lease_is_exclusive() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("characters");
        assert!(EmbeddedBibleInstallLease::acquire(&root, "character.other", "1.0.0").unwrap().is_none());
        assert!(!root.exists());
        let owned = EmbeddedBibleInstallLease::acquire(&root, "character.bible", "1.0.0").unwrap().unwrap();
        let lock = root.join(".bible-install-lock");
        assert!(lock.is_dir());
        assert!(EmbeddedBibleInstallLease::acquire(&root, "character.bible", "1.0.0").is_err());
        assert!(EmbeddedBibleInstallLease::acquire(&root, "character.bible", "1.0.1").is_err());
        assert!(lock.is_dir());
        drop(owned);
        assert!(!lock.exists());
        fs::create_dir(&lock).unwrap();
        assert!(EmbeddedBibleInstallLease::acquire(&root, "character.bible", "1.0.0").is_err());
        assert!(lock.is_dir());
        fs::remove_dir(&lock).unwrap();
        assert!(EmbeddedBibleInstallLease::acquire(&root, "character.bible", "1.0.1").unwrap().is_some());
    }

    // Explicit opt-in because this integration test requires the pinned Windows
    // Godot engine. No production credentials or live user profile are used.
    #[test]
    #[ignore = "requires OCP_G4_GODOT_EXE and an isolated source Godot project"]
    fn embedded_bible_native_godot_cross_process_lease() {
        use std::process::{Child, Command, Stdio};
        use std::thread;
        use std::time::{Duration, Instant};

        struct ChildGuard(Child);
        impl Drop for ChildGuard {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        fn wait_ok(mut child: ChildGuard, log: &Path) {
            let deadline = Instant::now() + Duration::from_secs(25);
            loop {
                if let Some(status) = child.0.try_wait().unwrap() {
                    assert!(status.success(), "Godot probe failed: {status}; {}", fs::read_to_string(log).unwrap_or_default());
                    return;
                }
                assert!(Instant::now() < deadline, "Godot probe timed out; {}", fs::read_to_string(log).unwrap_or_default());
                thread::sleep(Duration::from_millis(50));
            }
        }

        let godot = std::env::var_os("OCP_G4_GODOT_EXE").expect("explicit Godot engine required");
        assert!(Path::new(&godot).is_file());
        let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../godot").canonicalize().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let appdata = temp.path().join("roaming");
        let root = appdata.join("Godot/app_userdata/OCP Desktop Runtime/packages/characters");
        fs::create_dir_all(&appdata).unwrap();
        let lock = root.join(".bible-install-lock");
        let ready = temp.path().join("godot-ready.txt");
        let release = temp.path().join("godot-release.txt");
        let launch = |mode: &str| {
            let log = temp.path().join(format!("godot-{mode}.log"));
            let child = Command::new(&godot)
                .arg("--headless").arg("--path").arg(&project)
                .args(["--script", "res://scripts/runtime_v3/tests/embedded_starter_cross_process_lease_probe.gd"])
                .args(["--quit-after", "3000", "--log-file"]).arg(&log)
                .env("APPDATA", &appdata)
                .env_remove("OCP_DATA_ROOT")
                .env("OCP_G4_LEASE_MODE", mode)
                .env("OCP_G4_LEASE_ROOT", &root)
                .env("OCP_G4_LEASE_READY", &ready)
                .env("OCP_G4_LEASE_RELEASE", &release)
                .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
                .spawn().expect("start isolated Godot");
            (ChildGuard(child), log)
        };

        // Build a signed, data-only Bible-identity fixture. The ephemeral test
        // publisher is trusted only by this test's in-memory TrustStore.
        let key = SigningKey::from_bytes(&[41u8; 32]);
        let entry = br#"{"schema":"character/1","name":"Lease test","renderer":"sprite-sheet-2d","sprites":[{"id":"body","path":"assets/body.png","frameSize":[1,1]}],"animations":{"idle":{"sprite":"body","frames":[0],"fps":2,"loop":true}}}"#;
        let png = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a6H0AAAAASUVORK5CYII=").unwrap();
        let assets = vec![
            AssetInput { path: "assets/character.json".into(), bytes: entry.to_vec() },
            AssetInput { path: "assets/body.png".into(), bytes: png },
        ];
        let asset_paths = assets.iter().map(|asset| asset.path.clone()).collect();
        let archive = build(&BuildRequest {
            identity: PackageIdentity {
                id: "character.bible".into(), version: "1.0.1".into(),
                package_type: BuilderPackageType::Character,
                publisher_id: "ocp.test".into(),
                key_id: "ed25519:bible-lease-test".into(),
                license: "Apache-2.0".into(),
                entry: "assets/character.json".into(),
            },
            asset_paths, assets,
        }, &key).unwrap();
        let mut trust = TrustStore::new();
        trust.add_publisher_key("ed25519:bible-lease-test".into(), "ocp.test".into(), key.verifying_key());
        let package = load(&archive, &trust).expect("signed test fixture");
        let target = root.join("character.bible/1.0.1");

        let (mut godot_owner, owner_log) = launch("hold");
        let deadline = Instant::now() + Duration::from_secs(15);
        while !ready.is_file() {
            assert!(godot_owner.0.try_wait().unwrap().is_none(), "Godot exited before acquiring lock; {}", fs::read_to_string(&owner_log).unwrap_or_default());
            assert!(Instant::now() < deadline, "Godot ready timeout");
            thread::sleep(Duration::from_millis(50));
        }
        assert!(lock.is_dir());
        let denied = install_bytes(&archive, &root, &trust).err().expect("native installer must reject Godot ownership");
        assert!(denied.contains("already owned"), "{denied}");
        assert!(!target.exists());
        assert!(!root.join(".cloud-verified/installer.sqlite").exists());
        fs::write(&release, b"release").unwrap();
        wait_ok(godot_owner, &owner_log);
        assert!(!lock.exists());

        let installed = install_bytes(&archive, &root, &trust).expect("native install after Godot release");
        assert!(!installed.already_installed);
        verify_projection(&target, &package).unwrap();
        let owner = EmbeddedBibleInstallLease::acquire(&root, "character.bible", "1.0.1").unwrap().unwrap();
        let (denied_child, denied_log) = launch("deny");
        wait_ok(denied_child, &denied_log);
        assert!(lock.is_dir());
        verify_projection(&target, &package).unwrap();
        drop(owner);
        let (allowed_child, allowed_log) = launch("allow");
        wait_ok(allowed_child, &allowed_log);
        assert!(!lock.exists());
        verify_projection(&target, &package).unwrap();
        println!("[NativeGodotLease] native-denied=true godot-recovery-denied=true install-after-release=true projection-preserved=true");
    }

    fn local_bible_fixture() -> Option<Vec<u8>> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../poc-assets/bible/bible.ocp");
        fs::read(path).ok()
    }

    fn store_skill_fixture() -> (Vec<u8>, TrustStore) {
        let signing_key = SigningKey::from_bytes(&[29u8; 32]);
        let assets = vec![
            AssetInput {
                path: "assets/skill/SKILL.md".into(),
                bytes: br#"---
name: calculator
description: Deterministic calculator Store fixture.
license: Apache-2.0
---
Use the reviewed calculator tool.
"#
                .to_vec(),
            },
            AssetInput {
                path: "assets/skill/ocp.skill.json".into(),
                bytes: br#"{"schema":"ocp.skill/1","skillId":"calculator","execution":{"backend":"wasm"},"capabilities":{}}"#.to_vec(),
            },
            AssetInput {
                path: "assets/skill/ocp.tool.json".into(),
                bytes: br#"{"schema":"ocp.skill-tool/1","skillId":"calculator","toolName":"ocp_skill_calculator","description":"Perform deterministic integer arithmetic.","inputSchema":{"type":"object"},"executor":"calculator"}"#.to_vec(),
            },
            AssetInput {
                path: "assets/SECURITY_REPORT.json".into(),
                bytes: br#"{"schema":"ocp.skill-security/1"}"#.to_vec(),
            },
            AssetInput {
                path: "assets/STORE_METADATA.json".into(),
                bytes: br#"{"schema":"ocp.store-skill/1"}"#.to_vec(),
            },
        ];
        let asset_paths = assets.iter().map(|asset| asset.path.clone()).collect();
        let archive = build(
            &BuildRequest {
                identity: PackageIdentity {
                    id: "skill.calculator".into(),
                    package_type: BuilderPackageType::Skill,
                    version: "1.0.0".into(),
                    publisher_id: "ocp.store".into(),
                    key_id: "ed25519:skill-runtime-test".into(),
                    license: "Apache-2.0".into(),
                    entry: "assets/skill/SKILL.md".into(),
                },
                asset_paths,
                assets,
            },
            &signing_key,
        )
        .unwrap();
        let mut trust = TrustStore::new();
        trust.add_publisher_key(
            "ed25519:skill-runtime-test".into(),
            "ocp.store".into(),
            signing_key.verifying_key(),
        );
        (archive, trust)
    }

    #[test]
    fn store_skill_install_projects_verified_runtime_root() {
        let temp = tempfile::tempdir().unwrap();
        let (archive, trust) = store_skill_fixture();
        let installed = install_bytes(&archive, temp.path(), &trust).unwrap();
        assert_eq!(installed.package_type, "skill");
        assert_eq!(installed.id, "skill.calculator");
        let runtime_root = temp.path().join(".runtime/calculator");
        assert!(runtime_root.join("SKILL.md").is_file());
        assert!(runtime_root.join("ocp.skill.json").is_file());
        assert!(runtime_root.join("ocp.tool.json").is_file());
        let metadata = load_metadata(&runtime_root).unwrap();
        assert_eq!(metadata.name, "calculator");
        assert_eq!(
            fs::read_to_string(temp.path().join(".runtime-sources/calculator.txt"))
                .unwrap()
                .trim(),
            "skill.calculator"
        );
    }

    #[test]
    fn store_skill_uninstall_removes_verified_package_and_runtime_projection() {
        let temp = tempfile::tempdir().unwrap();
        let (archive, trust) = store_skill_fixture();
        install_bytes(&archive, temp.path(), &trust).unwrap();
        assert!(temp.path().join("skill.calculator/1.0.0").is_dir());
        assert!(temp.path().join(".runtime/calculator").is_dir());

        let skill_id = uninstall_store_skill(temp.path(), "skill.calculator", "1.0.0").unwrap();
        assert_eq!(skill_id, "calculator");
        assert!(!temp.path().join("skill.calculator").exists());
        assert!(!temp.path().join(".runtime/calculator").exists());
        assert!(!temp.path().join(".runtime-sources/calculator.txt").exists());
        assert!(!temp
            .path()
            .join(".cloud-verified/archives/skill.calculator")
            .exists());
    }

    #[test]
    fn store_skill_uninstall_requires_exact_active_version_and_projection_owner() {
        let temp = tempfile::tempdir().unwrap();
        let (archive, trust) = store_skill_fixture();
        install_bytes(&archive, temp.path(), &trust).unwrap();
        assert!(uninstall_store_skill(temp.path(), "skill.calculator", "1.0.1").is_err());
        fs::write(
            temp.path().join(".runtime-sources/calculator.txt"),
            "skill.other",
        )
        .unwrap();
        assert!(uninstall_store_skill(temp.path(), "skill.calculator", "1.0.0").is_err());
        assert!(temp.path().join("skill.calculator/1.0.0").is_dir());
    }

    #[test]
    fn local_creator_skill_reverifies_exact_signed_bytes_before_runtime_projection() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("creator-skill.ocp");
        let root = temp.path().join("skills");
        let (archive, _) = store_skill_fixture();
        fs::write(&source, &archive).unwrap();
        let signing_key = SigningKey::from_bytes(&[29u8; 32]);
        let public_key_hex = signing_key
            .verifying_key()
            .to_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let sha256 = format!("{:x}", Sha256::digest(&archive));
        let installed = install_local_creator_skill(
            &source,
            &root,
            &sha256,
            "ocp.store",
            "ed25519:skill-runtime-test",
            &public_key_hex,
        )
        .unwrap();
        assert_eq!(installed.package_type, "skill");
        assert!(root.join(".runtime/calculator/SKILL.md").is_file());

        fs::write(&source, b"tampered").unwrap();
        assert!(install_local_creator_skill(
            &source,
            &root,
            &sha256,
            "ocp.store",
            "ed25519:skill-runtime-test",
            &public_key_hex,
        )
        .is_err());
    }

    #[test]
    fn signed_local_package_is_not_misclassified_as_store_managed() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("effect.local-signed").join("1.0.0");
        fs::create_dir_all(&target).unwrap();
        fs::write(
            target.join("manifest.json"),
            br#"{"manifestVersion":"0.1","id":"effect.local-signed","type":"effect-pack","version":"1.0.0","entry":"assets/effect.json","signature":{"algorithm":"ed25519","keyId":"ed25519:test","digest":"sha256:test","value":"base64:test"}}"#,
        )
        .unwrap();
        assert!(verify_installed_with_evidence(&target).unwrap().is_none());
    }

    #[test]
    fn stale_archive_parent_directory_does_not_make_local_package_managed() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("effect.local").join("1.0.0");
        fs::create_dir_all(&target).unwrap();
        fs::write(
            target.join("manifest.json"),
            br#"{"manifestVersion":"0.1","id":"effect.local","type":"effect-pack","version":"1.0.0","entry":"assets/effect.json"}"#,
        )
        .unwrap();
        fs::create_dir_all(
            temp.path()
                .join(".cloud-verified/archives")
                .join("effect.local"),
        )
        .unwrap();
        assert!(verify_installed_with_evidence(&target).unwrap().is_none());
    }

    #[test]
    fn installer_database_marker_keeps_missing_archive_fail_closed() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("effect.managed").join("1.0.0");
        fs::create_dir_all(&target).unwrap();
        fs::write(
            target.join("manifest.json"),
            br#"{"manifestVersion":"0.1","id":"effect.managed","type":"effect-pack","version":"1.0.0","entry":"assets/effect.json"}"#,
        )
        .unwrap();
        fs::create_dir_all(temp.path().join(".cloud-verified")).unwrap();
        let db = rusqlite::Connection::open(temp.path().join(".cloud-verified/installer.sqlite"))
            .unwrap();
        db.execute_batch(
            "CREATE TABLE installed (id TEXT NOT NULL, version TEXT NOT NULL, digest TEXT NOT NULL);
             INSERT INTO installed(id,version,digest) VALUES ('effect.managed','1.0.0','deadbeef');",
        )
        .unwrap();
        assert!(verify_installed_with_evidence(&target).is_err());
    }
    #[test]
    #[ignore = "requires the owner's downloaded public Store artifact"]
    fn supplied_store_archive_install_load_and_repeat() {
        let path = std::env::var("OCP_TEST_SIGNED_ARCHIVE").unwrap();
        let bytes = fs::read(&path).unwrap();
        let mut zip = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
        let mut raw = Vec::new();
        zip.by_name("manifest.json")
            .unwrap()
            .read_to_end(&mut raw)
            .unwrap();
        let manifest: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        let sha = format!("{:x}", Sha256::digest(&bytes));
        let key = manifest["signature"]["keyId"].as_str().unwrap();
        let sig = manifest["signature"]["value"].as_str().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let marketplace_bundle = std::env::var("OCP_TEST_MARKETPLACE_BUNDLE")
            .ok()
            .and_then(|path| fs::read_to_string(path).ok())
            .unwrap_or_default();
        let result = install(
            Path::new(&path),
            temp.path(),
            &sha,
            key,
            sig,
            &marketplace_bundle,
        );
        #[cfg(all(
            not(feature = "local-beta-trust"),
            feature = "staging-marketplace-trust"
        ))]
        {
            if marketplace_bundle.is_empty() {
                assert!(
                    result.is_err(),
                    "staging trust requires an explicit marketplace bundle"
                );
                return;
            }
            let (first, evidence) = result.unwrap_or_else(|error| {
                panic!("staging marketplace package verification failed: {error}")
            });
            assert!(!first.already_installed);
            assert_eq!(evidence.mode, "marketplace-staging");
            assert!(evidence.publisher_count >= 1);
        }
        #[cfg(not(any(feature = "local-beta-trust", feature = "staging-marketplace-trust")))]
        {
            if marketplace_bundle.is_empty() {
                assert!(
                    result.is_err(),
                    "release trust requires an explicit marketplace bundle"
                );
                return;
            }
            let (first, evidence) = result
                .unwrap_or_else(|error| panic!("marketplace package verification failed: {error}"));
            assert!(!first.already_installed);
            assert_eq!(evidence.mode, "marketplace-release");
            assert!(evidence.publisher_count >= 1);
        }
        #[cfg(feature = "local-beta-trust")]
        {
            let (first, evidence) = result.unwrap();
            assert!(!first.already_installed);
            assert!(!evidence.revocation_stale);
            assert_eq!(evidence.mode, "local-beta");
            let target = temp.path().join(&first.id).join(&first.version);
            assert!(verify_installed_with_evidence(&target).unwrap().is_some());
            assert!(
                install(Path::new(&path), temp.path(), &sha, key, sig, "")
                    .unwrap()
                    .0
                    .already_installed
            );
            fs::write(target.join("manifest.json"), b"{}").unwrap();
            assert!(verify_installed_with_evidence(&target).is_err());
            assert!(install(Path::new(&path), temp.path(), &sha, key, sig, "").is_err());
            let db = rusqlite::Connection::open(temp.path().join(".cloud-verified/trust.sqlite"))
                .unwrap();
            db.execute("UPDATE revocation_sequence SET sequence=2", [])
                .unwrap();
            assert!(
                trust(temp.path(), "").is_err(),
                "reject older signed revocations"
            );
        }
    }
    #[test]
    fn repeat_install_is_idempotent_and_tampering_rejected() {
        let Some(bible) = local_bible_fixture() else {
            eprintln!(
                "skipping local Bible fixture test: poc-assets are intentionally not tracked"
            );
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let trust = crate::poc_character_trust_store().unwrap();
        let package = load(&bible, &trust).unwrap();
        let target = tmp
            .path()
            .join(&package.manifest.id)
            .join(&package.manifest.version);
        assert!(
            !install_bytes(&bible, tmp.path(), &trust)
                .unwrap()
                .already_installed
        );
        assert!(
            install_bytes(&bible, tmp.path(), &trust)
                .unwrap()
                .already_installed
        );
        verify_projection(&target, &package).unwrap();
        fs::write(target.join(&package.manifest.entry), b"tampered").unwrap();
        assert!(verify_projection(&target, &package).is_err());
        assert!(install_bytes(&bible, tmp.path(), &trust).is_err());
    }
    #[test]
    fn existing_local_directory_is_never_overwritten() {
        let Some(bible) = local_bible_fixture() else {
            eprintln!(
                "skipping local Bible fixture test: poc-assets are intentionally not tracked"
            );
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let trust = crate::poc_character_trust_store().unwrap();
        let package = load(&bible, &trust).unwrap();
        let target = tmp
            .path()
            .join(&package.manifest.id)
            .join(&package.manifest.version);
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("manifest.json"), b"local-poc").unwrap();
        assert!(install_bytes(&bible, tmp.path(), &trust).is_err());
        assert_eq!(
            fs::read(target.join("manifest.json")).unwrap(),
            b"local-poc"
        );
    }
}
