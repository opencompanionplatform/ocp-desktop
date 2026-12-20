//! Sprint 2 opt-in Kernel-owned native Desktop Approval pipe.
//!
//! This is deliberately separate from the Agent Task wire. A verified Kernel
//! binds a one-shot current-user ACL pipe, pins the *actual Electron MAIN*
//! process PID/start/SID captured by the trusted Launcher, sends an immutable
//! review display, and accepts one nonce+fingerprint-bound choice. Neither
//! renderer IPC nor Agent JSON can create a TrustedBootstrapProcess.
//!
//! Caller MUST re-check its Cloud/OS lease both before and after this exchange;
//! the physical Desktop signoff and Launcher bootstrap remain release gates.
#![forbid(unsafe_code)]

use std::{io, time::Duration};

use interprocess::{
    local_socket::{
        tokio::Listener as AsyncListener, traits::tokio::Listener as _, ListenerOptions,
    },
    os::windows::local_socket::ListenerOptionsExt,
};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time,
};

use crate::{
    host_bootstrap::TrustedBootstrapProcess,
    transport::{agent_private_pipe_security_descriptor, query_windows_agent_peer, socket_name},
};

const FRAME_LIMIT: usize = 4096;
const RESPONSE_LIMIT: usize = 1024;
const MAX_WAIT: Duration = Duration::from_secs(30);

fn deny() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "native approval denied")
}

fn is_uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok_and(|id| id.to_string() == value)
}
fn is_hex(value: &str, count: usize) -> bool {
    value.len() == count
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn bounded(value: &str, limit: usize) -> bool {
    !value.trim().is_empty()
        && value.len() <= limit
        && !value.chars().any(|ch| {
            ch.is_control()
                || matches!(ch,
                    '\u{200e}' | '\u{200f}' | '\u{2028}' | '\u{2029}'
                    | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
                )
        })
}

/// Immutable Kernel-selected fields; the peer may only choose a decision.
/// No body or credential is transmitted to the Native dialog.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeApprovalOffer {
    pub schema: String,
    pub nonce: String,
    pub proposal_id: String,
    pub fingerprint: String,
    pub task_id: String,
    pub risk: String,
    pub action: String,
    pub target: String,
    pub subject: String,
    pub reason: String,
    pub policy_version: String,
    pub expires_at: String,
}
impl NativeApprovalOffer {
    pub fn verify(&self) -> io::Result<()> {
        if self.schema != "ocp.native-approval/1"
            || !is_hex(&self.nonce, 64)
            || !is_uuid(&self.proposal_id)
            || !is_hex(&self.fingerprint, 64)
            || !is_uuid(&self.task_id)
            || self.risk != "R2"
            || self.action != "email.send"
            || !self
                .target
                .to_ascii_lowercase()
                .ends_with("@example.invalid")
            || !bounded(&self.target, 254)
            || !bounded(&self.subject, 160)
            || !bounded(&self.reason, 1024)
            || self.policy_version != "ocp.action-policy/1"
            || !bounded(&self.expires_at, 48)
            || chrono::DateTime::parse_from_rfc3339(&self.expires_at)
                .ok()
                .is_none_or(|expires| {
                    expires <= chrono::Utc::now()
                        || expires > chrono::Utc::now() + chrono::Duration::minutes(15)
                })
        {
            return Err(deny());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeApprovalChoice {
    pub schema: String,
    pub nonce: String,
    pub proposal_id: String,
    pub fingerprint: String,
    pub choice: String,
}
impl NativeApprovalChoice {
    pub fn verify(&self, offer: &NativeApprovalOffer) -> io::Result<()> {
        if self.schema != "ocp.native-choice/1"
            || self.nonce != offer.nonce
            || self.proposal_id != offer.proposal_id
            || self.fingerprint != offer.fingerprint
            || !matches!(self.choice.as_str(), "allow-once" | "deny" | "cancel-task")
        {
            return Err(deny());
        }
        Ok(())
    }
}

/// Construct only from Kernel, using OS entropy, NOT a renderer-generated nonce.
pub fn new_nonce() -> io::Result<String> {
    use std::fmt::Write;
    let mut bytes = zeroize::Zeroizing::new([0u8; 32]);
    getrandom::getrandom(&mut *bytes).map_err(|_| deny())?;
    let mut result = String::with_capacity(64);
    for byte in bytes.iter() {
        write!(&mut result, "{byte:02x}").map_err(|_| deny())?;
    }
    Ok(result)
}

async fn send_offer(
    stream: &mut interprocess::local_socket::tokio::Stream,
    offer: &NativeApprovalOffer,
) -> io::Result<()> {
    let json = serde_json::to_vec(offer).map_err(|_| deny())?;
    if json.is_empty() || json.len() > FRAME_LIMIT {
        return Err(deny());
    }
    stream.write_all(&(json.len() as u32).to_be_bytes()).await?;
    stream.write_all(&json).await?;
    stream.flush().await
}
async fn read_choice(
    stream: &mut interprocess::local_socket::tokio::Stream,
) -> io::Result<NativeApprovalChoice> {
    let mut size = [0u8; 4];
    stream.read_exact(&mut size).await.map_err(|_| deny())?;
    let count = u32::from_be_bytes(size) as usize;
    if count == 0 || count > RESPONSE_LIMIT {
        return Err(deny());
    }
    let mut buffer = vec![0u8; count];
    stream.read_exact(&mut buffer).await.map_err(|_| deny())?;
    serde_json::from_slice(&buffer).map_err(|_| deny())
}

/// Launch-time one-shot OS-protected approval endpoint. A trusted Launcher
/// must pass the *random pipe name* to Electron Main, and separately capture
/// and provide that process's real OS evidence to the Kernel.
pub struct NativeApprovalListener {
    listener: AsyncListener,
}
impl NativeApprovalListener {
    pub fn bind(pipe_name: &str) -> io::Result<Self> {
        if !pipe_name.starts_with("ocp-native-review-")
            || pipe_name.len() != "ocp-native-review-".len() + 32
            || !is_hex(&pipe_name["ocp-native-review-".len()..], 32)
        {
            return Err(deny());
        }
        Ok(Self {
            listener: ListenerOptions::new()
                .name(socket_name(pipe_name)?)
                .security_descriptor(agent_private_pipe_security_descriptor()?)
                .create_tokio()?,
        })
    }

    /// Consuming self forbids reusing this listener for a second approval.
    /// OS peer PID/start/SID proof is checked *before* sending any proposal.
    /// Timeout/EOF/bad frame/wrong process always result in denial.
    pub async fn decide_once(
        self,
        expected_desktop: &TrustedBootstrapProcess,
        offer: &NativeApprovalOffer,
        deadline: Duration,
    ) -> io::Result<NativeApprovalChoice> {
        offer.verify()?;
        if deadline.is_zero() || deadline > MAX_WAIT {
            return Err(deny());
        }
        match time::timeout(deadline, async {
            let mut stream = self.listener.accept().await.map_err(|_| deny())?;
            let actual = query_windows_agent_peer(&stream).map_err(|_| deny())?;
            if actual.process_id() != expected_desktop.process_id()
                || actual.process_start_time() != expected_desktop.process_start_time()
                || actual.os_user_sid() != expected_desktop.owner_sid()
            {
                return Err(deny());
            }
            let current = TrustedBootstrapProcess::from_os_process(expected_desktop.process_id())
                .map_err(|_| deny())?;
            if current.process_start_time() != expected_desktop.process_start_time()
                || current.owner_sid() != expected_desktop.owner_sid()
            {
                return Err(deny());
            }
            send_offer(&mut stream, offer).await.map_err(|_| deny())?;
            let choice = read_choice(&mut stream).await?;
            choice.verify(offer)?;
            Ok(choice)
        })
        .await
        {
            Ok(outcome) => outcome,
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "native approval timed out",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn forged_or_replayed_response_denied() {
        let offer = NativeApprovalOffer {
            schema: "ocp.native-approval/1".into(),
            nonce: "ab".repeat(32),
            proposal_id: uuid::Uuid::new_v4().to_string(),
            fingerprint: "e9".repeat(32),
            task_id: uuid::Uuid::new_v4().to_string(),
            risk: "R2".into(),
            action: "email.send".into(),
            target: "qa@example.invalid".into(),
            subject: "Mock".into(),
            reason: "Offline QA".into(),
            policy_version: "ocp.action-policy/1".into(),
            expires_at: (chrono::Utc::now() + chrono::Duration::minutes(2)).to_rfc3339(),
        };
        offer.verify().unwrap();
        let valid = NativeApprovalChoice {
            schema: "ocp.native-choice/1".into(),
            nonce: offer.nonce.clone(),
            proposal_id: offer.proposal_id.clone(),
            fingerprint: offer.fingerprint.clone(),
            choice: "allow-once".into(),
        };
        valid.verify(&offer).unwrap();
        let mut forged = valid.clone();
        forged.nonce = "cd".repeat(32);
        assert!(forged.verify(&offer).is_err());
        forged = valid.clone();
        forged.fingerprint = "0".repeat(64);
        assert!(forged.verify(&offer).is_err());
        forged = valid.clone();
        forged.choice = "always-allow".into();
        assert!(forged.verify(&offer).is_err());
        let mut tampered = offer.clone();
        tampered.risk = "R0".into();
        assert!(tampered.verify().is_err());
        tampered = offer.clone();
        tampered.target = "real@example.com".into();
        assert!(tampered.verify().is_err());
        assert!(new_nonce().unwrap() != new_nonce().unwrap());
    }
}
