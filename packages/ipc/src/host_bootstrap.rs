//! Sprint 1.1M: experimental, typed, single-use Host -> child bootstrap.
//!
//! This is NOT the interactive Kernel stdin and is NOT the ordinary SEC-040
//! environment variable. A Windows-only current-user pipe is bound BEFORE
//! the child starts. Both endpoints check the connected process's PID,
//! creation time and OS token-owner SID BEFORE a secret frame is sent.
//! This is a building block, not a completed production Agent listener.
#![forbid(unsafe_code)]

use std::{io, time::Duration};

use interprocess::{
    local_socket::{
        tokio::{Listener as AsyncListener, Stream},
        traits::tokio::Listener as _,
        ListenerOptions,
    },
    os::windows::local_socket::ListenerOptionsExt,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time,
};
use zeroize::Zeroizing;

use crate::transport::{
    agent_private_pipe_security_descriptor, query_windows_agent_peer, socket_name,
};

const MAGIC: &[u8; 8] = b"OCPB11M1";
const MAX_FRAME: usize = 1024;
const MAX_DEADLINE: Duration = Duration::from_secs(90);

fn denied() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "host bootstrap denied")
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum BootstrapAudience {
    Kernel = 1,
    RuntimeNativeExtension = 2,
}

impl BootstrapAudience {
    fn from_byte(value: u8) -> io::Result<Self> {
        match value {
            1 => Ok(Self::Kernel),
            2 => Ok(Self::RuntimeNativeExtension),
            _ => Err(denied()),
        }
    }
}

/// Captured from an actually launched process, NOT caller-supplied UI/Task JSON.
#[derive(Clone)]
pub struct TrustedBootstrapProcess {
    pid: u32,
    start: u64,
    sid: String,
}
impl TrustedBootstrapProcess {
    pub fn from_os_process(pid: u32) -> io::Result<Self> {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
        if pid == 0 {
            return Err(denied());
        }
        let mut system = System::new();
        let id = Pid::from_u32(pid);
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[id]),
            true,
            ProcessRefreshKind::everything(),
        );
        let process = system.process(id).ok_or_else(denied)?;
        let sid = process
            .user_id()
            .map(|v| std::ops::Deref::deref(v).to_string())
            .ok_or_else(denied)?;
        Self::from_evidence(pid, process.start_time(), &sid)
    }

    pub fn from_evidence(pid: u32, start: u64, sid: &str) -> io::Result<Self> {
        if pid == 0
            || start == 0
            || !sid.starts_with("S-1-")
            || sid.len() > 192
            || !sid
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b'S' || b == b'-')
        {
            return Err(denied());
        }
        Ok(Self {
            pid,
            start,
            sid: sid.to_owned(),
        })
    }
    pub fn parent_of_current() -> io::Result<Self> {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
        let mut system = System::new();
        let id = Pid::from_u32(std::process::id());
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[id]),
            true,
            ProcessRefreshKind::everything(),
        );
        let parent = system
            .process(id)
            .and_then(|process| process.parent())
            .ok_or_else(denied)?;
        Self::from_os_process(parent.as_u32())
    }

    pub fn process_id(&self) -> u32 {
        self.pid
    }
    pub fn process_start_time(&self) -> u64 {
        self.start
    }
    pub fn owner_sid(&self) -> &str {
        &self.sid
    }

    fn matches(&self, other: &crate::transport::AgentPeerProcessEvidence) -> bool {
        other.process_id() == self.pid
            && other.process_start_time() == self.start
            && other.os_user_sid() == self.sid
    }
}

/// Sensitive one-shot payload; deliberately no Debug, Serialize or Clone.
/// Separate from legacy OCP_IPC_TOKEN. Payload never contains a Cloud bearer.
pub struct HostBootstrapPayload {
    audience: BootstrapAudience,
    agent_pipe: String,
    sec040: Zeroizing<String>,
    agent_server: Option<TrustedBootstrapProcess>,
}
impl HostBootstrapPayload {
    pub fn new(audience: BootstrapAudience, pipe: &str, sec040: &str) -> io::Result<Self> {
        if !(32..=512).contains(&sec040.len())
            || !sec040
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            || pipe.is_empty()
            || pipe.len() > 128
            || !pipe
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        {
            return Err(denied());
        }
        Ok(Self {
            audience,
            agent_pipe: pipe.to_owned(),
            sec040: Zeroizing::new(sec040.to_owned()),
            agent_server: None,
        })
    }

    pub fn with_agent_server(mut self, server: &TrustedBootstrapProcess) -> Self {
        self.agent_server = Some(server.clone());
        self
    }
    pub fn agent_server(&self) -> Option<&TrustedBootstrapProcess> {
        self.agent_server.as_ref()
    }
    pub fn audience(&self) -> BootstrapAudience {
        self.audience
    }
    pub fn agent_pipe(&self) -> &str {
        &self.agent_pipe
    }
    pub fn sec040(&self) -> &str {
        &self.sec040
    }

    fn encode(&self) -> io::Result<Zeroizing<Vec<u8>>> {
        let mut raw = Zeroizing::new(Vec::with_capacity(
            16 + self.agent_pipe.len() + self.sec040.len(),
        ));
        raw.extend_from_slice(MAGIC);
        raw.push(self.audience as u8);
        raw.extend_from_slice(&(self.agent_pipe.len() as u16).to_be_bytes());
        raw.extend_from_slice(&(self.sec040.len() as u16).to_be_bytes());
        let server = self.agent_server.as_ref();
        raw.extend_from_slice(&server.map_or(0, |s| s.pid).to_be_bytes());
        raw.extend_from_slice(&server.map_or(0, |s| s.start).to_be_bytes());
        raw.extend_from_slice(&(server.map_or(0, |s| s.sid.len()) as u16).to_be_bytes());
        raw.extend_from_slice(self.agent_pipe.as_bytes());
        raw.extend_from_slice(self.sec040.as_bytes());
        if let Some(server) = server {
            raw.extend_from_slice(server.sid.as_bytes());
        }
        if raw.len() > MAX_FRAME {
            return Err(denied());
        }
        Ok(raw)
    }

    fn decode(mut raw: Zeroizing<Vec<u8>>, expected: BootstrapAudience) -> io::Result<Self> {
        if raw.len() < 27 || &raw[..8] != MAGIC {
            return Err(denied());
        }
        let audience = BootstrapAudience::from_byte(raw[8])?;
        let pipe_len = u16::from_be_bytes([raw[9], raw[10]]) as usize;
        let secret_len = u16::from_be_bytes([raw[11], raw[12]]) as usize;
        let pid = u32::from_be_bytes(raw[13..17].try_into().map_err(|_| denied())?);
        let start = u64::from_be_bytes(raw[17..25].try_into().map_err(|_| denied())?);
        let sid_len = u16::from_be_bytes([raw[25], raw[26]]) as usize;
        if audience != expected || 27 + pipe_len + secret_len + sid_len != raw.len() {
            return Err(denied());
        }
        // One original sensitive allocation is zeroized on *all* code paths.
        let pipe = std::str::from_utf8(&raw[27..27 + pipe_len])
            .map_err(|_| denied())?
            .to_owned();
        let sec040 = Zeroizing::new(
            std::str::from_utf8(&raw[27 + pipe_len..27 + pipe_len + secret_len])
                .map_err(|_| denied())?
                .to_owned(),
        );
        let sid = std::str::from_utf8(&raw[27 + pipe_len + secret_len..]).map_err(|_| denied())?;
        let identity = if pid == 0 && start == 0 && sid_len == 0 {
            None
        } else {
            Some(TrustedBootstrapProcess::from_evidence(pid, start, sid)?)
        };
        let parsed = Self::new(audience, &pipe, &sec040).map(|mut parsed| {
            parsed.agent_server = identity;
            parsed
        });
        raw.fill(0);
        // The temporary decoded String and frame both zeroize even on validation failure.
        parsed
    }
}

fn valid_deadline(deadline: Duration) -> io::Result<()> {
    if deadline.is_zero() || deadline > MAX_DEADLINE {
        Err(denied())
    } else {
        Ok(())
    }
}

/// Each listener owns only one boot transaction. Consuming self forbids a
/// second publication/replay by construction.
pub struct HostBootstrapPublisher {
    listener: AsyncListener,
}
impl HostBootstrapPublisher {
    /// Must be called while entered into the same Tokio runtime that will
    /// drive publish_once; the Windows async named-pipe reactor requires it.
    pub fn bind(pipe: &str) -> io::Result<Self> {
        let listener = ListenerOptions::new()
            .name(socket_name(pipe)?)
            .security_descriptor(agent_private_pipe_security_descriptor()?)
            .create_tokio()?;
        Ok(Self { listener })
    }

    pub async fn publish_once(
        self,
        expected_child: &TrustedBootstrapProcess,
        payload: &HostBootstrapPayload,
        deadline: Duration,
    ) -> io::Result<()> {
        valid_deadline(deadline)?;
        match time::timeout(deadline, async {
            let mut stream = self.listener.accept().await?;
            let peer = query_windows_agent_peer(&stream).map_err(|_| denied())?;
            if !expected_child.matches(&peer) {
                return Err(denied());
            }
            let encoded = payload.encode()?;
            stream
                .write_all(&(encoded.len() as u32).to_be_bytes())
                .await?;
            stream.write_all(&encoded).await?;
            stream.flush().await?;
            Ok(())
        })
        .await
        {
            Ok(value) => value,
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "host bootstrap timeout",
            )),
        }
    }
}

/// Child verifies the Host's actual OS process identity before reading *any*
/// bootstrap frame; never source expected_host from renderer/Task JSON.
pub async fn receive_once(
    pipe: &str,
    expected_host: &TrustedBootstrapProcess,
    audience: BootstrapAudience,
    deadline: Duration,
) -> io::Result<HostBootstrapPayload> {
    use interprocess::local_socket::traits::tokio::Stream as _;
    valid_deadline(deadline)?;
    let pipe = socket_name(pipe)?;
    match time::timeout(deadline, async {
        let mut stream = Stream::connect(pipe).await?;
        let peer = query_windows_agent_peer(&stream).map_err(|_| denied())?;
        if !expected_host.matches(&peer) {
            return Err(denied());
        }
        let mut len = [0u8; 4];
        stream.read_exact(&mut len).await?;
        let size = u32::from_be_bytes(len) as usize;
        if !(27..=MAX_FRAME).contains(&size) {
            return Err(denied());
        }
        let mut raw = Zeroizing::new(vec![0u8; size]);
        stream.read_exact(&mut raw).await?;
        HostBootstrapPayload::decode(raw, audience)
    })
    .await
    {
        Ok(value) => value,
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "host bootstrap timeout",
        )),
    }
}
