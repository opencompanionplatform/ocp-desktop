use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use ed25519_dalek::{Signer, SigningKey};
use ocp_package_loader::marketplace_trust::{verify, verify_cloud_release, verify_pinned_release};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const CONTEXT: &[u8] = b"OCP-MARKETPLACE-TRUST-V1\0";

fn hex(key: &SigningKey) -> String {
    key.verifying_key()
        .as_bytes()
        .iter()
        .map(|value| format!("{value:02x}"))
        .collect()
}

fn identity(role: &str, key: &SigningKey) -> String {
    format!(
        "ed25519:marketplace-{role}-{:x}",
        Sha256::digest(key.verifying_key().as_bytes())
    )
}

fn envelope(payload: Value, signer: &SigningKey) -> Value {
    let canonical = serde_jcs::to_vec(&payload).unwrap();
    let mut message = CONTEXT.to_vec();
    message.extend_from_slice(&canonical);
    json!({
        "payloadBase64": B64.encode(&canonical),
        "signatureBase64": B64.encode(signer.sign(&message).to_bytes()),
    })
}

fn bundle(revoked_key_ids: Vec<&str>) -> (String, String, i64) {
    // Public deterministic test seeds only. They are not production credentials.
    let root = SigningKey::from_bytes(&[11; 32]);
    let registry = SigningKey::from_bytes(&[12; 32]);
    let revocation = SigningKey::from_bytes(&[13; 32]);
    let creator_a = SigningKey::from_bytes(&[14; 32]);
    let creator_b = SigningKey::from_bytes(&[15; 32]);
    let now = 1_800_000_000_i64;

    let root_id = identity("root", &root);
    let registry_id = identity("publisher-registry", &registry);
    let revocation_id = identity("revocation", &revocation);
    let root_payload = json!({
        "keyId": root_id,
        "publicKeyHex": hex(&root),
        "issuedAt": now - 60,
        "expiresAt": now + 365 * 86_400,
        "trustDomain": "marketplace-release",
        "custody": "offline-root",
    });
    let registry_payload = json!({
        "schema": 1,
        "type": "intermediate",
        "role": "publisher-registry",
        "issuerKeyId": root_payload["keyId"],
        "keyId": registry_id,
        "publicKeyHex": hex(&registry),
        "issuedAt": now - 30,
        "expiresAt": now + 90 * 86_400,
        "trustDomain": "marketplace-release",
    });
    let revocation_payload = json!({
        "schema": 1,
        "type": "intermediate",
        "role": "revocation",
        "issuerKeyId": root_payload["keyId"],
        "keyId": revocation_id,
        "publicKeyHex": hex(&revocation),
        "issuedAt": now - 30,
        "expiresAt": now + 90 * 86_400,
        "trustDomain": "marketplace-release",
    });
    let publisher_a = json!({
        "schema": 1,
        "type": "publisher",
        "issuerKeyId": registry_payload["keyId"],
        "publisherId": "publisher.creator-a",
        "keyId": "ed25519:creator-a-1",
        "publicKeyHex": hex(&creator_a),
        "issuedAt": now - 10,
        "expiresAt": now + 60 * 86_400,
        "trustDomain": "marketplace-release",
    });
    let publisher_b = json!({
        "schema": 1,
        "type": "publisher",
        "issuerKeyId": registry_payload["keyId"],
        "publisherId": "publisher.creator-b",
        "keyId": "ed25519:creator-b-1",
        "publicKeyHex": hex(&creator_b),
        "issuedAt": now - 10,
        "expiresAt": now + 60 * 86_400,
        "trustDomain": "marketplace-release",
    });
    let revocations = json!({
        "schema": 1,
        "type": "revocations",
        "issuerKeyId": revocation_payload["keyId"],
        "sequence": 7,
        "issuedAt": now - 10,
        "expiresAt": now + 86_400,
        "trustDomain": "marketplace-release",
        "revokedKeyIds": revoked_key_ids,
        "revokedPackages": [{"packageId": "character.revoked", "version": "1.0.0"}],
    });
    let bundle = json!({
        "schema": 2,
        "root": root_payload,
        "registryCertificate": envelope(registry_payload, &root),
        "revocationCertificate": envelope(revocation_payload, &root),
        "publisherEndorsements": [
            envelope(publisher_a, &registry),
            envelope(publisher_b, &registry),
        ],
        "revocations": envelope(revocations, &revocation),
    });
    (bundle.to_string(), bundle["root"].to_string(), now)
}

#[test]
fn cloud_release_requires_explicit_profile_and_matching_pin() {
    let (legacy_bundle, legacy_pin, now) = bundle(vec![]);
    let mut candidate: Value = serde_json::from_str(&legacy_bundle).unwrap();
    candidate["root"]["custody"] = json!("online-release");
    let pin = candidate["root"].to_string();
    assert!(verify(&candidate.to_string(), &pin, now).is_err());
    assert!(verify_cloud_release(&legacy_bundle, &legacy_pin, now).is_err());
    assert!(verify_cloud_release(&candidate.to_string(), &legacy_pin, now).is_err());
    assert_eq!(
        verify_cloud_release(&candidate.to_string(), &pin, now)
            .unwrap()
            .publisher_count,
        2
    );
    assert!(verify_cloud_release(&candidate.to_string(), &pin, now + 2 * 86400).is_err());
}

#[test]
fn runtime_profile_is_pinned_and_cloud_floor_is_enforced_even_with_legacy_basic_flag() {
    let (legacy_bundle, legacy_pin, now) = bundle(vec![]);
    let mut candidate: Value = serde_json::from_str(&legacy_bundle).unwrap();
    candidate["root"]["custody"] = json!("online-release");
    let pin = candidate["root"].to_string();
    let data = candidate.to_string();
    assert_eq!(
        verify_pinned_release(&legacy_bundle, &legacy_pin, now, false, None)
            .unwrap()
            .1,
        "marketplace-release"
    );
    assert_eq!(
        verify_pinned_release(&legacy_bundle, &legacy_pin, now, true, None)
            .unwrap()
            .1,
        "store-basic-release"
    );
    assert!(verify_pinned_release(&legacy_bundle, &legacy_pin, now, false, Some(5)).is_err());
    assert!(verify_pinned_release(&data, &legacy_pin, now, false, None).is_err());
    assert!(verify_pinned_release(&data, &pin, now, false, None).is_err());
    assert!(verify_pinned_release(&data, &pin, now, false, Some(4)).is_err());
    assert!(verify_pinned_release(&data, &pin, now, false, Some(8)).is_err());
    let (accepted, mode) = verify_pinned_release(&data, &pin, now, true, Some(7)).unwrap();
    assert_eq!(accepted.sequence, 7);
    assert_eq!(mode, "marketplace-release");
    assert!(verify_pinned_release(&data, &pin, now + 2 * 86400, true, Some(7)).is_err());
}

#[test]
fn production_bundle_accepts_multiple_endorsed_publishers() {
    let (bundle, root, now) = bundle(vec![]);
    let verified = verify(&bundle, &root, now).unwrap();
    assert_eq!(verified.sequence, 7);
    assert_eq!(verified.publisher_count, 2);
    assert!(verified
        .root_key_id
        .starts_with("ed25519:marketplace-root-"));
}

#[test]
fn revoked_creator_key_does_not_disable_unrelated_publishers() {
    let (bundle, root, now) = bundle(vec!["ed25519:creator-a-1"]);
    let verified = verify(&bundle, &root, now).unwrap();
    assert_eq!(verified.publisher_count, 1);
}

#[test]
fn wrong_domain_pin_and_stale_revocations_fail_closed() {
    let (bundle, root, now) = bundle(vec![]);
    let mut wrong_root: Value = serde_json::from_str(&root).unwrap();
    wrong_root["trustDomain"] = "local-beta".into();
    assert!(verify(&bundle, &wrong_root.to_string(), now).is_err());
    assert!(verify(&bundle, &root, now + 2 * 86_400).is_err());
}

#[test]
fn store_basic_accepts_signed_but_stale_revocations_without_disabling_package_signatures() {
    let (bundle_json, pin, now) = bundle(vec![]);
    let stale_now = now + 2 * 86_400;
    // Strict Marketplace profile still rejects the stale list.
    assert!(verify(&bundle_json, &pin, stale_now).is_err());
    let accepted =
        ocp_package_loader::marketplace_trust::verify_store_basic(&bundle_json, &pin, stale_now)
            .expect("Store Basic uses stale signed denylist");
    assert_eq!(accepted.sequence, 7);
    assert!(accepted.revocation_stale);
    assert_eq!(accepted.publisher_count, 2);
}

#[test]
fn store_basic_stale_denylist_still_revokes_keys_and_rejects_forged_signatures() {
    let (revoked_json, pin, now) = bundle(vec!["ed25519:creator-a-1"]);
    let accepted = ocp_package_loader::marketplace_trust::verify_store_basic(
        &revoked_json,
        &pin,
        now + 2 * 86_400,
    )
    .expect("Stale signed key revocation is still enforced");
    assert_eq!(accepted.publisher_count, 1);

    let mut tampered: Value = serde_json::from_str(&revoked_json).unwrap();
    tampered["revocations"]["signatureBase64"] = json!(B64.encode([0_u8; 64]));
    assert!(ocp_package_loader::marketplace_trust::verify_store_basic(
        &tampered.to_string(),
        &pin,
        now + 2 * 86_400,
    )
    .is_err());
}

#[test]
fn real_2026_staging_bundle_is_store_basic_compatible_but_strict_rejects_expiry() {
    let data = include_str!("../../../config/marketplace-trust/staging/marketplace-bundle.json");
    let pin = include_str!("../../../config/marketplace-trust/staging/marketplace-root.json");
    let now = 1_794_180_000_i64; // 2026-11-09 UTC, after signed revocation expiry
    assert!(ocp_package_loader::marketplace_trust::verify_staging(data, pin, now).is_err());
    let result = ocp_package_loader::marketplace_trust::verify_staging_store_basic(data, pin, now)
        .expect("Staging Store Basic retains signed verified publishers");
    assert_eq!(result.sequence, 1);
    assert!(result.revocation_stale);
    assert!(result.publisher_count > 0);
}

#[test]
fn real_2026_production_fixture_stale_revocation_is_not_an_install_blocker() {
    let data = include_str!("../../../config/marketplace-trust/production/marketplace-bundle.json");
    let pin = include_str!("../../../config/marketplace-trust/production/marketplace-root.json");
    let now = 1_794_180_000_i64; // 2026-11-09 UTC
    assert!(ocp_package_loader::marketplace_trust::verify(data, pin, now).is_err());
    let result = ocp_package_loader::marketplace_trust::verify_store_basic(data, pin, now)
        .expect("Production fixture has signed root, live publisher roles, stale revocations");
    assert_eq!(result.sequence, 3);
    assert!(result.revocation_stale);
    assert!(result.publisher_count > 0);
}

#[test]
fn store_basic_rejects_stale_registry_and_publisher_authority() {
    let (bundle_json, pin, now) = bundle(vec![]);
    assert!(ocp_package_loader::marketplace_trust::verify_store_basic(
        &bundle_json,
        &pin,
        now + 91 * 86_400,
    )
    .is_err());
    let mut wrong_pin: Value = serde_json::from_str(&pin).unwrap();
    wrong_pin["publicKeyHex"] = "0".repeat(64).into();
    assert!(ocp_package_loader::marketplace_trust::verify_store_basic(
        &bundle_json,
        &wrong_pin.to_string(),
        now + 2 * 86_400,
    )
    .is_err());
}

#[test]
fn revoking_a_trust_role_key_invalidates_the_whole_chain() {
    let (clean_bundle, root, now) = bundle(vec![]);
    let root_id = serde_json::from_str::<Value>(&clean_bundle).unwrap()["root"]["keyId"]
        .as_str()
        .unwrap()
        .to_owned();
    let (revoked_bundle, revoked_root, revoked_now) = bundle(vec![&root_id]);
    assert_eq!(root, revoked_root);
    assert_eq!(now, revoked_now);
    assert!(verify(&revoked_bundle, &root, now).is_err());
}
