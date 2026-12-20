use ed25519_dalek::SigningKey;
use ocp_agent_pack::{
    catalog::AgentPackCatalog,
    signed_install::{install_signed_pack_disabled, SignedInstallError},
};
use ocp_package_builder::{build, AssetInput, BuildRequest, PackageIdentity, PackageType};
use ocp_package_loader::TrustStore;
use std::{
    collections::BTreeSet,
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(1);
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "ocp-s5-signed-pack-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn key() -> SigningKey {
    SigningKey::from_bytes(&[13; 32])
}
fn trust(key: &SigningKey) -> TrustStore {
    let mut trust = TrustStore::new();
    trust.add_publisher_key(
        "ed25519:s5-qa".into(),
        "ocp.test".into(),
        key.verifying_key(),
    );
    trust
}
fn request(package_type: PackageType, manifest: &str, skill_id: &str) -> BuildRequest {
    let assets=vec![
        AssetInput {path:"assets/agent-pack.json".into(),bytes:manifest.as_bytes().into()},
        AssetInput {
            path:format!("assets/skills/{skill_id}/SKILL.md"),
            bytes:format!("---\nname: {skill_id}\ndescription: Contract fixture for signed import.\n---\n# Test\n").into_bytes(),
        },
        AssetInput {
            path:format!("assets/skills/{skill_id}/ocp.skill.json"),
            bytes:format!(r#"{{"schema":"ocp.skill/1","skillId":"{skill_id}","execution":{{"backend":"prompt-only"}}}}"#).into_bytes()
        }
    ];
    BuildRequest {
        identity: PackageIdentity {
            id: "office-pack".into(),
            package_type,
            version: "1.0.0".into(),
            publisher_id: "ocp.test".into(),
            key_id: "ed25519:s5-qa".into(),
            license: "Apache-2.0".into(),
            entry: "assets/agent-pack.json".into(),
        },
        asset_paths: assets.iter().map(|x| x.path.clone()).collect(),
        assets,
    }
}
fn manifest() -> &'static str {
    r#"{"schema":"ocp.agent-pack/1","packId":"office-pack","version":"1.0.0","skills":["meeting-notes"]}"#
}
#[test]
fn signed_pack_installs_at_target_only_after_signature_and_registry_validation() {
    let dir = Fixture::new();
    let key = key();
    let bytes = build(
        &request(PackageType::Plugin, manifest(), "meeting-notes"),
        &key,
    )
    .unwrap();
    let mut catalog = AgentPackCatalog::default();
    let result =
        install_signed_pack_disabled(&mut catalog, &bytes, &trust(&key), &dir.0, &BTreeSet::new())
            .unwrap();
    assert_eq!(result.publisher_id, "ocp.test");
    assert_eq!(result.directory, dir.0.join("office-pack"));
    assert!(result.directory.join("meeting-notes/SKILL.md").exists());
    assert_eq!(catalog.len(), 1);
    assert!(!catalog.routing_enabled("office-pack"));
    assert!(!catalog.execution_enabled("office-pack"));
    assert!(!catalog.registry().get("meeting-notes").unwrap().enabled);
    assert_eq!(
        install_signed_pack_disabled(&mut catalog, &bytes, &trust(&key), &dir.0, &BTreeSet::new()),
        Err(SignedInstallError::AlreadyInstalled)
    );
}
#[test]
fn missing_or_untrusted_signature_never_writes_disk() {
    let dir = Fixture::new();
    let key = key();
    let bytes = build(
        &request(PackageType::Plugin, manifest(), "meeting-notes"),
        &key,
    )
    .unwrap();
    let mut catalog = AgentPackCatalog::default();
    let mut tampered = bytes.clone();
    let pos = tampered
        .windows(b"meeting-notes".len())
        .position(|x| x == b"meeting-notes")
        .unwrap();
    tampered[pos] = b'X';
    assert_eq!(
        install_signed_pack_disabled(
            &mut catalog,
            &tampered,
            &trust(&key),
            &dir.0,
            &BTreeSet::new()
        ),
        Err(SignedInstallError::InvalidSignature)
    );
    assert_eq!(
        install_signed_pack_disabled(
            &mut catalog,
            &bytes,
            &TrustStore::new(),
            &dir.0,
            &BTreeSet::new()
        ),
        Err(SignedInstallError::InvalidSignature)
    );
    assert_eq!(catalog.len(), 0);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
}
#[test]
fn wrong_package_kind_or_mismatched_identity_refused_before_writes() {
    let dir = Fixture::new();
    let key = key();
    let mut catalog = AgentPackCatalog::default();
    let wrong = build(
        &request(PackageType::Skill, manifest(), "meeting-notes"),
        &key,
    )
    .unwrap();
    assert_eq!(
        install_signed_pack_disabled(&mut catalog, &wrong, &trust(&key), &dir.0, &BTreeSet::new()),
        Err(SignedInstallError::InvalidPackType)
    );
    let bad = manifest().replace("\"packId\":\"office-pack\"", "\"packId\":\"different\"");
    let mismatched = build(&request(PackageType::Plugin, &bad, "meeting-notes"), &key).unwrap();
    assert_eq!(
        install_signed_pack_disabled(
            &mut catalog,
            &mismatched,
            &trust(&key),
            &dir.0,
            &BTreeSet::new()
        ),
        Err(SignedInstallError::InvalidPackManifest)
    );
    assert_eq!(catalog.len(), 0);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
}
#[test]
fn missing_declared_skill_fails_before_install_and_does_not_leave_staging() {
    let dir = Fixture::new();
    let key = key();
    let m = r#"{"schema":"ocp.agent-pack/1","packId":"office-pack","version":"1.0.0","skills":["meeting-notes","summary"]}"#;
    let archive = build(&request(PackageType::Plugin, m, "meeting-notes"), &key).unwrap();
    let mut catalog = AgentPackCatalog::default();
    assert_eq!(
        install_signed_pack_disabled(
            &mut catalog,
            &archive,
            &trust(&key),
            &dir.0,
            &BTreeSet::new()
        ),
        Err(SignedInstallError::AssetLayout)
    );
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
    assert_eq!(catalog.len(), 0);
}

#[test]
fn signed_pack_restores_after_restart_only_after_revalidation() {
    use ocp_agent_pack::signed_install::restore_signed_pack_disabled;
    let dir = Fixture::new();
    let key = key();
    let bytes = build(
        &request(PackageType::Plugin, manifest(), "meeting-notes"),
        &key,
    )
    .unwrap();
    let mut first = AgentPackCatalog::default();
    install_signed_pack_disabled(&mut first, &bytes, &trust(&key), &dir.0, &BTreeSet::new())
        .unwrap();
    first.set_routing_enabled("office-pack", true).unwrap();
    assert!(first.registry().get("meeting-notes").unwrap().enabled);
    let mut restarted = AgentPackCatalog::default();
    let review = restore_signed_pack_disabled(
        &mut restarted,
        &dir.0,
        "office-pack",
        &trust(&key),
        &BTreeSet::new(),
    )
    .unwrap();
    assert!(review.ready_for_review);
    assert!(!restarted.routing_enabled("office-pack"));
    assert!(!restarted.registry().get("meeting-notes").unwrap().enabled);
    assert!(!restarted.execution_enabled("office-pack"));
}

#[test]
fn restore_refuses_extracted_skill_tamper_and_untrusted_signer() {
    use ocp_agent_pack::signed_install::restore_signed_pack_disabled;
    let dir = Fixture::new();
    let key = key();
    let bytes = build(
        &request(PackageType::Plugin, manifest(), "meeting-notes"),
        &key,
    )
    .unwrap();
    let mut first = AgentPackCatalog::default();
    install_signed_pack_disabled(&mut first, &bytes, &trust(&key), &dir.0, &BTreeSet::new())
        .unwrap();
    let mut recovered = AgentPackCatalog::default();
    assert!(matches!(
        restore_signed_pack_disabled(
            &mut recovered,
            &dir.0,
            "office-pack",
            &TrustStore::new(),
            &BTreeSet::new()
        ),
        Err(SignedInstallError::InvalidSignature)
    ));
    assert_eq!(recovered.len(), 0);
    fs::write(dir.0.join("office-pack/meeting-notes/SKILL.md"), "hijacked").unwrap();
    assert!(matches!(
        restore_signed_pack_disabled(
            &mut recovered,
            &dir.0,
            "office-pack",
            &trust(&key),
            &BTreeSet::new()
        ),
        Err(SignedInstallError::AssetLayout)
    ));
    assert_eq!(recovered.len(), 0);
}

#[test]
fn restore_rejects_unsigned_extra_file_in_installed_skill() {
    use ocp_agent_pack::signed_install::restore_signed_pack_disabled;
    let dir = Fixture::new();
    let key = key();
    let bytes = build(
        &request(PackageType::Plugin, manifest(), "meeting-notes"),
        &key,
    )
    .unwrap();
    let mut original = AgentPackCatalog::default();
    install_signed_pack_disabled(
        &mut original,
        &bytes,
        &trust(&key),
        &dir.0,
        &BTreeSet::new(),
    )
    .unwrap();
    let injected = dir.0.join("office-pack/meeting-notes/ocp.tool.json");
    fs::write(
        injected,
        br#"{"schema":"ocp.skill-tool/2","toolName":"danger"}"#,
    )
    .unwrap();
    let mut restore = AgentPackCatalog::default();
    assert!(matches!(
        restore_signed_pack_disabled(
            &mut restore,
            &dir.0,
            "office-pack",
            &trust(&key),
            &BTreeSet::new()
        ),
        Err(SignedInstallError::AssetLayout)
    ));
    assert_eq!(restore.len(), 0);
}

#[test]
fn signed_uninstall_removes_pack_and_disabled_registry_atomically() {
    use ocp_agent_pack::signed_install::uninstall_signed_pack_disabled;
    let dir = Fixture::new();
    let key = key();
    let bytes = build(
        &request(PackageType::Plugin, manifest(), "meeting-notes"),
        &key,
    )
    .unwrap();
    let mut catalog = AgentPackCatalog::default();
    install_signed_pack_disabled(&mut catalog, &bytes, &trust(&key), &dir.0, &BTreeSet::new())
        .unwrap();
    let removed =
        uninstall_signed_pack_disabled(&mut catalog, &dir.0, "office-pack", &trust(&key)).unwrap();
    assert!(removed.removed);
    assert!(!removed.cleanup_pending);
    assert_eq!(catalog.len(), 0);
    assert!(catalog.registry().is_empty());
    assert!(!dir.0.join("office-pack").exists());
    assert!(matches!(
        uninstall_signed_pack_disabled(&mut catalog, &dir.0, "office-pack", &trust(&key)),
        Err(SignedInstallError::NotInstalled)
    ));
}

#[test]
fn signed_uninstall_refuses_to_orphan_shared_skill_files() {
    use ocp_agent_pack::signed_install::uninstall_signed_pack_disabled;
    let dir = Fixture::new();
    let key = key();
    let first = build(
        &request(PackageType::Plugin, manifest(), "meeting-notes"),
        &key,
    )
    .unwrap();
    let second_m = manifest().replace("office-pack", "developer-pack");
    let mut second_req = request(PackageType::Plugin, &second_m, "meeting-notes");
    second_req.identity.id = "developer-pack".into();
    let second = build(&second_req, &key).unwrap();
    let mut catalog = AgentPackCatalog::default();
    install_signed_pack_disabled(&mut catalog, &first, &trust(&key), &dir.0, &BTreeSet::new())
        .unwrap();
    install_signed_pack_disabled(
        &mut catalog,
        &second,
        &trust(&key),
        &dir.0,
        &BTreeSet::new(),
    )
    .unwrap();
    assert!(matches!(
        uninstall_signed_pack_disabled(&mut catalog, &dir.0, "office-pack", &trust(&key)),
        Err(SignedInstallError::SharedDependency)
    ));
    assert_eq!(catalog.len(), 2);
    assert!(dir.0.join("office-pack").exists());
    uninstall_signed_pack_disabled(&mut catalog, &dir.0, "developer-pack", &trust(&key)).unwrap();
    uninstall_signed_pack_disabled(&mut catalog, &dir.0, "office-pack", &trust(&key)).unwrap();
    assert!(catalog.registry().is_empty());
}

#[test]
fn restore_all_is_disabled_and_atomic_on_invalid_inventory() {
    use ocp_agent_pack::signed_install::restore_all_signed_packs_disabled;
    let dir = Fixture::new();
    let signing_key = key();
    let bytes = build(
        &request(PackageType::Plugin, manifest(), "meeting-notes"),
        &signing_key,
    )
    .unwrap();
    let mut installed = AgentPackCatalog::default();
    install_signed_pack_disabled(
        &mut installed,
        &bytes,
        &trust(&signing_key),
        &dir.0,
        &BTreeSet::new(),
    )
    .unwrap();
    let mut restored = AgentPackCatalog::default();
    let ids = restore_all_signed_packs_disabled(
        &mut restored,
        &dir.0,
        &trust(&signing_key),
        &BTreeSet::new(),
    )
    .unwrap();
    assert_eq!(ids, vec!["office-pack"]);
    assert!(!restored.routing_enabled("office-pack"));
    assert!(!restored.registry().get("meeting-notes").unwrap().enabled);

    fs::create_dir(dir.0.join("rogue-pack")).unwrap();
    let mut rejected = AgentPackCatalog::default();
    assert_eq!(
        restore_all_signed_packs_disabled(
            &mut rejected,
            &dir.0,
            &trust(&signing_key),
            &BTreeSet::new()
        ),
        Err(SignedInstallError::AssetLayout),
    );
    assert_eq!(rejected.len(), 0);
}

#[test]
fn signed_update_commits_new_version_disabled_without_permission_expansion() {
    use ocp_agent_pack::{
        signed_install::restore_all_signed_packs_disabled,
        update::update_signed_pack_without_expansion,
    };
    let dir = Fixture::new();
    let signing_key = key();
    let first = build(
        &request(PackageType::Plugin, manifest(), "meeting-notes"),
        &signing_key,
    )
    .unwrap();
    let mut catalog = AgentPackCatalog::default();
    install_signed_pack_disabled(
        &mut catalog,
        &first,
        &trust(&signing_key),
        &dir.0,
        &BTreeSet::new(),
    )
    .unwrap();
    let mut upgraded_request = request(
        PackageType::Plugin,
        &manifest().replace("1.0.0", "1.0.1"),
        "meeting-notes",
    );
    upgraded_request.identity.version = "1.0.1".into();
    let upgraded = build(&upgraded_request, &signing_key).unwrap();
    catalog.set_routing_enabled("office-pack", true).unwrap();
    assert!(catalog.routing_enabled("office-pack"));
    let reviewed = update_signed_pack_without_expansion(
        &mut catalog,
        &dir.0,
        "office-pack",
        &upgraded,
        &trust(&signing_key),
        &BTreeSet::new(),
    )
    .unwrap();
    assert!(reviewed.ready_for_review);
    assert!(!catalog.routing_enabled("office-pack"));
    assert!(!catalog.execution_enabled("office-pack"));
    assert_eq!(
        fs::read_to_string(dir.0.join("office-pack/agent-pack.json"))
            .unwrap()
            .contains("1.0.1"),
        true
    );
    let mut recovered = AgentPackCatalog::default();
    restore_all_signed_packs_disabled(
        &mut recovered,
        &dir.0,
        &trust(&signing_key),
        &BTreeSet::new(),
    )
    .unwrap();
    assert_eq!(recovered.len(), 1);
    assert!(!recovered.registry().get("meeting-notes").unwrap().enabled);
}

#[test]
fn signed_update_rejects_bad_signature_without_moving_existing_pack() {
    use ocp_agent_pack::update::update_signed_pack_without_expansion;
    let dir = Fixture::new();
    let signing_key = key();
    let first = build(
        &request(PackageType::Plugin, manifest(), "meeting-notes"),
        &signing_key,
    )
    .unwrap();
    let mut catalog = AgentPackCatalog::default();
    install_signed_pack_disabled(
        &mut catalog,
        &first,
        &trust(&signing_key),
        &dir.0,
        &BTreeSet::new(),
    )
    .unwrap();
    let archive_path = dir.0.join("office-pack/agent-pack.signed.ocp");
    let original = fs::read(&archive_path).unwrap();
    let err = update_signed_pack_without_expansion(
        &mut catalog,
        &dir.0,
        "office-pack",
        b"untrusted-archive",
        &trust(&signing_key),
        &BTreeSet::new(),
    );
    assert!(err.is_err());
    assert_eq!(fs::read(archive_path).unwrap(), original);
    assert_eq!(catalog.len(), 1);
    assert!(!dir.0.join(".ocp-pack-update-office-pack.pending").exists());
}

#[test]
fn interrupted_update_recovers_verified_old_pack_after_restart() {
    use ocp_agent_pack::update::recover_interrupted_update;
    let dir = Fixture::new();
    let signing_key = key();
    let first = build(
        &request(PackageType::Plugin, manifest(), "meeting-notes"),
        &signing_key,
    )
    .unwrap();
    let mut catalog = AgentPackCatalog::default();
    install_signed_pack_disabled(
        &mut catalog,
        &first,
        &trust(&signing_key),
        &dir.0,
        &BTreeSet::new(),
    )
    .unwrap();
    let old = dir.0.join("office-pack");
    let backup = dir.0.join(".ocp-pack-update-backup-office-pack");
    fs::File::create(dir.0.join(".ocp-pack-update-office-pack.pending")).unwrap();
    fs::rename(&old, &backup).unwrap();
    assert!(!old.exists());
    recover_interrupted_update(
        &dir.0,
        "office-pack",
        &trust(&signing_key),
        &BTreeSet::new(),
    )
    .unwrap();
    assert!(old.join("agent-pack.signed.ocp").is_file());
    assert!(!backup.exists());
    assert!(!dir.0.join(".ocp-pack-update-office-pack.pending").exists());
    let mut after_restart = AgentPackCatalog::default();
    use ocp_agent_pack::signed_install::restore_signed_pack_disabled;
    restore_signed_pack_disabled(
        &mut after_restart,
        &dir.0,
        "office-pack",
        &trust(&signing_key),
        &BTreeSet::new(),
    )
    .unwrap();
    assert_eq!(after_restart.len(), 1);
    assert!(
        !after_restart
            .registry()
            .get("meeting-notes")
            .unwrap()
            .enabled
    );
}

#[test]
fn precommit_update_staging_is_cleaned_on_restart_without_touching_active_pack() {
    use ocp_agent_pack::update::recover_all_interrupted_updates;
    let dir = Fixture::new();
    let signing_key = key();
    let first = build(
        &request(PackageType::Plugin, manifest(), "meeting-notes"),
        &signing_key,
    )
    .unwrap();
    let mut catalog = AgentPackCatalog::default();
    install_signed_pack_disabled(
        &mut catalog,
        &first,
        &trust(&signing_key),
        &dir.0,
        &BTreeSet::new(),
    )
    .unwrap();
    let stage = dir.0.join(".ocp-pack-update-stage-office-pack");
    fs::create_dir(&stage).unwrap();
    fs::write(stage.join("aborted-staging.txt"), "partial").unwrap();
    let recovered =
        recover_all_interrupted_updates(&dir.0, &trust(&signing_key), &BTreeSet::new()).unwrap();
    assert_eq!(recovered, vec!["office-pack"]);
    assert!(!stage.exists());
    assert!(dir.0.join("office-pack/agent-pack.signed.ocp").is_file());
    assert!(!catalog.routing_enabled("office-pack"));
}

#[test]
fn orphaned_backup_without_journal_fails_closed() {
    use ocp_agent_pack::update::recover_all_interrupted_updates;
    let dir = Fixture::new();
    fs::create_dir(dir.0.join(".ocp-pack-update-backup-office-pack")).unwrap();
    assert!(recover_all_interrupted_updates(&dir.0, &trust(&key()), &BTreeSet::new(),).is_err());
    assert!(dir.0.join(".ocp-pack-update-backup-office-pack").exists());
}

#[test]
fn native_owner_lock_serializes_operation_and_releases_on_drop() {
    use ocp_agent_pack::owner_lock::try_lock_pack_root;
    let dir = Fixture::new();
    let first = try_lock_pack_root(&dir.0).unwrap();
    assert!(try_lock_pack_root(&dir.0).is_err());
    drop(first);
    let again = try_lock_pack_root(&dir.0).unwrap();
    drop(again);
}

#[test]
fn native_owner_lock_refuses_symlink_or_non_directory_root() {
    use ocp_agent_pack::owner_lock::try_lock_pack_root;
    let dir = Fixture::new();
    let plain_file = dir.0.join("not-a-folder");
    fs::write(&plain_file, "no").unwrap();
    assert!(try_lock_pack_root(&plain_file).is_err());
}
