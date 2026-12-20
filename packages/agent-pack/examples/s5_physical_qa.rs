//! Disposable Windows signed Agent Pack OS-process QA, NOT a release tool.
#![forbid(unsafe_code)]
#[cfg(not(debug_assertions))]
compile_error!("QA runner must never ship in a release build");
use ed25519_dalek::SigningKey;
use ocp_agent_pack::{
    catalog::AgentPackCatalog,
    owner_lock::try_lock_pack_root,
    signed_install::{
        install_signed_pack_disabled, restore_all_signed_packs_disabled,
        uninstall_signed_pack_disabled,
    },
    update::{recover_all_interrupted_updates, update_signed_pack_without_expansion},
};
use ocp_package_builder::{build, AssetInput, BuildRequest, PackageIdentity, PackageType};
use ocp_package_loader::TrustStore;
use std::{
    collections::BTreeSet,
    env, fs,
    path::Path,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};
const ID: &str = "plugin.qa-pack";
fn key() -> SigningKey {
    SigningKey::from_bytes(&[13; 32])
}
fn trust() -> TrustStore {
    let mut t = TrustStore::new();
    t.add_publisher_key(
        "ed25519:s5-qa".into(),
        "ocp.test".into(),
        key().verifying_key(),
    );
    t
}
fn signed(version: &str) -> Vec<u8> {
    let m = format!(
        r#"{{"schema":"ocp.agent-pack/1","packId":"{ID}","version":"{version}","skills":["meeting-notes"]}}"#
    );
    let assets=vec![
 AssetInput{path:"assets/agent-pack.json".into(),bytes:m.into_bytes()},
 AssetInput{path:"assets/skills/meeting-notes/SKILL.md".into(),bytes:b"---\nname: meeting-notes\ndescription: Isolated QA.\n---\n# QA\n".to_vec()},
 AssetInput{path:"assets/skills/meeting-notes/ocp.skill.json".into(),bytes:br#"{"schema":"ocp.skill/1","skillId":"meeting-notes","execution":{"backend":"prompt-only"}}"#.to_vec()}];
    build(
        &BuildRequest {
            identity: PackageIdentity {
                id: ID.into(),
                version: version.into(),
                package_type: PackageType::Plugin,
                publisher_id: "ocp.test".into(),
                key_id: "ed25519:s5-qa".into(),
                license: "Apache-2.0".into(),
                entry: "assets/agent-pack.json".into(),
            },
            asset_paths: assets.iter().map(|a| a.path.clone()).collect(),
            assets,
        },
        &key(),
    )
    .unwrap()
}
fn restore(root: &Path) -> AgentPackCatalog {
    let mut c = AgentPackCatalog::default();
    assert_eq!(
        restore_all_signed_packs_disabled(&mut c, root, &trust(), &BTreeSet::new()).unwrap(),
        vec![ID.to_owned()]
    );
    assert!(!c.routing_enabled(ID) && !c.execution_enabled(ID));
    assert!(!c.registry().get("meeting-notes").unwrap().enabled);
    c
}
fn child(qa: &Path, action: &str) {
    let root = qa.join("packs");
    let _guard = try_lock_pack_root(&root).unwrap();
    match action {
        "install" => {
            let mut c = AgentPackCatalog::default();
            let r = install_signed_pack_disabled(
                &mut c,
                &fs::read(qa.join("v1.ocp")).unwrap(),
                &trust(),
                &root,
                &BTreeSet::new(),
            )
            .unwrap();
            assert_eq!(r.review.pack_id, ID);
            assert!(!c.routing_enabled(ID));
        }
        "restart" => {
            restore(&root);
        }
        "tamper" => {
            let mut c = restore(&root);
            let path = root.join(ID).join("agent-pack.signed.ocp");
            let original = fs::read(&path).unwrap();
            assert!(update_signed_pack_without_expansion(
                &mut c,
                &root,
                ID,
                b"corrupt",
                &trust(),
                &BTreeSet::new()
            )
            .is_err());
            assert_eq!(fs::read(&path).unwrap(), original);
        }
        "update" => {
            let mut c = restore(&root);
            update_signed_pack_without_expansion(
                &mut c,
                &root,
                ID,
                &fs::read(qa.join("v2.ocp")).unwrap(),
                &trust(),
                &BTreeSet::new(),
            )
            .unwrap();
            assert!(!c.routing_enabled(ID));
            assert!(fs::read_to_string(root.join(ID).join("agent-pack.json"))
                .unwrap()
                .contains("1.0.1"));
        }
        "crash" => {
            let journal = root.join(format!(".ocp-pack-update-{ID}.pending"));
            fs::File::create_new(&journal).unwrap().sync_all().unwrap();
            fs::rename(
                root.join(ID),
                root.join(format!(".ocp-pack-update-backup-{ID}")),
            )
            .unwrap();
        }
        "recover" => {
            assert_eq!(
                recover_all_interrupted_updates(&root, &trust(), &BTreeSet::new()).unwrap(),
                vec![ID.to_owned()]
            );
            restore(&root);
        }
        "uninstall" => {
            let mut c = restore(&root);
            assert!(
                uninstall_signed_pack_disabled(&mut c, &root, ID, &trust())
                    .unwrap()
                    .removed
            );
            assert!(!root.join(ID).exists());
        }
        "empty" => {
            let mut c = AgentPackCatalog::default();
            assert!(
                restore_all_signed_packs_disabled(&mut c, &root, &trust(), &BTreeSet::new())
                    .unwrap()
                    .is_empty()
            );
        }
        _ => panic!("invalid phase"),
    }
    println!("[S5-QA] {action} PASS");
}
fn main() {
    let args: Vec<_> = env::args().collect();
    if args.len() == 4 && args[1] == "--qa-child" {
        child(Path::new(&args[2]), &args[3]);
        return;
    }
    assert_eq!(
        args.len(),
        1,
        "No user-supplied or production installation paths are allowed"
    );
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let qa = env::temp_dir().join(format!("ocp-s5-native-qa-{}-{ts}", std::process::id()));
    fs::create_dir_all(qa.join("packs")).unwrap();
    fs::write(qa.join("v1.ocp"), signed("1.0.0")).unwrap();
    fs::write(qa.join("v2.ocp"), signed("1.0.1")).unwrap();
    let phases = [
        "install",
        "restart",
        "tamper",
        "update",
        "restart",
        "crash",
        "recover",
        "uninstall",
        "empty",
    ];
    let mut results = vec![];
    for phase in phases {
        let o = Command::new(env::current_exe().unwrap())
            .arg("--qa-child")
            .arg(&qa)
            .arg(phase)
            .output()
            .unwrap();
        let ok = o.status.success();
        println!("[{}] {phase}", if ok { "PASS" } else { "FAIL" });
        if !ok {
            eprintln!(
                "{}\n{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            );
        }
        results.push(serde_json::json!({"phase":phase,"passed":ok}));
        if !ok {
            break;
        }
    }
    let ok = results.len() == phases.len() && results.iter().all(|r| r["passed"] == true);
    let report = serde_json::json!({"schema":"ocp.s5-native-qa/1","testOnly":true,"storeStagingTested":false,"guiTested":false,"windowsOsProcessTests":results,"allPassed":ok,"arch":env::consts::ARCH});
    let dest = qa.join("results.json");
    fs::write(&dest, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    println!(
        "EVIDENCE={}\nS5_NATIVE_OS_QA={}",
        dest.display(),
        if ok { "PASS" } else { "FAIL" }
    );
    if !ok {
        std::process::exit(1)
    }
}
