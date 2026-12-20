//! S1.1N: a second private Windows Host -> Kernel process-identity update.
//!
//! Launcher cannot know Runtime PID/start/SID during the Kernel's initial
//! bootstrap because it has not spawned Runtime yet. This separate one-shot
//! channel carries ONLY OS process evidence, never Cloud credentials, SEC-040,
//! Task data or a profileId. This proof alone cannot authorize any Agent Task.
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

use crate::host_bootstrap::TrustedBootstrapProcess;
use crate::transport::{
    agent_private_pipe_security_descriptor, query_windows_agent_peer, socket_name,
};

const MAGIC: &[u8; 8] = b"OCPR11N1";
const MAX_FRAME: usize = 256;
const MAX_WAIT: Duration = Duration::from_secs(90);

fn deny() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "runtime process pin denied",
    )
}
fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "runtime process pin timeout")
}
fn validate_timeout(timeout: Duration) -> io::Result<()> {
    if timeout.is_zero() || timeout > MAX_WAIT {
        Err(deny())
    } else {
        Ok(())
    }
}

fn os_matches(
    expected: &TrustedBootstrapProcess,
    peer: &crate::transport::AgentPeerProcessEvidence,
) -> bool {
    expected.process_id() == peer.process_id()
        && expected.process_start_time() == peer.process_start_time()
        && expected.owner_sid() == peer.os_user_sid()
}

pub struct HostRuntimePinPublisher {
    listener: AsyncListener,
}
impl HostRuntimePinPublisher {
    /// Must be bound inside the same Tokio reactor that sends the frame.
    pub fn bind(pipe: &str) -> io::Result<Self> {
        Ok(Self {
            listener: ListenerOptions::new()
                .name(socket_name(pipe)?)
                .security_descriptor(agent_private_pipe_security_descriptor()?)
                .create_tokio()?,
        })
    }

    /// Expected Kernel and actual spawned Runtime must both originate from
    /// Launcher-created OS handles. One publisher is consumed exactly once.
    pub async fn publish_once(
        self,
        kernel: &TrustedBootstrapProcess,
        runtime: &TrustedBootstrapProcess,
        timeout: Duration,
    ) -> io::Result<()> {
        validate_timeout(timeout)?;
        if kernel.owner_sid() != runtime.owner_sid() {
            return Err(deny());
        }
        match time::timeout(timeout, async {
            let mut stream = self.listener.accept().await?;
            let connected = query_windows_agent_peer(&stream).map_err(|_| deny())?;
            if !os_matches(kernel, &connected) {
                return Err(deny());
            }
            // Verify the live runtime has not exited/restarted between Host
            // launch capture and transmission (PID substitution protection).
            let current = TrustedBootstrapProcess::from_os_process(runtime.process_id())
                .map_err(|_| deny())?;
            if current.process_start_time() != runtime.process_start_time()
                || current.owner_sid() != runtime.owner_sid()
            {
                return Err(deny());
            }
            let sid = runtime.owner_sid().as_bytes();
            let mut frame = Vec::with_capacity(22 + sid.len());
            frame.extend_from_slice(MAGIC);
            frame.extend_from_slice(&runtime.process_id().to_be_bytes());
            frame.extend_from_slice(&runtime.process_start_time().to_be_bytes());
            frame.extend_from_slice(&(sid.len() as u16).to_be_bytes());
            frame.extend_from_slice(sid);
            if frame.len() > MAX_FRAME {
                return Err(deny());
            }
            stream
                .write_all(&(frame.len() as u32).to_be_bytes())
                .await?;
            stream.write_all(&frame).await?;
            stream.flush().await?;
            Ok(())
        })
        .await
        {
            Ok(value) => value,
            Err(_) => Err(timed_out()),
        }
    }
}

/// Kernel revalidates that the connected sender is its actual Launcher
/// parent before consuming the typed process identity. After parsing, it
/// reopens OS process metadata and checks PID/start/SID again.
pub async fn receive_once(
    pipe: &str,
    expected_launcher: &TrustedBootstrapProcess,
    timeout: Duration,
) -> io::Result<TrustedBootstrapProcess> {
    use interprocess::local_socket::traits::tokio::Stream as _;
    validate_timeout(timeout)?;
    match time::timeout(timeout, async {
        let mut stream = Stream::connect(socket_name(pipe)?).await?;
        let sender = query_windows_agent_peer(&stream).map_err(|_| deny())?;
        if !os_matches(expected_launcher, &sender) {
            return Err(deny());
        }
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).await.map_err(|_| deny())?;
        let count = u32::from_be_bytes(header) as usize;
        if !(22..=MAX_FRAME).contains(&count) {
            return Err(deny());
        }
        let mut frame = vec![0u8; count];
        stream.read_exact(&mut frame).await.map_err(|_| deny())?;
        if &frame[..8] != MAGIC {
            return Err(deny());
        }
        let pid = u32::from_be_bytes(frame[8..12].try_into().map_err(|_| deny())?);
        let start = u64::from_be_bytes(frame[12..20].try_into().map_err(|_| deny())?);
        let sid_count = u16::from_be_bytes([frame[20], frame[21]]) as usize;
        if sid_count + 22 != frame.len() {
            return Err(deny());
        }
        let sid = std::str::from_utf8(&frame[22..]).map_err(|_| deny())?;
        let trusted = TrustedBootstrapProcess::from_evidence(pid, start, sid)?;
        if trusted.owner_sid() != expected_launcher.owner_sid() {
            return Err(deny());
        }
        let current = TrustedBootstrapProcess::from_os_process(pid).map_err(|_| deny())?;
        if current.process_start_time() != start || current.owner_sid() != sid {
            return Err(deny());
        }
        Ok(trusted)
    })
    .await
    {
        Ok(result) => result,
        Err(_) => Err(timed_out()),
    }
}
