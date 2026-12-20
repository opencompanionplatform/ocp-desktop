//! Read-only ownership-review evidence, NOT a production trust verifier or installer.
//! The key and publisher must come from a separately reviewed registry record.
use ed25519_dalek::VerifyingKey;
use ocp_package_loader::{load, TrustStore};
use sha2::{Digest, Sha256};
use std::{env, fs};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = env::args().collect();
    if a.len() != 7 {
        return Err("usage: check_publisher_review <archive> <sha256> <id> <version> <publisher> <key-id> (public hex via stdin)".into());
    }
    let hex = std::io::read_to_string(std::io::stdin())?;
    let hex = hex.trim();
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("public-key-format".into());
    }
    let mut raw = [0u8; 32];
    for (i, byte) in raw.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)?;
    }
    let bytes = fs::read(&a[1])?;
    if format!("{:x}", Sha256::digest(&bytes)) != a[2] {
        return Err("published-archive-digest-mismatch".into());
    }
    let mut review_store = TrustStore::new();
    review_store.add_publisher_key(a[6].clone(), a[5].clone(), VerifyingKey::from_bytes(&raw)?);
    let loaded = load(&bytes, &review_store)?;
    let m = loaded.manifest;
    if m.id != a[3] || m.version != a[4] || m.publisher.id != a[5] || m.signature.key_id != a[6] {
        return Err("published-identity-mismatch".into());
    }
    println!("PUBLISHER_REVIEW_SIGNATURE_PASS id={} version={} publisher={} key={} archive_sha256={} PRODUCTION_ENDORSEMENT_REQUIRED", m.id, m.version, m.publisher.id, m.signature.key_id, a[2]);
    Ok(())
}
