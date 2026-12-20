//! Windows user-bound DPAPI reader for a private Electron-Main-only command.
//! The disk-backed Runtime bridge stores ONLY ciphertext + a UUID. The
//! decrypted plaintext is available solely inside this trusted native bridge.
#![cfg(all(windows, feature = "agent-task-preview"))]
use base64::{engine::general_purpose::STANDARD, Engine as _};
use sha2::{Digest, Sha256};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB},
};
use zeroize::{Zeroize, Zeroizing};

const MAX_CIPHERTEXT_B64: usize = 12_000;
const MAX_PLAINTEXT_BYTES: usize = 6_000;

fn account_entropy(binding: &str) -> Result<Zeroizing<Vec<u8>>, &'static str> {
    if binding.len() != 64
        || !binding
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err("invalid Cloud account binding");
    }
    Ok(Zeroizing::new(Sha256::digest(binding.as_bytes()).to_vec()))
}

/// Protect notes in the Native credential broker with Win32 DPAPI under
/// the current Windows user. The base64 is safe for disk-backed commands;
/// the plaintext is sent to this trusted broker over owner-only private IPC.
pub(crate) fn protect_notes(value: &str, account_binding: &str) -> Result<String, &'static str> {
    use windows_sys::Win32::Security::Cryptography::CryptProtectData;
    if value.is_empty() || value.len() > MAX_PLAINTEXT_BYTES || value.contains('\0') {
        return Err("invalid agent notes");
    }
    let mut entropy = account_entropy(account_binding)?;
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: entropy.len() as u32,
        pbData: entropy.as_mut_ptr(),
    };
    let mut plain = Zeroizing::new(value.as_bytes().to_vec());
    let input = CRYPT_INTEGER_BLOB {
        cbData: plain.len() as u32,
        pbData: plain.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: the owned input bytes stay live and Windows returns a LocalFree
    // allocation. No machine-wide DPAPI scope or encryption key export.
    let ok = unsafe {
        CryptProtectData(
            &input,
            std::ptr::null(),
            &entropy_blob,
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 || output.pbData.is_null() {
        return Err("Windows user DPAPI unavailable");
    }
    let encoded = if output.cbData >= 16 && output.cbData as usize <= 9000 {
        // SAFETY: output.cbData was populated by the successful Win32 call.
        let bytes = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) };
        Ok(STANDARD.encode(bytes))
    } else {
        Err("invalid encrypted notes length")
    };
    // SAFETY: the ciphertext is allocated by Win32 LocalAlloc.
    unsafe {
        LocalFree(output.pbData.cast());
    }
    encoded
}

/// Accept ONLY the broker-issued Windows DPAPI ciphertext blob. Electron
/// safeStorage/Chromium uses a different envelope and is NOT interoperable.
pub(crate) fn decrypt_notes(
    encoded: &str,
    account_binding: &str,
) -> Result<Zeroizing<String>, &'static str> {
    if encoded.is_empty()
        || encoded.len() > MAX_CIPHERTEXT_B64
        || !encoded
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
    {
        return Err("invalid protected Agent notes");
    }
    let mut entropy = account_entropy(account_binding)?;
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: entropy.len() as u32,
        pbData: entropy.as_mut_ptr(),
    };
    let mut cipher = Zeroizing::new(
        STANDARD
            .decode(encoded)
            .map_err(|_| "invalid DPAPI base64")?,
    );
    if cipher.len() < 16 || cipher.len() > 9_000 {
        return Err("invalid DPAPI blob length");
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: cipher.len() as u32,
        pbData: cipher.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: input is a mutable owned buffer kept alive for the duration of
    // CryptUnprotectData; output memory is owned by Win32 and must be freed
    // via LocalFree. Explicit UI_FORBIDDEN prevents interactive credential UI.
    let success = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            &entropy_blob,
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if success == 0 || output.pbData.is_null() {
        return Err("DPAPI user binding/decryption rejected");
    }
    let result = if output.cbData > 0 && output.cbData as usize <= MAX_PLAINTEXT_BYTES {
        // SAFETY: the successful Win32 call allocated exactly cbData bytes;
        // copy them immediately into Rust-owned zeroizing memory.
        let plain = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) };
        let owned = Zeroizing::new(plain.to_vec());
        std::str::from_utf8(&owned)
            .ok()
            .filter(|text| !text.trim().is_empty() && !text.contains('\0'))
            .map(|s| Zeroizing::new(s.to_owned()))
            .ok_or("invalid decrypted meeting notes")
    } else {
        Err("decrypted notes exceed allowed size")
    };
    // SAFETY: output was allocated by CryptUnprotectData. We wipe the raw
    // plaintext buffer before freeing it with its designated Windows API.
    unsafe {
        if output.cbData > 0 {
            std::ptr::write_bytes(output.pbData, 0, output.cbData as usize);
        }
        LocalFree(output.pbData.cast());
    }
    cipher.zeroize();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn same_user_dpapi_round_trip_wrong_account_and_corruption_denial() {
        let sample = "Summary: ความปลอดภัยในโรงงาน";
        let account_a = "a".repeat(64);
        let account_b = "b".repeat(64);
        let encrypted = protect_notes(sample, &account_a).unwrap();
        assert_eq!(
            decrypt_notes(&encrypted, &account_a).unwrap().as_str(),
            sample
        );
        assert!(
            decrypt_notes(&encrypted, &account_b).is_err(),
            "DPAPI ciphertext must be cryptographically bound to the Cloud account"
        );
        let mut tampered = STANDARD.decode(&encrypted).unwrap();
        let middle = tampered.len() / 2;
        tampered[middle] ^= 0x5a;
        assert!(decrypt_notes(&STANDARD.encode(tampered), &account_a).is_err());
        assert!(decrypt_notes("Summary: plaintext", &account_a).is_err());
        assert!(protect_notes(sample, "forged").is_err());
    }
}
