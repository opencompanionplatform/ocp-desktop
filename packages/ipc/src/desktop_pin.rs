//! Sprint 2: OS-authenticated Launcher -> Kernel Desktop MAIN process pin.
//! Independent of Agent Task/Runtime IPC; carries process evidence only.
//! The Launcher MUST derive the Desktop PID from the actual Runtime child
//! process and fixed expected executable. No sender-provided identity accepted.
#![forbid(unsafe_code)]
use crate::{
    host_bootstrap::TrustedBootstrapProcess,
    transport::{agent_private_pipe_security_descriptor, query_windows_agent_peer, socket_name},
};
use interprocess::{
    local_socket::{
        tokio::{Listener as AsyncListener, Stream},
        traits::tokio::Listener as _,
        ListenerOptions,
    },
    os::windows::local_socket::ListenerOptionsExt,
};
use std::{io, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time,
};
const MAGIC: &[u8; 8] = b"OCPDESP1";
// Only a Kernel peer that fully parsed and OS-verified the Desktop process
// may return this bounded proof-of-validation. Flush alone is not delivery.
const VERIFIED_ACK: &[u8; 8] = b"OCPDACK1";
const MAX_FRAME: usize = 320;
const MAX_WAIT: Duration = Duration::from_secs(90);
fn deny() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "desktop pin denied")
}
fn matches(
    expected: &TrustedBootstrapProcess,
    peer: &crate::transport::AgentPeerProcessEvidence,
) -> bool {
    expected.process_id() == peer.process_id()
        && expected.process_start_time() == peer.process_start_time()
        && expected.owner_sid() == peer.os_user_sid()
}
fn verified_child(
    desktop: &TrustedBootstrapProcess,
    runtime: &TrustedBootstrapProcess,
) -> io::Result<()> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let mut system = System::new();
    let ids = [
        Pid::from_u32(desktop.process_id()),
        Pid::from_u32(runtime.process_id()),
    ];
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&ids),
        true,
        ProcessRefreshKind::everything(),
    );
    let child = system.process(ids[0]).ok_or_else(deny)?;
    let parent = system.process(ids[1]).ok_or_else(deny)?;
    if child.parent() != Some(ids[1])
        || child.start_time() != desktop.process_start_time()
        || parent.start_time() != runtime.process_start_time()
        || desktop.owner_sid() != runtime.owner_sid()
        || child.user_id().map(|u| u.to_string()).as_deref() != Some(desktop.owner_sid())
    {
        return Err(deny());
    }
    Ok(())
}
pub struct HostDesktopPinPublisher {
    listener: AsyncListener,
}
impl HostDesktopPinPublisher {
    pub fn bind(pipe: &str) -> io::Result<Self> {
        Ok(Self {
            listener: ListenerOptions::new()
                .name(socket_name(pipe)?)
                .security_descriptor(agent_private_pipe_security_descriptor()?)
                .create_tokio()?,
        })
    }
    /// One-use Launcher publisher; Kernel must be its OS-pinned consumer.
    pub async fn publish_once(
        self,
        kernel: &TrustedBootstrapProcess,
        runtime: &TrustedBootstrapProcess,
        desktop: &TrustedBootstrapProcess,
        approval_pipe: &str,
        deadline: Duration,
    ) -> io::Result<()> {
        if deadline.is_zero()
            || deadline > MAX_WAIT
            || !approval_pipe.starts_with("ocp-native-review-")
            || approval_pipe.len() != 50
            || !approval_pipe["ocp-native-review-".len()..]
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(deny());
        }
        verified_child(desktop, runtime)?;
        time::timeout(deadline, async {
            let mut conn = self.listener.accept().await.map_err(|_| deny())?;
            let peer = query_windows_agent_peer(&conn).map_err(|_| deny())?;
            if !matches(kernel, &peer) {
                return Err(deny());
            }
            verified_child(desktop, runtime)?;
            let sid = desktop.owner_sid().as_bytes();
            let label = approval_pipe.as_bytes();
            let mut frame = Vec::with_capacity(27 + sid.len() + label.len());
            frame.extend_from_slice(MAGIC);
            frame.extend_from_slice(&desktop.process_id().to_be_bytes());
            frame.extend_from_slice(&desktop.process_start_time().to_be_bytes());
            frame.extend_from_slice(&(sid.len() as u16).to_be_bytes());
            frame.extend_from_slice(&(label.len() as u16).to_be_bytes());
            frame.extend_from_slice(sid);
            frame.extend_from_slice(label);
            if frame.len() > MAX_FRAME {
                return Err(deny());
            }
            conn.write_all(&(frame.len() as u32).to_be_bytes())
                .await
                .map_err(|_| deny())?;
            conn.write_all(&frame).await.map_err(|_| deny())?;
            conn.flush().await.map_err(|_| deny())?;
            let mut ack = [0u8; 8];
            conn.read_exact(&mut ack).await.map_err(|_| deny())?;
            if &ack != VERIFIED_ACK {
                return Err(deny());
            }
            Ok(())
        })
        .await
        .map_err(|_| deny())?
    }
}
#[derive(Clone)]
pub struct PinnedDesktop {
    process: TrustedBootstrapProcess,
    approval_pipe: String,
}
impl PinnedDesktop {
    pub fn process(&self) -> &TrustedBootstrapProcess {
        &self.process
    }
    pub fn approval_pipe(&self) -> &str {
        &self.approval_pipe
    }
    pub fn still_verified_child_of(&self, runtime: &TrustedBootstrapProcess) -> bool {
        verified_child(&self.process, runtime).is_ok()
    }
}
/// Kernel connects to a pipe bound by its OS-proven Launcher parent.
/// It checks the claimed Desktop PID/start/SID and Runtime parentage again.
pub async fn receive_once(
    pipe: &str,
    launcher: &TrustedBootstrapProcess,
    runtime: &TrustedBootstrapProcess,
    deadline: Duration,
) -> io::Result<PinnedDesktop> {
    receive_once_with_accept(pipe, launcher, runtime, deadline, |_| Ok(())).await
}

/// The Kernel can withhold the authenticated ACK until its verified process
/// proof has been committed into its own protected in-memory pin registry.
/// If accept rejects, the Launcher cannot claim the pin was stored.
pub async fn receive_once_with_accept<F>(
    pipe: &str,
    launcher: &TrustedBootstrapProcess,
    runtime: &TrustedBootstrapProcess,
    deadline: Duration,
    accept: F,
) -> io::Result<PinnedDesktop>
where
    F: FnOnce(&PinnedDesktop) -> io::Result<()>,
{
    use interprocess::local_socket::traits::tokio::Stream as _;
    if deadline.is_zero() || deadline > MAX_WAIT {
        return Err(deny());
    }
    time::timeout(deadline, async {
        // Launcher binds its dedicated reactor after Kernel startup.
        // Retry rendezvous only, within the overall timeout; never bypass
        // the strict Launcher OS process identity check below.
        let mut conn = loop {
            match Stream::connect(socket_name(pipe)?).await {
                Ok(connected) => break connected,
                Err(_) => time::sleep(Duration::from_millis(100)).await,
            }
        };
        let peer = query_windows_agent_peer(&conn).map_err(|_| deny())?;
        if !matches(launcher, &peer) {
            return Err(deny());
        }
        let mut header = [0u8; 4];
        conn.read_exact(&mut header).await.map_err(|_| deny())?;
        let size = u32::from_be_bytes(header) as usize;
        if !(25..=MAX_FRAME).contains(&size) {
            return Err(deny());
        }
        let mut buf = vec![0u8; size];
        conn.read_exact(&mut buf).await.map_err(|_| deny())?;
        if &buf[..8] != MAGIC {
            return Err(deny());
        }
        let pid = u32::from_be_bytes(buf[8..12].try_into().map_err(|_| deny())?);
        let start = u64::from_be_bytes(buf[12..20].try_into().map_err(|_| deny())?);
        let sidlen = u16::from_be_bytes([buf[20], buf[21]]) as usize;
        let pipelen = u16::from_be_bytes([buf[22], buf[23]]) as usize;
        if 24 + sidlen + pipelen != size {
            return Err(deny());
        }
        let sid = std::str::from_utf8(&buf[24..24 + sidlen]).map_err(|_| deny())?;
        let label = std::str::from_utf8(&buf[24 + sidlen..]).map_err(|_| deny())?;
        if !label.starts_with("ocp-native-review-")
            || label.len() != 50
            || !label["ocp-native-review-".len()..]
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(deny());
        }
        let desktop = TrustedBootstrapProcess::from_evidence(pid, start, sid)?;
        verified_child(&desktop, runtime)?;
        let pinned = PinnedDesktop {
            process: desktop,
            approval_pipe: label.into(),
        };
        // ACK follows the Kernel's validated, explicit acceptance callback;
        // a failed registry lock or rejected child never gets an ACK.
        accept(&pinned)?;
        conn.write_all(VERIFIED_ACK).await.map_err(|_| deny())?;
        conn.flush().await.map_err(|_| deny())?;
        Ok(pinned)
    })
    .await
    .map_err(|_| deny())?
}

#[cfg(all(test, windows, feature = "agent-native-approval"))]
mod verified_ack_tests {
    use super::*;
    use interprocess::local_socket::traits::tokio::Stream as _;
    use std::process::Command;

    #[tokio::test]
    async fn launcher_cannot_claim_kernel_verified_delivery_without_ack() {
        let mut child = Command::new("node")
            .args(["-e", "setTimeout(()=>{},4000)"])
            .spawn()
            .expect("QA child process unavailable");
        let runtime = TrustedBootstrapProcess::from_os_process(std::process::id()).unwrap();
        let desktop = TrustedBootstrapProcess::from_os_process(child.id()).unwrap();
        let label = format!("ocp-agent-desktop-pin-{}", uuid::Uuid::new_v4().simple());
        let approval = format!("ocp-native-review-{}", uuid::Uuid::new_v4().simple());
        let publisher = HostDesktopPinPublisher::bind(&label).unwrap();
        let sender = publisher.publish_once(
            &runtime,
            &runtime,
            &desktop,
            &approval,
            Duration::from_secs(2),
        );
        let receiver = async {
            let mut conn = Stream::connect(socket_name(&label).unwrap()).await.unwrap();
            let mut header = [0u8; 4];
            conn.read_exact(&mut header).await.unwrap();
            let size = u32::from_be_bytes(header) as usize;
            assert!((25..=MAX_FRAME).contains(&size));
            let mut frame = vec![0; size];
            conn.read_exact(&mut frame).await.unwrap();
            // Reading the bytes alone is not a verified Kernel acceptance.
            drop(conn);
        };
        let (result, _) = tokio::join!(sender, receiver);
        assert!(
            result.is_err(),
            "flush alone must never count as verified Kernel delivery"
        );
        let _ = child.kill();
        let _ = child.wait();
    }
}
