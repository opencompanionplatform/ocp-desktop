//! QA ONLY: deterministic synthetic Marketplace staging trust fixtures.
//! No private keys written; no live Store, production signing or publish.
#![forbid(unsafe_code)]
#[cfg(not(debug_assertions))]
compile_error!("QA fixture generation must not ship");
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use ed25519_dalek::{Signer, SigningKey};
use ocp_package_builder::{build, AssetInput, BuildRequest, PackageIdentity, PackageType};
use ocp_package_loader::marketplace_trust::verify_staging;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    time::{SystemTime, UNIX_EPOCH},
};
const CONTEXT: &[u8] = b"OCP-MARKETPLACE-TRUST-V1\0";
fn key(value: u8) -> SigningKey {
    SigningKey::from_bytes(&[value; 32])
}
fn hex(k: &SigningKey) -> String {
    k.verifying_key()
        .as_bytes()
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}
fn id(role: &str, k: &SigningKey) -> String {
    format!(
        "ed25519:marketplace-{role}-{:x}",
        Sha256::digest(k.verifying_key().as_bytes())
    )
}
fn sign(p: Value, k: &SigningKey) -> Value {
    let bytes = serde_jcs::to_vec(&p).unwrap();
    let mut message = CONTEXT.to_vec();
    message.extend_from_slice(&bytes);
    json!({"payloadBase64":B64.encode(bytes),"signatureBase64":B64.encode(k.sign(&message).to_bytes())})
}
fn archive(version: &str) -> Vec<u8> {
    let pack = "plugin.qa-pack";
    let skill = "meeting-notes";
    let m = format!(
        r#"{{"schema":"ocp.agent-pack/1","packId":"{pack}","version":"{version}","skills":["{skill}"]}}"#
    );
    let assets=vec![
 AssetInput{path:"assets/agent-pack.json".into(),bytes:m.into_bytes()},
 AssetInput{path:format!("assets/skills/{skill}/SKILL.md"),bytes:b"---\nname: meeting-notes\ndescription: QA test only.\n---\n# QA\n".to_vec()},
 AssetInput{path:format!("assets/skills/{skill}/ocp.skill.json"),bytes:br#"{"schema":"ocp.skill/1","skillId":"meeting-notes","execution":{"backend":"prompt-only"}}"#.to_vec()}
 ];
    build(
        &BuildRequest {
            identity: PackageIdentity {
                id: pack.into(),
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
        &key(13),
    )
    .unwrap()
}
fn main() {
    assert_eq!(
        env::args().count(),
        1,
        "QA fixture generator takes no outside paths"
    );
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let directory = env::temp_dir().join(format!(
        "ocp-s5-marketplace-fixture-{}-{now}",
        std::process::id()
    ));
    fs::create_dir_all(&directory).unwrap();
    let root = key(11);
    let registry = key(12);
    let revocation = key(14);
    let publisher = key(13);
    let domain = "marketplace-staging";
    let root_id = id("root", &root);
    let reg_id = id("publisher-registry", &registry);
    let rev_id = id("revocation", &revocation);
    let pin = json!({"keyId":root_id,"publicKeyHex":hex(&root),"issuedAt":now-86400,"expiresAt":now+90*86400,"trustDomain":domain,"custody":"online-staging"});
    let registry_payload = json!({"schema":1,"type":"intermediate","role":"publisher-registry","issuerKeyId":pin["keyId"],"keyId":reg_id,"publicKeyHex":hex(&registry),"issuedAt":now-3600,"expiresAt":now+60*86400,"trustDomain":domain});
    let rev_payload = json!({"schema":1,"type":"intermediate","role":"revocation","issuerKeyId":pin["keyId"],"keyId":rev_id,"publicKeyHex":hex(&revocation),"issuedAt":now-3600,"expiresAt":now+60*86400,"trustDomain":domain});
    let pub_payload = json!({"schema":1,"type":"publisher","issuerKeyId":registry_payload["keyId"],"publisherId":"ocp.test","keyId":"ed25519:s5-qa","publicKeyHex":hex(&publisher),"issuedAt":now-600,"expiresAt":now+30*86400,"trustDomain":domain});
    let revoked = json!({"schema":1,"type":"revocations","issuerKeyId":rev_payload["keyId"],"sequence":1,"issuedAt":now-60,"expiresAt":now+3*86400,"trustDomain":domain,"revokedKeyIds":[],"revokedPackages":[]});
    let bundle = json!({"schema":2,"root":pin,"registryCertificate":sign(registry_payload,&root),"revocationCertificate":sign(rev_payload,&root),"publisherEndorsements":[sign(pub_payload,&registry)],"revocations":sign(revoked,&revocation)});
    let root_json = bundle["root"].to_string();
    let bundle_json = bundle.to_string();
    let verified =
        verify_staging(&bundle_json, &root_json, now).expect("synthetic root pin verification");
    assert_eq!(verified.publisher_count, 1);
    fs::write(directory.join("pinned-staging-root.json"), root_json).unwrap();
    fs::write(directory.join("qa-staging-bundle.json"), bundle_json).unwrap();
    fs::write(directory.join("qa-pack-v1.ocp"), archive("1.0.0")).unwrap();
    fs::write(directory.join("qa-pack-v2.ocp"), archive("1.0.1")).unwrap();
    println!("QA_FIXTURE_DIR={}", directory.display());
    println!("QA_STAGING_CHAIN=PASS; PRODUCTION_KEYS_USED=false; STORED_PRIVATE_KEYS=false");
}
