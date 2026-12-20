//! OS local-socket binding — ADR-0005 tier 2, RUNTIME_API §4.
//!
//! The core listens on a local socket (Unix domain socket / Windows named
//! pipe) and the runtime connects to it. This module is only the transport;
//! the framing + handshake + envelope validation come from the protocol layer
//! (crate root) and run unchanged over the returned streams.
//!
//! Peer authentication (SEC-040) in the alpha is the per-session token
//! handshake ([`crate::accept_handshake`] / [`crate::client_handshake`]): the
//! core mints a token at runtime launch (out-of-band, e.g. a 0600 file) and
//! only a peer presenting it completes the handshake. OS peer-credential
//! checks (SO_PEERCRED / named-pipe client identity, RUNTIME_API §4.1) are a
//! defense-in-depth follow-up; the token gate is sufficient and portable now.
//!
//! Cross-platform local sockets come from `interprocess` (CODING_STANDARD
//! dependency policy): std has Unix domain sockets but no Windows named pipes,
//! and re-implementing named pipes would need first-party `unsafe` FFI, which
//! SEC-042 forbids.

use std::{io, thread, time::Duration};

#[cfg(all(windows, feature = "agent-peer-windows"))]
use interprocess::local_socket::traits::StreamCommon;
#[cfg(windows)]
use interprocess::local_socket::GenericFilePath;
#[cfg(not(windows))]
use interprocess::local_socket::GenericNamespaced;
use interprocess::local_socket::{prelude::*, ListenerOptions, Stream as LocalStream};
#[cfg(all(windows, feature = "agent-peer-windows"))]
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

#[cfg(windows)]
use interprocess::os::windows::{
    local_socket::ListenerOptionsExt, security_descriptor::SecurityDescriptor,
};
#[cfg(windows)]
use widestring::U16CString;

use crate::{
    accept_handshake, accept_handshake_hello, client_handshake, client_handshake_with_intent,
    Hello, IpcError,
};

/// A connected local-socket stream. Implements `Read + Write`, so every
/// protocol-layer function (`send_envelope`, `recv_envelope`, framing) works
/// over it directly.
pub type Connection = LocalStream;

/// Bound receive waits so embedders can stop worker threads before unloading
/// the runtime module. This is especially important for Windows named pipes:
/// a detached thread must not remain blocked in Read while a GDExtension DLL
/// is being unloaded.
pub fn set_receive_timeout(connection: &Connection, timeout: Option<Duration>) -> io::Result<()> {
    connection.set_recv_timeout(timeout)
}

#[cfg(windows)]
fn local_pipe_security_descriptor() -> io::Result<SecurityDescriptor> {
    // The pipe remains local-only via interprocess' PIPE_REJECT_REMOTE_CLIENTS;
    // the protocol token is the actual peer authorization gate.  Use the
    // broad local access instead of OW because elevated/non-elevated processes
    // can have different owner SIDs on the same desktop. The pipe transport
    // rejects remote clients, and the protocol token remains mandatory.
    let sddl = U16CString::from_str("D:(A;;GA;;;WD)")
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid local pipe SDDL"))?;
    SecurityDescriptor::deserialize(&sddl)
}

/// S1.1K: experimental Agent pipe permits the active Windows account and
/// SYSTEM only; no Everyone group. Does not modify the legacy pipe.
///
/// WARNING: a same-user process can still attempt a connection. SEC-040,
/// OS-derived peer SID and Cloud-verified account are required later.
#[cfg(all(windows, feature = "agent-peer-windows"))]
pub(crate) fn agent_private_pipe_security_descriptor() -> io::Result<SecurityDescriptor> {
    let current_pid = Pid::from_u32(std::process::id());
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[current_pid]),
        true,
        ProcessRefreshKind::everything(),
    );
    let sid = system
        .process(current_pid)
        .and_then(|process| process.user_id())
        .map(|value| std::ops::Deref::deref(value).to_string())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Agent private-pipe owner SID unavailable",
            )
        })?;
    if sid.len() > 192
        || !sid.starts_with("S-1-")
        || sid
            .chars()
            .any(|ch| !(ch.is_ascii_digit() || ch == '-' || ch == 'S'))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Agent private-pipe owner SID invalid",
        ));
    }
    // Protected DACL: no inherited ACEs, no Everyone group.
    let sddl = U16CString::from_str(format!("D:P(A;;GA;;;SY)(A;;GA;;;{sid})"))
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Agent pipe ACL invalid"))?;
    SecurityDescriptor::deserialize(&sddl)
}

/// Build the platform socket name. On Windows this becomes a named pipe
/// (`\\.\pipe\<name>`); on Unix an abstract/namespaced socket. Callers pass a
/// stable identifier such as `"ocp-runtime"`.
pub(crate) fn socket_name(name: &str) -> io::Result<interprocess::local_socket::Name<'static>> {
    #[cfg(windows)]
    return format!(r#"\\.\pipe\{name}"#)
        .to_fs_name::<GenericFilePath>()
        .map(|n| n.into_owned());

    #[cfg(not(windows))]
    name.to_string()
        .to_ns_name::<GenericNamespaced>()
        .map(|n| n.into_owned())
}

/// Agent-only Windows named-pipe evidence produced after SEC-040. This is
/// NOT an OCP user/profile authorization: a trusted host must separately map
/// the OS SID to an account/profile and bind the connection lifetime.
///
/// Uses safe interprocess + sysinfo wrappers; there is no first-party unsafe
/// FFI. PID is re-checked around process-token SID extraction to reduce
/// reuse risk; do not expose a production Agent endpoint before a complete
/// peer-handle/credential race audit and profile authorization tests.
#[cfg(all(windows, feature = "agent-peer-windows"))]
#[derive(Clone, PartialEq, Eq)]
pub struct AgentPeerProcessEvidence {
    process_id: u32,
    os_user_sid: String,
    process_start_time: u64,
}
#[cfg(all(windows, feature = "agent-peer-windows"))]
impl std::fmt::Debug for AgentPeerProcessEvidence {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AgentPeerProcessEvidence")
            .field("process_id", &self.process_id)
            .field("os_user_sid", &"[REDACTED]")
            .field("process_start_time", &self.process_start_time)
            .finish()
    }
}
#[cfg(all(windows, feature = "agent-peer-windows"))]
impl AgentPeerProcessEvidence {
    #[must_use]
    pub fn process_id(&self) -> u32 {
        self.process_id
    }
    #[must_use]
    pub fn os_user_sid(&self) -> &str {
        &self.os_user_sid
    }
    #[must_use]
    pub fn process_start_time(&self) -> u64 {
        self.process_start_time
    }
}

#[cfg(all(windows, feature = "agent-peer-windows"))]
pub(crate) fn query_windows_agent_peer(
    conn: &impl StreamCommon,
) -> io::Result<AgentPeerProcessEvidence> {
    let peer_pid = || {
        conn.peer_creds()
            .ok()
            .and_then(|credentials| credentials.pid())
    };
    let process_id = peer_pid().filter(|pid| *pid != 0).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "named-pipe peer PID unavailable",
        )
    })?;
    let pid = Pid::from_u32(process_id);
    // Only refresh the connected client's PID, not the entire process table.
    // This is never executed on idle or on the existing shared IPC route.
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::everything(),
    );
    let process = system
        .process(pid)
        .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "named-pipe peer exited"))?;
    let sid = process
        .user_id()
        .map(|uid| std::ops::Deref::deref(uid).to_string())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Windows peer token SID unavailable",
            )
        })?;
    let start_time = process.start_time();
    if !sid.starts_with("S-1-") || sid.len() > 192 || start_time == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Windows peer identity invalid",
        ));
    }
    // The connection still needs to identify the same process. There remains
    // a handle/PID reuse threat to audit before any production endpoint.
    if peer_pid() != Some(process_id) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "peer process changed",
        ));
    }
    // Re-query to detect process owner/start-time changes after initial PID lookup.
    // This narrows the PID-reuse race; a dedicated handle audit is still required.
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::everything(),
    );
    let same_identity = system.process(pid).is_some_and(|current| {
        current.start_time() == start_time
            && current
                .user_id()
                .is_some_and(|uid| std::ops::Deref::deref(uid).to_string() == sid)
    });
    if !same_identity || peer_pid() != Some(process_id) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "named-pipe peer process identity changed",
        ));
    }
    Ok(AgentPeerProcessEvidence {
        process_id,
        os_user_sid: sid,
        process_start_time: start_time,
    })
}

/// Core side: bind the local socket and listen. Fails if another process holds
/// the name (a second core, or a stale socket).
pub struct Listener {
    inner: interprocess::local_socket::Listener,
}

impl Listener {
    /// Bind `name` for incoming runtime connections.
    pub fn bind(name: &str) -> io::Result<Self> {
        let options = ListenerOptions::new().name(socket_name(name)?);
        #[cfg(windows)]
        let options = options.security_descriptor(local_pipe_security_descriptor()?);
        let listener = options.create_sync()?;
        Ok(Self { inner: listener })
    }

    /// Experimental Agent-only pipe. Explicitly feature-gated with a
    /// current-user/SYSTEM-only security descriptor.
    #[cfg(all(windows, feature = "agent-peer-windows"))]
    pub fn bind_agent_private(name: &str) -> io::Result<Self> {
        let listener = ListenerOptions::new()
            .name(socket_name(name)?)
            .security_descriptor(agent_private_pipe_security_descriptor()?)
            .create_sync()?;
        Ok(Self { inner: listener })
    }

    /// Accept one raw connection (unauthenticated). Prefer
    /// [`Listener::accept_authenticated`] on the real path.
    pub fn accept(&self) -> io::Result<Connection> {
        self.inner.accept()
    }

    /// Accept a connection and run the SEC-040 token handshake before handing
    /// it back. On handshake failure the connection is dropped (closed) and the
    /// error returned — the caller keeps serving other peers.
    pub fn accept_authenticated(&self, token: &str) -> Result<Connection, IpcError> {
        let mut conn = self.inner.accept()?;
        accept_handshake(&mut conn, token)?;
        Ok(conn)
    }

    /// S1.1G opt-in **Agent-only** acceptance path. Existing callers continue
    /// to use accept_authenticated(_hello) unchanged. Requires SEC-040 first,
    /// then OS-derived PID and session; any failure closes the connection.
    /// PID/session alone are **not** sufficient to authorize an OCP profile:
    /// verified owner SID/profile mapping is a separate mandatory gate.
    #[cfg(all(windows, feature = "agent-peer-windows"))]
    pub fn accept_authenticated_agent_peer(
        &self,
        token: &str,
    ) -> Result<(Connection, AgentPeerProcessEvidence), IpcError> {
        let mut conn = self.inner.accept()?;
        accept_handshake(&mut conn, token)?;
        let evidence = query_windows_agent_peer(&conn)?;
        Ok((conn, evidence))
    }

    /// Like [`Listener::accept_authenticated`], but also returns the peer's
    /// `Hello` so the server can route on its declared `intent`.
    pub fn accept_authenticated_hello(&self, token: &str) -> Result<(Connection, Hello), IpcError> {
        let mut conn = self.inner.accept()?;
        let hello = accept_handshake_hello(&mut conn, token)?;
        Ok((conn, hello))
    }
}

/// Runtime side: connect to the core's local socket.
///
/// Windows named-pipe creation and the first client connect can race during
/// process startup. Retry only transient readiness errors; authentication is
/// still required before a connection is returned to callers.
pub fn connect(name: &str) -> io::Result<Connection> {
    const ATTEMPTS: usize = 20;
    const RETRY_DELAY: Duration = Duration::from_millis(10);
    let socket = socket_name(name)?;
    for attempt in 0..ATTEMPTS {
        match LocalStream::connect(socket.clone()) {
            Ok(connection) => return Ok(connection),
            Err(error)
                if attempt + 1 < ATTEMPTS
                    && matches!(
                        error.kind(),
                        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
                    ) =>
            {
                thread::sleep(RETRY_DELAY)
            }
            Err(error) => return Err(error),
        }
    }
    unreachable!("the final connect attempt always returns")
}

/// Connect and complete the SEC-040 handshake, presenting `token`.
pub fn connect_authenticated(name: &str, token: &str) -> Result<Connection, IpcError> {
    let mut conn = connect(name)?;
    client_handshake(&mut conn, token)?;
    Ok(conn)
}

/// Connect, declaring a connection intent ([`crate::INTENT_SUBSCRIBE`] /
/// [`crate::INTENT_PUBLISH`]) in the handshake.
pub fn connect_authenticated_with_intent(
    name: &str,
    token: &str,
    intent: &str,
) -> Result<Connection, IpcError> {
    let mut conn = connect(name)?;
    client_handshake_with_intent(&mut conn, token, Some(intent))?;
    Ok(conn)
}
