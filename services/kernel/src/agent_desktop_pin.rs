//! Opt-in Launcher-authenticated Electron MAIN process pin.
//! No Task route, no receipt and no action is unlocked by this proof alone.
#![forbid(unsafe_code)]
#![allow(dead_code)]
use ocp_ipc::{
    desktop_pin::{self, PinnedDesktop},
    host_bootstrap::TrustedBootstrapProcess,
};
use std::{
    sync::{Mutex, OnceLock},
    thread,
    time::Duration,
};

static PIN: OnceLock<Mutex<Option<(PinnedDesktop, TrustedBootstrapProcess)>>> = OnceLock::new();

/// The Kernel does NOT trust a PID or approval pipe from an Agent/Renderer.
/// One Launcher-parent authenticated one-shot control pipe provides both.
pub(crate) fn start(runtime: TrustedBootstrapProcess) -> Result<(), String> {
    let pipe = match std::env::var("OCP_AGENT_DESKTOP_PIN_PIPE") {
        Ok(p)
            if p.starts_with("ocp-agent-desktop-pin-")
                && p.len() == "ocp-agent-desktop-pin-".len() + 32
                && p["ocp-agent-desktop-pin-".len()..]
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()) =>
        {
            p
        }
        _ => return Err("untrusted Desktop process pin startup".into()),
    };
    let launcher = TrustedBootstrapProcess::parent_of_current()
        .map_err(|_| "Launcher OS process identity unavailable")?;
    let cell = PIN.get_or_init(|| Mutex::new(None));
    if cell
        .lock()
        .map_err(|_| "Desktop pin lock poisoned")?
        .is_some()
    {
        return Err("Desktop already pinned".into());
    }
    thread::Builder::new()
        .name("ocp-kernel-desktop-pin".into())
        .spawn(move || {
            let Ok(reactor) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            let outcome = reactor.block_on(desktop_pin::receive_once_with_accept(
                &pipe,
                &launcher,
                &runtime,
                Duration::from_secs(90),
                |verified| {
                    if !verified.still_verified_child_of(&runtime) {
                        return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
                    }
                    let mut guard =
                        PIN.get().expect("initialized").lock().map_err(|_| {
                            std::io::Error::from(std::io::ErrorKind::PermissionDenied)
                        })?;
                    if guard.is_some() {
                        return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
                    }
                    *guard = Some((verified.clone(), runtime.clone()));
                    Ok(())
                },
            ));
            if outcome.is_err() {
                // A lost ACK or interrupted transport must never leave a
                // usable Desktop pin in the Kernel after Launcher rejection.
                if let Some(cell) = PIN.get() {
                    if let Ok(mut guard) = cell.lock() {
                        guard.take();
                    }
                }
            }
        })
        .map_err(|_| "Desktop proof worker unavailable".to_owned())?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn install_disposable_os_verified_qa_pin(
    pin: PinnedDesktop,
    runtime: TrustedBootstrapProcess,
) -> bool {
    if !pin.still_verified_child_of(&runtime) {
        return false;
    }
    let cell = PIN.get_or_init(|| Mutex::new(None));
    match cell.lock() {
        Ok(mut guard) => {
            *guard = Some((pin, runtime));
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
pub(crate) fn clear_disposable_qa_pin() {
    if let Some(cell) = PIN.get() {
        if let Ok(mut guard) = cell.lock() {
            guard.take();
        }
    }
}

pub(crate) fn trusted_desktop() -> Option<PinnedDesktop> {
    let guard = PIN.get()?.lock().ok()?;
    let (desktop, runtime) = guard.as_ref()?;
    desktop
        .still_verified_child_of(runtime)
        .then(|| desktop.clone())
}
