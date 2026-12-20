//! Separate task-store key domain. NEVER reuses ocp-memory profile keys.
use ocp_agent_runtime::AgentError;
use std::collections::HashMap;
use zeroize::{Zeroize, ZeroizeOnDrop};

pub const TASK_KEY_SERVICE: &str = "ocp-agent-task-store";

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct TaskKey {
    bytes: [u8; 32],
}
impl TaskKey {
    pub fn generate() -> Result<Self, AgentError> {
        let mut bytes = [0u8; 32];
        getrandom::getrandom(&mut bytes)
            .map_err(|_| AgentError::Backend("OS random source unavailable".into()))?;
        Ok(Self { bytes })
    }
    pub fn from_hex(hex: &str) -> Option<Self> {
        if hex.len() != 64 {
            return None;
        }
        let mut bytes = [0u8; 32];
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
        }
        Some(Self { bytes })
    }
    /// Transient SQLCipher raw-key representation. Never print or log it.
    pub(crate) fn to_hex(&self) -> String {
        let mut out = String::with_capacity(64);
        for b in &self.bytes {
            use std::fmt::Write as _;
            write!(&mut out, "{b:02x}").expect("hex");
        }
        out
    }
}
pub trait TaskKeyStore {
    fn load(&self, profile: &str) -> Result<Option<TaskKey>, AgentError>;
    fn store(&mut self, profile: &str, key: &TaskKey) -> Result<(), AgentError>;
    /// Low-level credential revocation only. Never treat this as profile purge:
    /// the caller must first quiesce work and verify encrypted files/sidecars.
    fn revoke(&mut self, profile: &str) -> Result<(), AgentError>;
}
#[derive(Default)]
pub struct InMemoryTaskKeyStore {
    keys: HashMap<String, TaskKey>,
}
impl InMemoryTaskKeyStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}
impl TaskKeyStore for InMemoryTaskKeyStore {
    fn revoke(&mut self, profile: &str) -> Result<(), AgentError> {
        self.keys.remove(profile);
        Ok(())
    }
    fn load(&self, profile: &str) -> Result<Option<TaskKey>, AgentError> {
        Ok(self.keys.get(profile).cloned())
    }
    fn store(&mut self, profile: &str, key: &TaskKey) -> Result<(), AgentError> {
        self.keys.insert(profile.to_owned(), key.clone());
        Ok(())
    }
}

/// Real OS-keystore adapter. Fixed service namespace distinct from ocp-memory.
pub struct OsTaskKeyStore;
impl OsTaskKeyStore {
    fn entry(profile: &str) -> Result<keyring::v1::Entry, AgentError> {
        keyring::v1::Entry::new(TASK_KEY_SERVICE, profile)
            .map_err(|_| AgentError::Backend("task keystore entry unavailable".into()))
    }
}
impl TaskKeyStore for OsTaskKeyStore {
    fn revoke(&mut self, profile: &str) -> Result<(), AgentError> {
        match Self::entry(profile)?.delete_credential() {
            Ok(()) | Err(keyring::v1::Error::NoEntry) => Ok(()),
            Err(_) => Err(AgentError::Backend(
                "task keystore revocation failed".into(),
            )),
        }
    }
    fn load(&self, profile: &str) -> Result<Option<TaskKey>, AgentError> {
        match Self::entry(profile)?.get_password() {
            Ok(hex) => TaskKey::from_hex(&hex)
                .map(Some)
                .ok_or_else(|| AgentError::Backend("task keystore key corrupted".into())),
            Err(keyring::v1::Error::NoEntry) => Ok(None),
            Err(_) => Err(AgentError::Backend("task keystore read failed".into())),
        }
    }
    fn store(&mut self, profile: &str, key: &TaskKey) -> Result<(), AgentError> {
        Self::entry(profile)?
            .set_password(&key.to_hex())
            .map_err(|_| AgentError::Backend("task keystore write failed".into()))
    }
}
