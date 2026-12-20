//! Independent Windows Credential Manager key custody for Action Review.
//! Caller MUST authenticate owner via Cloud /v1/me and SID via SEC-040 before
//! calling this. No wire/renderer-controlled owner, SID or filesystem path.
use crate::{durable::EncryptedActionLedger, ReviewError};
#[cfg(windows)]
use std::path::PathBuf;
#[cfg(any(windows, test))]
use zeroize::Zeroizing;

#[cfg(any(windows, test))]
const REVIEW_KEY_SERVICE: &str = "ocp-agent-action-review-v1";

#[cfg(any(windows, test))]
fn parse_key(hex: &str) -> Result<Zeroizing<[u8; 32]>, ReviewError> {
    if hex.len() != 64 {
        return Err(ReviewError::Denied);
    }
    let mut key = Zeroizing::new([0u8; 32]);
    for (index, part) in key.iter_mut().enumerate() {
        let range = index * 2..index * 2 + 2;
        *part = u8::from_str_radix(hex.get(range).ok_or(ReviewError::Denied)?, 16)
            .map_err(|_| ReviewError::Denied)?;
    }
    if key.iter().all(|b| *b == 0) {
        return Err(ReviewError::Denied);
    }
    Ok(key)
}

#[cfg(any(windows, test))]
fn encode_key(key: &[u8; 32]) -> Zeroizing<String> {
    use std::fmt::Write;
    let mut encoded = Zeroizing::new(String::with_capacity(64));
    for byte in key {
        write!(encoded, "{byte:02x}").expect("write to String");
    }
    encoded
}

/// Opens a per-Cloud-owner, per-Windows-SID encrypted audit database. The key
/// namespace is independent from Memory and Agent Task Store. A missing OS
/// credential for an existing database is an error: never silently re-key.
///
/// This is a low-level privileged Kernel facility, NOT proof of an authenticated
/// session. The Kernel MUST supply its independently verified owner and peer SID.
#[cfg(windows)]
pub fn open_for_verified_windows_principal(
    owner: &str,
    windows_sid: &str,
) -> Result<EncryptedActionLedger, ReviewError> {
    let id = uuid::Uuid::parse_str(owner).map_err(|_| ReviewError::Denied)?;
    if id.is_nil()
        || !windows_sid.starts_with("S-1-")
        || windows_sid.len() > 160
        || !windows_sid
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err(ReviewError::Denied);
    }
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(ReviewError::Denied)?);
    if !root.is_absolute() {
        return Err(ReviewError::Denied);
    }
    let directory = root
        .join("Open Companion Platform")
        .join("action-review-v1");
    std::fs::create_dir_all(&directory).map_err(|_| ReviewError::Denied)?;
    let file = directory.join(format!("{id}.db"));
    let entry = keyring::v1::Entry::new(REVIEW_KEY_SERVICE, &format!("{windows_sid}:{id}"))
        .map_err(|_| ReviewError::Denied)?;
    let key = match entry.get_password() {
        Ok(text) => parse_key(&Zeroizing::new(text))?,
        Err(keyring::v1::Error::NoEntry) => {
            if file.exists() {
                // A missing key for an old encrypted file is NOT a new profile.
                return Err(ReviewError::Denied);
            }
            let mut random = Zeroizing::new([0u8; 32]);
            getrandom::getrandom(&mut *random).map_err(|_| ReviewError::Denied)?;
            entry
                .set_password(&encode_key(&random))
                .map_err(|_| ReviewError::Denied)?;
            // A concurrent creator might have modified the credential.
            let persisted = parse_key(&Zeroizing::new(
                entry.get_password().map_err(|_| ReviewError::Denied)?,
            ))?;
            if *persisted != *random {
                return Err(ReviewError::Denied);
            }
            random
        }
        Err(_) => return Err(ReviewError::Denied),
    };
    EncryptedActionLedger::open(&file, owner, &key)
}

/// QA forensic audit entrypoint. Unlike the production writer this never
/// creates a directory, credential, or SQLCipher database, nor migrates data.
/// Only an independently verified Kernel/QA owner+Windows SID may call it.
#[cfg(windows)]
pub fn open_existing_read_only_for_verified_windows_principal(
    owner: &str,
    windows_sid: &str,
) -> Result<EncryptedActionLedger, ReviewError> {
    let id = uuid::Uuid::parse_str(owner).map_err(|_| ReviewError::Denied)?;
    if id.is_nil()
        || !windows_sid.starts_with("S-1-")
        || windows_sid.len() > 160
        || !windows_sid
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err(ReviewError::Denied);
    }
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(ReviewError::Denied)?);
    if !root.is_absolute() {
        return Err(ReviewError::Denied);
    }
    let file = root
        .join("Open Companion Platform")
        .join("action-review-v1")
        .join(format!("{id}.db"));
    if !file.is_file() {
        return Err(ReviewError::NotFound);
    }
    let entry = keyring::v1::Entry::new(REVIEW_KEY_SERVICE, &format!("{windows_sid}:{id}"))
        .map_err(|_| ReviewError::Denied)?;
    let key = parse_key(&Zeroizing::new(
        entry.get_password().map_err(|_| ReviewError::Denied)?,
    ))?;
    EncryptedActionLedger::open_existing_read_only(&file, owner, &key)
}

#[cfg(not(windows))]
pub fn open_existing_read_only_for_verified_windows_principal(
    _owner: &str,
    _windows_sid: &str,
) -> Result<EncryptedActionLedger, ReviewError> {
    Err(ReviewError::Denied)
}

#[cfg(not(windows))]
pub fn open_for_verified_windows_principal(
    _owner: &str,
    _windows_sid: &str,
) -> Result<EncryptedActionLedger, ReviewError> {
    Err(ReviewError::Denied)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_credentials_fail_closed() {
        assert!(parse_key("short").is_err());
        assert!(parse_key(&"00".repeat(32)).is_err());
        let input = [19u8; 32];
        assert_eq!(*parse_key(&encode_key(&input)).unwrap(), input);
        assert_ne!(REVIEW_KEY_SERVICE, ocp_agent_task_key_service_stub());
    }
    fn ocp_agent_task_key_service_stub() -> &'static str {
        "ocp-agent-task-store"
    }
}
