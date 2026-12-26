#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("ocp-launcher is supported on Windows only");
}

#[cfg(windows)]
mod windows_launcher {
    #[cfg(feature = "agent-native-approval")]
    use ocp_ipc::desktop_pin::HostDesktopPinPublisher;
    #[cfg(feature = "agent-host-bootstrap")]
    use ocp_ipc::host_bootstrap::{
        BootstrapAudience, HostBootstrapPayload, HostBootstrapPublisher, TrustedBootstrapProcess,
    };
    #[cfg(feature = "agent-host-bootstrap")]
    use ocp_ipc::runtime_pin::HostRuntimePinPublisher;
    use semver::Version;
    use serde::Deserialize;
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;
    use std::env;
    use std::ffi::OsStr;
    use std::fs::{self, OpenOptions};
    use std::io::{self, Read, Write};
    use std::net::{SocketAddr, TcpStream};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, ExitStatus};
    #[cfg(feature = "agent-native-approval")]
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use std::thread;
    use std::time::{Duration, Instant};
    use url::Url;
    use uuid::Uuid;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, SetLastError, ERROR_ALREADY_EXISTS, ERROR_INSUFFICIENT_BUFFER,
        HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, MIB_TCP_STATE_ESTAB,
        TCP_TABLE_OWNER_PID_ALL,
    };
    use windows_sys::Win32::Security::{
        EqualSid, GetTokenInformation, TokenSessionId, TokenUser, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_DWORD,
        REG_OPTION_NON_VOLATILE, REG_SZ,
    };
    use windows_sys::Win32::System::Threading::{
        CreateMutexW, GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
        TerminateProcess, CREATE_NO_WINDOW, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

    const MUTEX_NAME: &str = "Local\\OpenCompanionPlatform.NativeLauncher";
    const MANAGED_ENV: &[&str] = &[
        "OCP_IPC_SOCKET",
        "OCP_IPC_TOKEN",
        "OCP_RUNTIME_INSTANCE_SCOPE",
        "OCP_AGENT_BOOTSTRAP_PIPE",
        "OCP_AGENT_RUNTIME_PIN_PIPE",
        "OCP_AGENT_DESKTOP_PIN_PIPE",
        "OCP_AGENT_NATIVE_APPROVAL_PIPE",
        "OCP_AGENT_NATIVE_APPROVAL_EXPERIMENTAL",
        "OCP_NATIVE_HOST_HANDOFF_PATH",
        "OCP_NATIVE_HOST_EVENT_PATH",
        "OCP_NATIVE_HOST_COMMAND_PATH",
        "OCP_NATIVE_HOST_UI_COMMAND_PATH",
        "OCP_NATIVE_HOST_BUBBLE_PATH",
        "OCP_NATIVE_HOST_TOKEN",
        "OCP_NATIVE_HOST_EMBED",
        "OCP_NATIVE_HOST_SIZE",
        "OCP_NATIVE_HOST_HITBOX",
        "OCP_NATIVE_INTERACTIVE",
        "OCP_NATIVE_PRODUCTION_ENABLED",
        "OCP_PRESENTATION_MODE",
        "OCP_QA_MOVEMENT_UDP",
        "OCP_MOVEMENT_TRANSPORT",
        "OCP_NATIVE_MOVE_UDP_PORT",
        "OCP_QA_ASYNC_SNAPSHOT_IO",
        "OCP_SNAPSHOT_PRODUCER_LEASE",
        "OCP_QA_MOVEMENT_WORKLOAD",
        "OCP_DESKTOP_SHELL_ENABLED",
        "OCP_DESKTOP_SHELL_FUNCTIONAL_ADAPTER",
        "OCP_DESKTOP_SHELL_EXECUTABLE",
        "OCP_DESKTOP_SHELL_ROOT",
        "OCP_DESKTOP_SHELL_USER_DATA",
        "OCP_DATA_ROOT",
        "OCP_STORE_LOOPBACK_ORIGINS",
        "OCP_STORE_BRIDGE_DESCRIPTOR",
        "OCP_STORE_PEER_VERIFIER",
        "OCP_STORE_URL",
        "OCP_UPDATER_EXE",
        "OCP_UPDATE_STAGING_DIR",
        "OCP_UPDATE_APPLY_SCRIPT",
        "OCP_UPDATE_INSTALL_ROOT",
        "OCP_UPDATE_START_SCRIPT",
        "OCP_UPDATE_STATUS_FILE",
        "OCP_UPDATE_HEALTH_FILE",
        "OCP_UPDATE_EXPECTED_VERSION",
        "OCP_UPDATE_TRANSACTION_ID",
        "OCP_UPDATE_PEER_PROCESS_IDS",
        "OCP_UPDATE_MANIFEST_URL",
        "OCP_UPDATE_KEY_ID",
        "OCP_UPDATE_PUBLIC_KEY_B64",
        "OCP_UPDATE_AUTOMATIC_CHECKS",
        "OCP_RUNTIME_VERSION",
        "OCP_HTTPS_PROXY",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "http_proxy",
        "https_proxy",
        "NO_PROXY",
        "no_proxy",
    ];

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct BuildInfo {
        version: Option<String>,
        movement_transport: Option<String>,
        qa_only: Option<bool>,
        publishable: Option<bool>,
        store_origin: Option<String>,
        update_manifest_url: Option<String>,
        update_key_id: Option<String>,
        update_public_key_base64: Option<String>,
        update_preview_manifest_url: Option<String>,
        update_preview_key_id: Option<String>,
        update_preview_public_key_base64: Option<String>,
        default_update_channel: Option<String>,
        automatic_update_checks: Option<bool>,
        stable_update_trust_ready: Option<bool>,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct InstallHandoff {
        package_id: String,
        version: String,
        grant: String,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct AuthHandoff {
        grant: String,
    }

    #[derive(Debug, Clone)]
    struct UpdateConfig {
        manifest_url: Option<String>,
        key_id: Option<String>,
        public_key_base64: Option<String>,
        preview_manifest_url: Option<String>,
        preview_key_id: Option<String>,
        preview_public_key_base64: Option<String>,
        default_channel: String,
        automatic_checks: bool,
        stable_trust_ready: bool,
    }

    fn parse_build_info(raw: &str) -> Result<BuildInfo, String> {
        // PowerShell 5 `Set-Content -Encoding UTF8` and some Windows tooling
        // emit an UTF-8 BOM. JSON permits Unicode text, but serde_json expects
        // the first token rather than U+FEFF. Accept exactly one leading BOM
        // so upgrade metadata remains interoperable without weakening parsing.
        let normalized = raw.strip_prefix('\u{feff}').unwrap_or(raw);
        serde_json::from_str(normalized).map_err(|e| format!("BUILD-INFO.json is invalid: {e}"))
    }

    struct NamedMutex(HANDLE);
    impl Drop for NamedMutex {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    #[derive(Clone)]
    struct Layout {
        root: PathBuf,
        kernel: PathBuf,
        native: PathBuf,
        updater: PathBuf,
        apply_source: PathBuf,
        runtime: PathBuf,
        pck: PathBuf,
        data_root: PathBuf,
        shell_root: PathBuf,
        shell: PathBuf,
        build_info: PathBuf,
        log_root: PathBuf,
        update_root: PathBuf,
        updater_root: PathBuf,
        update_status: PathBuf,
        update_health: PathBuf,
        launcher: PathBuf,
        start_script: PathBuf,
    }

    struct TempFiles {
        paths: Vec<PathBuf>,
    }
    impl Drop for TempFiles {
        fn drop(&mut self) {
            for path in &self.paths {
                let _ = fs::remove_file(path);
            }
        }
    }

    struct LauncherLog {
        path: PathBuf,
    }
    impl LauncherLog {
        fn write(&self, message: impl AsRef<str>) {
            if let Ok(mut file) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
            {
                let _ = writeln!(file, "{}", message.as_ref());
            }
        }
    }

    fn wide(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn show_error(message: &str) {
        let title = wide(OsStr::new("Open Companion Platform"));
        let body = wide(OsStr::new(message));
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                body.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }

    fn acquire_launcher_mutex() -> io::Result<(NamedMutex, bool)> {
        let name = wide(OsStr::new(MUTEX_NAME));
        // CreateMutexW only defines the last-error value when it opens an
        // existing mutex. Clear inherited thread state first, otherwise an
        // unrelated earlier Win32 call can be misread as ERROR_ALREADY_EXISTS
        // and strand a fresh launcher in its second-instance wait path.
        unsafe { SetLastError(0) };
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        Ok((NamedMutex(handle), already_exists))
    }

    fn normalize_path(path: &Path) -> String {
        let mut value = path.to_string_lossy().replace('/', "\\").to_lowercase();
        if let Some(stripped) = value.strip_prefix("\\\\?\\") {
            value = stripped.to_owned();
        }
        value
    }

    fn process_image_path_from_handle(handle: HANDLE) -> Option<PathBuf> {
        let mut buffer = vec![0u16; 32_768];
        let mut len = buffer.len() as u32;
        let ok =
            unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut len) } != 0;
        ok.then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..len as usize])))
    }

    #[cfg(feature = "agent-native-approval")]
    fn process_image_path(pid: u32) -> Option<PathBuf> {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return None;
        }
        let path = process_image_path_from_handle(handle);
        unsafe { CloseHandle(handle) };
        path
    }

    // A path alone is not proof of ownership. Compare user SID and logon
    // session using the same open process handle used for any termination.
    fn same_user_session(process: HANDLE) -> bool {
        fn open_token(process: HANDLE) -> Option<HANDLE> {
            let mut token = std::ptr::null_mut();
            (unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } != 0).then_some(token)
        }
        fn user(token: HANDLE) -> Option<Vec<usize>> {
            let mut bytes = 0;
            unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut bytes) };
            if bytes < std::mem::size_of::<TOKEN_USER>() as u32 || bytes > 65536 {
                return None;
            }
            let word = std::mem::size_of::<usize>();
            let mut data = vec![0usize; (bytes as usize).div_ceil(word)];
            (unsafe {
                GetTokenInformation(
                    token,
                    TokenUser,
                    data.as_mut_ptr().cast(),
                    bytes,
                    &mut bytes,
                )
            } != 0)
                .then_some(data)
        }
        fn session(token: HANDLE) -> Option<u32> {
            let mut value = 0u32;
            let mut returned = 0;
            (unsafe {
                GetTokenInformation(
                    token,
                    TokenSessionId,
                    (&mut value as *mut u32).cast(),
                    4,
                    &mut returned,
                )
            } != 0
                && returned == 4)
                .then_some(value)
        }
        let Some(current) = open_token(unsafe { GetCurrentProcess() }) else {
            return false;
        };
        let Some(candidate) = open_token(process) else {
            unsafe { CloseHandle(current) };
            return false;
        };
        let matches = match (
            user(current),
            user(candidate),
            session(current),
            session(candidate),
        ) {
            (Some(a), Some(b), Some(sa), Some(sb)) if sa == sb => {
                let a = unsafe { &*a.as_ptr().cast::<TOKEN_USER>() };
                let b = unsafe { &*b.as_ptr().cast::<TOKEN_USER>() };
                unsafe { EqualSid(a.User.Sid, b.User.Sid) != 0 }
            }
            _ => false,
        };
        unsafe {
            CloseHandle(candidate);
            CloseHandle(current);
        }
        matches
    }

    fn process_ids_by_path(path: &Path) -> Vec<u32> {
        let target = normalize_path(path);
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Vec::new();
        }
        let mut result = Vec::new();
        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while ok {
            let pid = entry.th32ProcessID;
            if pid != 0 {
                let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
                if !handle.is_null() {
                    if process_image_path_from_handle(handle)
                        .is_some_and(|p| normalize_path(&p) == target)
                        && same_user_session(handle)
                    {
                        result.push(pid);
                    }
                    unsafe { CloseHandle(handle) };
                }
            }
            ok = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        unsafe { CloseHandle(snapshot) };
        result
    }

    // Do not use eager Option::then_some(matches[0]): the very first scan
    // commonly finds zero children, and eager indexing previously panicked
    // this critical QA pin-monitor thread before Electron could start.
    // Ambiguous multi-match is always denied, never first-match fallback.
    #[cfg(feature = "agent-native-approval")]
    fn unique_verified_desktop_pid(matches: &[u32]) -> Option<u32> {
        match matches {
            [only] if *only != 0 => Some(*only),
            _ => None,
        }
    }

    /// Read the actual Godot-spawned Electron MAIN child, never a PID provided
    /// through renderer JSON, URI, or a second-instance launch argument.
    /// Multiple eligible children are ambiguous: deny rather than guess.
    #[cfg(feature = "agent-native-approval")]
    fn find_desktop_main_child(runtime_pid: u32, executable: &Path) -> Option<u32> {
        let target = normalize_path(executable);
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut matches = Vec::new();
        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while ok {
            let pid = entry.th32ProcessID;
            if pid != 0
                && entry.th32ParentProcessID == runtime_pid
                && process_image_path(pid).is_some_and(|p| normalize_path(&p) == target)
            {
                matches.push(pid);
            }
            ok = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        unsafe { CloseHandle(snapshot) };
        unique_verified_desktop_pid(&matches)
    }

    fn terminate_processes_by_path(path: &Path) {
        let target = normalize_path(path);
        // Enumerate and act on the verified handle directly; do not terminate
        // a PID collected by a previous scan without rechecking its identity.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return;
        }
        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while ok {
            let pid = entry.th32ProcessID;
            if pid != 0 && pid != std::process::id() {
                let handle = unsafe {
                    OpenProcess(
                        PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                        0,
                        pid,
                    )
                };
                if !handle.is_null() {
                    if process_image_path_from_handle(handle)
                        .is_some_and(|p| normalize_path(&p) == target)
                        && same_user_session(handle)
                    {
                        unsafe {
                            TerminateProcess(handle, 0);
                        }
                    }
                    unsafe { CloseHandle(handle) };
                }
            }
            ok = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        unsafe { CloseHandle(snapshot) };
    }

    fn data_root_candidates(local: &Path) -> [PathBuf; 2] {
        [local.join("OCP"), local.join("Open Companion Platform")]
    }

    fn directory_is_writable(path: &Path) -> bool {
        if fs::create_dir_all(path).is_err() {
            return false;
        }
        let probe = path.join(format!(".ocp-write-probe-{}", Uuid::new_v4().simple()));
        let wrote = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
            .and_then(|mut file| file.write_all(b"probe"));
        let _ = fs::remove_file(&probe);
        wrote.is_ok()
    }

    fn resolve_data_root(local: &Path) -> Result<PathBuf, String> {
        for candidate in data_root_candidates(local) {
            if directory_is_writable(&candidate) {
                return Ok(candidate);
            }
        }
        Err("No writable per-user OCP data root is available".to_owned())
    }

    // Windows releases the exclusive handle on exit, including a crash.
    // Never delete the file or treat its mere presence as an active owner.
    fn lock_profile(root: &Path) -> io::Result<fs::File> {
        use std::os::windows::fs::OpenOptionsExt;

        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(root.join(".ocp-launcher.lock"))
    }

    fn portable_data_root(root: &Path) -> Option<PathBuf> {
        root.join("portable.mode")
            .is_file()
            .then(|| root.join("Data"))
    }

    fn layout() -> Result<Layout, String> {
        let exe = env::current_exe().map_err(|e| format!("Cannot resolve launcher path: {e}"))?;
        let root = exe
            .parent()
            .ok_or_else(|| "Launcher has no installation directory".to_owned())?
            .to_path_buf();
        let data = if let Some(portable) = portable_data_root(&root) {
            if !directory_is_writable(&portable) {
                return Err(format!(
                    "Portable Data directory is not writable: {}. Move OCP to a writable folder or remove portable.mode to use per-user storage.",
                    portable.display()
                ));
            }
            portable
        } else {
            let local = env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .ok_or_else(|| "LOCALAPPDATA is unavailable".to_owned())?;
            resolve_data_root(&local)?
        };
        let update_root = data.join("updates");
        let updater_root = data.join("updater");
        Ok(Layout {
            kernel: root.join("bin").join("ocp-kernel.exe"),
            native: root.join("bin").join("ocp-native-companion-window.exe"),
            updater: root.join("bin").join("ocp-release-check.exe"),
            apply_source: root.join("Apply-OcpUpdate.ps1"),
            runtime: root.join("ocp-runtime.exe"),
            pck: root.join("ocp-runtime.pck"),
            data_root: data.clone(),
            shell_root: root.join("desktop-shell"),
            shell: root.join("desktop-shell").join("OCP.exe"),
            build_info: root.join("BUILD-INFO.json"),
            log_root: data.join("logs"),
            update_status: update_root.join("ocp-update-status.json"),
            update_health: update_root.join("startup-ok.json"),
            update_root,
            updater_root,
            launcher: root.join("ocp-launcher.exe"),
            start_script: root.join("Start-OCP.ps1"),
            root,
        })
    }

    fn validate_layout(layout: &Layout) -> Result<(), String> {
        for path in [
            &layout.kernel,
            &layout.native,
            &layout.updater,
            &layout.apply_source,
            &layout.runtime,
            &layout.pck,
            &layout.shell,
            &layout.build_info,
            &layout.launcher,
            &layout.start_script,
        ] {
            if !path.is_file() {
                return Err(format!(
                    "OCP installation file is missing: {}",
                    path.display()
                ));
            }
        }
        Ok(())
    }

    fn parse_protocol_uri() -> Result<Option<String>, String> {
        let args: Vec<String> = env::args().skip(1).collect();
        let value = if args.len() >= 2 && args[0].eq_ignore_ascii_case("--protocol-uri") {
            Some(args[1].clone())
        } else {
            args.iter().find(|arg| arg.starts_with("ocp://")).cloned()
        };
        let Some(value) = value else { return Ok(None) };
        if value.len() > 4096 {
            return Err("Protocol URI is too long".to_owned());
        }
        let parsed = Url::parse(&value).map_err(|_| "Protocol URI is malformed".to_owned())?;
        if parsed.scheme() != "ocp" {
            return Err("Protocol URI must use ocp://".to_owned());
        }
        Ok(Some(parsed.to_string()))
    }

    fn valid_package_id(value: &str) -> bool {
        let mut segments = value.split('.');
        let Some(first) = segments.next() else {
            return false;
        };
        if first.is_empty()
            || !first.as_bytes()[0].is_ascii_lowercase()
            || !first
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        {
            return false;
        }
        let rest: Vec<&str> = segments.collect();
        !rest.is_empty()
            && rest.iter().all(|segment| {
                !segment.is_empty()
                    && (segment.as_bytes()[0].is_ascii_lowercase()
                        || segment.as_bytes()[0].is_ascii_digit())
                    && segment.bytes().all(|byte| {
                        byte.is_ascii_lowercase()
                            || byte.is_ascii_digit()
                            || matches!(byte, b'-' | b'_')
                    })
            })
    }

    fn valid_install_grant(value: &str) -> bool {
        (43..=128).contains(&value.len())
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    }

    fn parse_install_handoff_uri(value: &str) -> Result<Option<InstallHandoff>, String> {
        let parsed = Url::parse(value).map_err(|_| "Protocol URI is malformed".to_owned())?;
        if parsed.scheme() != "ocp" || parsed.host_str() != Some("install") {
            return Ok(None);
        }
        if !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.port().is_some()
            || parsed.fragment().is_some()
        {
            return Err("Install protocol URI contains unsupported authority data".to_owned());
        }
        let package_id = parsed.path().trim_start_matches('/');
        if package_id.contains('%') || !valid_package_id(package_id) {
            return Err("Install protocol package id is invalid".to_owned());
        }

        let pairs: Vec<(String, String)> = parsed
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        if pairs.len() != 2 {
            return Err("Install protocol query is invalid".to_owned());
        }
        let mut version = None;
        let mut grant = None;
        for (key, value) in pairs {
            match key.as_str() {
                "version" if version.is_none() => version = Some(value),
                "grant" if grant.is_none() => grant = Some(value),
                _ => return Err("Install protocol query is invalid".to_owned()),
            }
        }
        let version = version.ok_or_else(|| "Install protocol version is missing".to_owned())?;
        let grant = grant.ok_or_else(|| "Install protocol grant is missing".to_owned())?;
        if version.len() > 96 || Version::parse(&version).is_err() {
            return Err("Install protocol version is invalid".to_owned());
        }
        if !valid_install_grant(&grant) {
            return Err("Install protocol grant is invalid".to_owned());
        }
        Ok(Some(InstallHandoff {
            package_id: package_id.to_owned(),
            version,
            grant,
        }))
    }

    fn valid_auth_grant(value: &str) -> bool {
        (32..=256).contains(&value.len())
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    }

    fn parse_auth_handoff_uri(value: &str) -> Result<Option<AuthHandoff>, String> {
        let parsed = Url::parse(value).map_err(|_| "Protocol URI is malformed".to_owned())?;
        if parsed.scheme() != "ocp" || parsed.host_str() != Some("auth") {
            return Ok(None);
        }
        if !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.port().is_some()
            || parsed.fragment().is_some()
            || !matches!(parsed.path(), "" | "/")
        {
            return Err("Auth protocol URI contains unsupported authority data".to_owned());
        }
        let pairs: Vec<(String, String)> = parsed
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        if pairs.len() != 1 || pairs[0].0 != "grant" || !valid_auth_grant(&pairs[0].1) {
            return Err("Auth protocol grant is invalid".to_owned());
        }
        Ok(Some(AuthHandoff {
            grant: pairs[0].1.clone(),
        }))
    }

    fn parse_open_home_request() -> bool {
        env::args().skip(1).any(|arg| {
            arg.eq_ignore_ascii_case("--open=home") || arg.eq_ignore_ascii_case("--open-home")
        })
    }

    fn load_build_info(layout: &Layout) -> Result<BuildInfo, String> {
        let raw = fs::read_to_string(&layout.build_info)
            .map_err(|e| format!("Cannot read BUILD-INFO.json: {e}"))?;
        parse_build_info(&raw)
    }

    // Match the packaged Windows movement policy. Do not infer production
    // transport from inherited QA environment variables or silently fall back.
    fn movement_transport_from_info(info: &BuildInfo, arm64: bool) -> Result<&'static str, String> {
        match info.movement_transport.as_deref() {
            Some("udp") => Ok("udp"),
            Some("file") if arm64 => Ok("file"),
            Some("file")
                if info.qa_only == Some(true)
                    && info.publishable == Some(false)
                    && info
                        .version
                        .as_deref()
                        .and_then(|value| Version::parse(value).ok())
                        .is_some_and(|version| version.pre.as_str().starts_with("local.")) =>
            {
                Ok("file")
            }
            Some("file") => Err("x64 release/candidate requires UDP movement".into()),
            _ => Err("BUILD-INFO movementTransport must be file or udp".into()),
        }
    }

    fn configure_movement_environment(
        envs: &mut BTreeMap<String, String>,
        transport: &str,
    ) -> Result<(), String> {
        let port = match transport {
            // Only the native receiver gets the allocation request. It retains
            // the OS-assigned socket and reports its actual port in the handoff.
            "udp" => Some(0),
            "file" => None,
            _ => return Err("Unsupported movement transport".into()),
        };
        envs.insert("OCP_MOVEMENT_TRANSPORT".into(), transport.into());
        envs.insert("OCP_QA_MOVEMENT_UDP".into(), "0".into());
        envs.remove("OCP_NATIVE_MOVE_UDP_PORT");
        if let Some(port) = port {
            envs.insert("OCP_NATIVE_MOVE_UDP_PORT".into(), port.to_string());
        }
        Ok(())
    }

    // Read the existing session-bound handoff only as receiver readiness,
    // not as a new source of authority. The native host publishes Ready
    // after binding its movement socket.
    fn native_movement_handoff_port(raw: &str, token: &str) -> Option<u16> {
        let value = serde_json::from_str::<serde_json::Value>(raw).ok()?;
        if value.get("status")?.as_str()? != "ready"
            || value.get("token")?.as_str()? != token
            || value.get("hwnd")?.as_u64()? == 0
        {
            return None;
        }
        let port = u16::try_from(value.get("movement_udp_port")?.as_u64()?).ok()?;
        (port >= 1024).then_some(port)
    }

    fn wait_for_native_movement_receiver(
        native: &mut Child,
        handoff: &Path,
        token: &str,
    ) -> Result<u16, String> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if native
                .try_wait()
                .map_err(|e| format!("Native host wait failed: {e}"))?
                .is_some()
            {
                return Err("Native movement receiver exited before readiness".into());
            }
            if let Ok(raw) = fs::read_to_string(handoff) {
                if let Some(port) = native_movement_handoff_port(&raw, token) {
                    return Ok(port);
                }
            }
            if Instant::now() >= deadline {
                return Err("Native movement receiver readiness timeout".into());
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn runtime_version_from_info(info: &BuildInfo) -> Result<Option<String>, String> {
        let Some(value) = info
            .version
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return Ok(None);
        };
        if value.len() > 96 || Version::parse(value).is_err() {
            return Err("BUILD-INFO version must be valid SemVer".to_owned());
        }
        Ok(Some(value.to_owned()))
    }

    fn normalize_https_url(value: &str, field: &str) -> Result<String, String> {
        let url = Url::parse(value.trim()).map_err(|_| format!("BUILD-INFO {field} is invalid"))?;
        if url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(format!(
                "BUILD-INFO {field} must be an HTTPS URL without credentials or fragment"
            ));
        }
        Ok(url.to_string())
    }

    fn load_store_origin(layout: &Layout) -> Result<Option<String>, String> {
        let info = load_build_info(layout)?;
        let Some(origin) = info.store_origin.filter(|value| !value.trim().is_empty()) else {
            return Ok(None);
        };
        let url = Url::parse(origin.trim())
            .map_err(|_| "BUILD-INFO storeOrigin is invalid".to_owned())?;
        if url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err("BUILD-INFO storeOrigin must be HTTPS without credentials".to_owned());
        }
        let host = url.host_str().unwrap_or_default();
        let mut normalized = format!("https://{host}");
        if let Some(port) = url.port() {
            normalized.push(':');
            normalized.push_str(&port.to_string());
        }
        Ok(Some(normalized))
    }

    fn update_config_from_info(info: &BuildInfo) -> Result<Option<UpdateConfig>, String> {
        let parse_config = |manifest: Option<&str>,
                            key_id: Option<&str>,
                            public_key: Option<&str>,
                            label: &str|
         -> Result<Option<(String, String, String)>, String> {
            let manifest = manifest.unwrap_or("").trim();
            let key_id = key_id.unwrap_or("").trim();
            let public_key = public_key.unwrap_or("").trim();
            let configured = !manifest.is_empty() || !key_id.is_empty() || !public_key.is_empty();
            if !configured {
                return Ok(None);
            }
            if manifest.is_empty() || key_id.is_empty() || public_key.is_empty() {
                return Err(format!(
                    "BUILD-INFO {label} update configuration is incomplete"
                ));
            }
            let manifest_url =
                normalize_https_url(manifest, &format!("{label} update manifest URL"))?;
            if key_id.len() > 128
                || !key_id.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-')
                })
            {
                return Err(format!(
                    "BUILD-INFO {label} update key ID contains unsupported characters"
                ));
            }
            if public_key.len() != 44
                || !public_key.ends_with('=')
                || !public_key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
            {
                return Err(format!(
                    "BUILD-INFO {label} update public key is not a canonical Ed25519 public key"
                ));
            }
            Ok(Some((
                manifest_url,
                key_id.to_owned(),
                public_key.to_owned(),
            )))
        };

        let stable = parse_config(
            info.update_manifest_url.as_deref(),
            info.update_key_id.as_deref(),
            info.update_public_key_base64.as_deref(),
            "stable",
        )?;
        let preview = parse_config(
            info.update_preview_manifest_url.as_deref(),
            info.update_preview_key_id.as_deref(),
            info.update_preview_public_key_base64.as_deref(),
            "preview",
        )?;
        let default_channel = info.default_update_channel.as_deref().unwrap_or("stable");
        if !matches!(default_channel, "stable" | "preview") {
            return Err("BUILD-INFO default update channel is invalid".to_owned());
        }
        if default_channel == "preview" && preview.is_none() {
            return Err("BUILD-INFO cannot select preview without pinned preview trust".to_owned());
        }
        if info.automatic_update_checks.unwrap_or(false)
            && ((default_channel == "preview" && preview.is_none())
                || (default_channel == "stable" && stable.is_none()))
        {
            return Err(
                "BUILD-INFO automatic update checks require pinned trust for the default channel"
                    .to_owned(),
            );
        }
        if stable.is_none() && preview.is_none() {
            return Ok(None);
        }
        let (manifest_url, key_id, public_key_base64) = stable
            .map(|(url, id, key)| (Some(url), Some(id), Some(key)))
            .unwrap_or((None, None, None));
        let (preview_manifest_url, preview_key_id, preview_public_key_base64) = preview
            .map(|(url, id, key)| (Some(url), Some(id), Some(key)))
            .unwrap_or((None, None, None));
        Ok(Some(UpdateConfig {
            manifest_url,
            key_id,
            public_key_base64,
            preview_manifest_url,
            preview_key_id,
            preview_public_key_base64,
            default_channel: default_channel.to_owned(),
            automatic_checks: info.automatic_update_checks.unwrap_or(false),
            stable_trust_ready: info.stable_update_trust_ready.unwrap_or(false),
        }))
    }

    fn normalize_proxy_endpoint(value: &str) -> Option<String> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return None;
        }
        let candidate = if trimmed.contains("://") {
            trimmed.to_owned()
        } else {
            format!("http://{trimmed}")
        };
        let parsed = Url::parse(&candidate).ok()?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return None;
        }
        Some(candidate)
    }

    fn parse_wininet_proxy_server(value: &str) -> (Option<String>, Option<String>) {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return (None, None);
        }
        if !trimmed.contains('=') {
            let endpoint = normalize_proxy_endpoint(trimmed);
            return (endpoint.clone(), endpoint);
        }
        let mut http = None;
        let mut https = None;
        for part in trimmed.split(';') {
            let Some((scheme, endpoint)) = part.split_once('=') else {
                continue;
            };
            match scheme.trim().to_ascii_lowercase().as_str() {
                "http" => http = normalize_proxy_endpoint(endpoint),
                "https" => https = normalize_proxy_endpoint(endpoint),
                _ => {}
            }
        }
        (http, https)
    }

    fn normalize_proxy_override(value: &str) -> String {
        let mut entries = vec![
            "127.0.0.1".to_owned(),
            "localhost".to_owned(),
            "::1".to_owned(),
        ];
        for raw in value.split([';', ',']) {
            let candidate = raw.trim();
            if candidate.is_empty() {
                continue;
            }
            if candidate.eq_ignore_ascii_case("<local>") {
                continue;
            }
            if candidate.starts_with('<') && candidate.ends_with('>') {
                continue;
            }
            if !entries
                .iter()
                .any(|entry| entry.eq_ignore_ascii_case(candidate))
            {
                entries.push(candidate.to_owned());
            }
        }
        entries.join(",")
    }

    fn read_internet_settings() -> Option<(bool, String, String)> {
        let subkey = wide(OsStr::new(
            "Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings",
        ));
        let mut key = std::ptr::null_mut();
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut key) } != 0
        {
            return None;
        }

        let read_dword = |name: &str| -> Option<u32> {
            let name = wide(OsStr::new(name));
            let mut value = 0_u32;
            let mut value_type = 0_u32;
            let mut size = std::mem::size_of::<u32>() as u32;
            let status = unsafe {
                RegQueryValueExW(
                    key,
                    name.as_ptr(),
                    std::ptr::null(),
                    &mut value_type,
                    (&mut value as *mut u32).cast::<u8>(),
                    &mut size,
                )
            };
            (status == 0 && value_type == REG_DWORD && size == 4).then_some(value)
        };

        let read_string = |name: &str| -> Option<String> {
            let name = wide(OsStr::new(name));
            let mut value_type = 0_u32;
            let mut size = 0_u32;
            if unsafe {
                RegQueryValueExW(
                    key,
                    name.as_ptr(),
                    std::ptr::null(),
                    &mut value_type,
                    std::ptr::null_mut(),
                    &mut size,
                )
            } != 0
                || value_type != REG_SZ
                || size < 2
            {
                return None;
            }
            let mut bytes = vec![0_u8; size as usize];
            if unsafe {
                RegQueryValueExW(
                    key,
                    name.as_ptr(),
                    std::ptr::null(),
                    &mut value_type,
                    bytes.as_mut_ptr(),
                    &mut size,
                )
            } != 0
            {
                return None;
            }
            let units: Vec<u16> = bytes[..size as usize]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|chunk| u16::from_le_bytes(*chunk))
                .take_while(|unit| *unit != 0)
                .collect();
            Some(String::from_utf16_lossy(&units))
        };

        let enabled = read_dword("ProxyEnable").unwrap_or(0) != 0;
        let server = read_string("ProxyServer").unwrap_or_default();
        let override_value = read_string("ProxyOverride").unwrap_or_default();
        unsafe { RegCloseKey(key) };
        Some((enabled, server, override_value))
    }

    fn windows_proxy_environment() -> BTreeMap<String, String> {
        let mut values = BTreeMap::new();
        let Some((enabled, proxy_server, proxy_override)) = read_internet_settings() else {
            return values;
        };
        if !enabled {
            return values;
        }
        let (http, https) = parse_wininet_proxy_server(&proxy_server);
        if let Some(proxy) = http {
            values.insert("HTTP_PROXY".into(), proxy.clone());
            values.insert("http_proxy".into(), proxy);
        }
        if let Some(proxy) = https {
            values.insert("HTTPS_PROXY".into(), proxy.clone());
            values.insert("https_proxy".into(), proxy);
        }
        let no_proxy = normalize_proxy_override(&proxy_override);
        values.insert("NO_PROXY".into(), no_proxy.clone());
        values.insert("no_proxy".into(), no_proxy);
        values
    }

    fn first_env(names: &[&str]) -> Option<String> {
        names.iter().find_map(|name| {
            env::var(name)
                .ok()
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        })
    }

    fn resolved_proxy_environment() -> BTreeMap<String, String> {
        let windows = windows_proxy_environment();
        let mut values = BTreeMap::new();

        let product_override =
            first_env(&["OCP_HTTPS_PROXY"]).and_then(|value| normalize_proxy_endpoint(&value));
        let explicit_http = first_env(&["HTTP_PROXY", "http_proxy"])
            .and_then(|value| normalize_proxy_endpoint(&value));
        let explicit_https = first_env(&["HTTPS_PROXY", "https_proxy"])
            .and_then(|value| normalize_proxy_endpoint(&value));

        let http = explicit_http
            .clone()
            .or_else(|| product_override.clone())
            .or_else(|| windows.get("HTTP_PROXY").cloned())
            .or_else(|| explicit_https.clone());
        let https = explicit_https
            .clone()
            .or_else(|| product_override.clone())
            .or_else(|| windows.get("HTTPS_PROXY").cloned())
            .or_else(|| explicit_http.clone());

        if let Some(proxy) = product_override.or_else(|| https.clone()) {
            values.insert("OCP_HTTPS_PROXY".into(), proxy);
        }
        if let Some(proxy) = http {
            values.insert("HTTP_PROXY".into(), proxy.clone());
            values.insert("http_proxy".into(), proxy);
        }
        if let Some(proxy) = https {
            values.insert("HTTPS_PROXY".into(), proxy.clone());
            values.insert("https_proxy".into(), proxy);
        }

        let no_proxy_source = first_env(&["NO_PROXY", "no_proxy"])
            .or_else(|| windows.get("NO_PROXY").cloned())
            .unwrap_or_default();
        let no_proxy = normalize_proxy_override(&no_proxy_source);
        values.insert("NO_PROXY".into(), no_proxy.clone());
        values.insert("no_proxy".into(), no_proxy);
        values
    }

    // The shipping launcher never starts the source-only diagnostic harness.
    // That harness must use the explicit, nonpublishable PowerShell QA entry.
    fn is_source_qa_env(name: &str) -> bool {
        let name = name.to_ascii_uppercase();
        name.starts_with("OCP_SOURCE_QA_")
            || name == "OCP_NATIVE_MOVE_RELIABLE_V1"
            || name == "OCP_QA_COVER_CLIMB_DOWN"
    }

    fn clear_source_qa_env(command: &mut Command) {
        for (name, _) in std::env::vars_os() {
            if is_source_qa_env(&name.to_string_lossy()) {
                command.env_remove(name);
            }
        }
    }

    fn apply_managed_env(command: &mut Command, values: &BTreeMap<String, String>) {
        clear_source_qa_env(command);
        for name in MANAGED_ENV {
            command.env_remove(name);
        }
        for (name, value) in values {
            if is_source_qa_env(name) {
                command.env_remove(name);
            } else {
                command.env(name, value);
            }
        }
    }

    // Windows on ARM OpenGL often maps through Mesa/D3D12. OCP's
    // per-pixel transparent Godot window occasionally appeared as a black
    // rectangle on Qualcomm Adreno with that path. ANGLE (ES3/D3D11) passed
    // an isolated real-desktop alpha test on the same device. Never select it
    // unless the shipped matching-architecture libraries exist next to the
    // runtime executable. Environment override enables immediate rollback:
    // OCP_RENDER_DRIVER=opengl3, without replacing any user data.
    fn select_runtime_render_driver(
        _arm64: bool,
        angle_available: bool,
        user_override: Option<&str>,
    ) -> Option<&'static str> {
        match user_override.map(str::trim) {
            Some("opengl3") => Some("opengl3"),
            Some("opengl3_angle") if angle_available => Some("opengl3_angle"),
            Some("opengl3_angle") => Some("opengl3"),
            _ if angle_available => Some("opengl3_angle"),
            _ => None,
        }
    }

    /// Stage one exact helper destination without rewriting already-correct
    /// bytes. The immutable destination name is chosen by the caller.
    fn stage_update_helper(source: &Path, destination: &Path) -> Result<bool, String> {
        const REPARSE_POINT: u32 = 0x400;
        let source_meta = fs::symlink_metadata(source)
            .map_err(|e| format!("Cannot inspect packaged helper: {e}"))?;
        if !source_meta.is_file() || source_meta.file_attributes() & REPARSE_POINT != 0 {
            return Err("Packaged update helper is not a regular file".into());
        }
        let source_bytes =
            fs::read(source).map_err(|e| format!("Cannot read packaged update helper: {e}"))?;
        match fs::symlink_metadata(destination) {
            Ok(meta) => {
                if !meta.is_file() || meta.file_attributes() & REPARSE_POINT != 0 {
                    return Err("Staged update helper is not a regular file".into());
                }
                let bytes = fs::read(destination)
                    .map_err(|e| format!("Cannot inspect staged update helper: {e}"))?;
                if bytes == source_bytes {
                    return Ok(false);
                }
                return Err("Immutable staged update helper has unexpected bytes".into());
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("Cannot inspect staged update helper: {error}")),
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(destination)
            .map_err(|e| format!("Cannot create staged update helper: {e}"))?;
        file.write_all(&source_bytes)
            .map_err(|e| format!("Cannot write staged update helper: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("Cannot flush staged update helper: {e}"))?;
        Ok(true)
    }

    fn safe_helper_version(version: Option<&str>) -> String {
        version
            .unwrap_or("unknown")
            .chars()
            .map(|value| {
                if value.is_ascii_alphanumeric() || matches!(value, '.' | '_' | '-') {
                    value
                } else {
                    '_'
                }
            })
            .collect()
    }

    /// Keep every staged helper immutable by packaged version and SHA-256.
    /// This avoids touching a helper that may be executing, locked, or owned
    /// by a retired Windows SID from a previous local build.
    fn stage_immutable_update_helper(
        source: &Path,
        updater_root: &Path,
        version: Option<&str>,
    ) -> Result<PathBuf, String> {
        let bytes =
            fs::read(source).map_err(|e| format!("Cannot read packaged update helper: {e}"))?;
        let digest = format!("{:x}", Sha256::digest(&bytes));
        let destination = updater_root.join(format!(
            "Apply-OcpUpdate-{}-{}.ps1",
            safe_helper_version(version),
            &digest[..16]
        ));
        stage_update_helper(source, &destination)?;
        let staged = fs::read(&destination)
            .map_err(|e| format!("Cannot verify staged update helper: {e}"))?;
        if Sha256::digest(&staged).as_slice() != Sha256::digest(&bytes).as_slice() {
            return Err(
                "Staged update helper SHA-256 does not match the bundled helper".to_owned(),
            );
        }
        Ok(destination)
    }

    fn spawn_hidden(
        path: &Path,
        args: &[&str],
        cwd: &Path,
        envs: Option<&BTreeMap<String, String>>,
    ) -> io::Result<Child> {
        let mut command = Command::new(path);
        command
            .args(args)
            .current_dir(cwd)
            .creation_flags(CREATE_NO_WINDOW);
        if let Some(values) = envs {
            apply_managed_env(&mut command, values);
        } else {
            clear_source_qa_env(&mut command);
        }
        command.spawn()
    }

    // Both the Runtime-owned primary and every forwarded shell invocation
    // must use the same launcher-owned profile (Electron single-instance lock).
    fn shell_profile_environment(data_root: &Path) -> BTreeMap<String, String> {
        BTreeMap::from([
            (
                "OCP_DATA_ROOT".into(),
                data_root.to_string_lossy().into_owned(),
            ),
            (
                "OCP_DESKTOP_SHELL_USER_DATA".into(),
                data_root
                    .join("data")
                    .join("desktop-shell")
                    .to_string_lossy()
                    .into_owned(),
            ),
        ])
    }

    fn forward_shell(layout: &Layout, arg: &str) -> Result<(), String> {
        let envs = shell_profile_environment(&layout.data_root);
        spawn_hidden(&layout.shell, &[arg], &layout.root, Some(&envs))
            .map(|_| ())
            .map_err(|e| format!("Could not invoke Desktop Shell: {e}"))
    }

    fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if predicate() {
                return true;
            }
            thread::sleep(Duration::from_millis(200));
        }
        predicate()
    }

    // Query the server side of the actual established IPv4 loopback
    // connection. Checking a listening port or process list alone is not
    // sufficient: a different Windows login may own the listener.
    fn established_store_peer_pid(stream: &TcpStream) -> Option<u32> {
        let (SocketAddr::V4(local), SocketAddr::V4(peer)) =
            (stream.local_addr().ok()?, stream.peer_addr().ok()?)
        else {
            return None;
        };
        if local.ip().octets() != [127, 0, 0, 1] || peer.ip().octets() != [127, 0, 0, 1] {
            return None;
        }
        established_loopback_pid(peer.port(), local.port())
    }

    fn established_loopback_pid(local_port: u16, remote_port: u16) -> Option<u32> {
        if local_port == 0 || remote_port == 0 || local_port == remote_port {
            return None;
        }
        let loopback = u32::from_ne_bytes([127, 0, 0, 1]);
        const AF_INET: u32 = 2;
        const MAX_TABLE_BYTES: u32 = 16 * 1024 * 1024;
        let mut bytes = 0u32;
        let status = unsafe {
            GetExtendedTcpTable(
                std::ptr::null_mut(),
                &mut bytes,
                0,
                AF_INET,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            )
        };
        if status != ERROR_INSUFFICIENT_BUFFER {
            return None;
        }
        // IP Helper returns a variable-size table. Use aligned storage, bound
        // the allocation and validate the count against the returned bytes.
        for _ in 0..3 {
            if !(4..=MAX_TABLE_BYTES).contains(&bytes) {
                return None;
            }
            let mut storage = vec![0u32; (bytes as usize).div_ceil(4)];
            let capacity = storage.len() * 4;
            let status = unsafe {
                GetExtendedTcpTable(
                    storage.as_mut_ptr().cast(),
                    &mut bytes,
                    0,
                    AF_INET,
                    TCP_TABLE_OWNER_PID_ALL,
                    0,
                )
            };
            if status == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            if status != 0 || bytes as usize > capacity {
                return None;
            }
            let start = std::mem::offset_of!(MIB_TCPTABLE_OWNER_PID, table);
            let row_size = std::mem::size_of::<MIB_TCPROW_OWNER_PID>();
            let count = storage[0] as usize;
            if start > bytes as usize || count > (bytes as usize - start) / row_size {
                return None;
            }
            let mut found = None;
            for i in 0..count {
                let row = unsafe {
                    std::ptr::read_unaligned(
                        storage
                            .as_ptr()
                            .cast::<u8>()
                            .add(start + i * row_size)
                            .cast::<MIB_TCPROW_OWNER_PID>(),
                    )
                };
                if row.dwState != MIB_TCP_STATE_ESTAB as u32
                    || row.dwLocalAddr != loopback
                    || row.dwRemoteAddr != loopback
                    || u16::from_be(row.dwLocalPort as u16) != local_port
                    || u16::from_be(row.dwRemotePort as u16) != remote_port
                    || row.dwOwningPid == 0
                {
                    continue;
                }
                if found.is_some() {
                    return None;
                }
                found = Some(row.dwOwningPid);
            }
            return found;
        }
        None
    }

    // Invoked only by the packaged Shell's main process via execFile. The
    // numeric tuple is not trusted: both sides must exist in the OS table.
    // The listener must be our exact Shell in the same login and the client
    // must belong to that SID + session as well. No grant passes on this CLI.
    fn verify_incoming_store_connection(
        server_port: u16,
        client_port: u16,
        expected_shell: &Path,
        expected_client: Option<&Path>,
    ) -> bool {
        let (Some(server_pid), Some(client_pid)) = (
            established_loopback_pid(server_port, client_port),
            established_loopback_pid(client_port, server_port),
        ) else {
            return false;
        };
        let server = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, server_pid) };
        if server.is_null() {
            return false;
        }
        let client = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, client_pid) };
        let matches = !client.is_null()
            && process_image_path_from_handle(server)
                .is_some_and(|path| normalize_path(&path) == normalize_path(expected_shell))
            && same_user_session(server)
            && same_user_session(client)
            && expected_client.is_none_or(|expected| {
                process_image_path_from_handle(client)
                    .is_some_and(|path| normalize_path(&path) == normalize_path(expected))
            })
            && established_loopback_pid(server_port, client_port) == Some(server_pid)
            && established_loopback_pid(client_port, server_port) == Some(client_pid);
        unsafe {
            if !client.is_null() {
                CloseHandle(client);
            }
            CloseHandle(server);
        }
        matches
    }

    fn verify_store_peer(stream: &TcpStream, expected_image: &Path) -> bool {
        let Some(pid) = established_store_peer_pid(stream) else {
            return false;
        };
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return false;
        }
        let matches = process_image_path_from_handle(process)
            .is_some_and(|path| normalize_path(&path) == normalize_path(expected_image))
            && same_user_session(process)
            && established_store_peer_pid(stream) == Some(pid);
        unsafe { CloseHandle(process) };
        matches
    }

    fn connect_verified_store(
        port: u16,
        expected_image: &Path,
        timeout: Duration,
    ) -> Result<TcpStream, String> {
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        let stream = TcpStream::connect_timeout(&address, timeout)
            .map_err(|_| "OCP Desktop Store bridge is unavailable".to_owned())?;
        // No HTTP request, Origin or grant is written until the peer identity
        // for this exact socket has been checked.
        if !verify_store_peer(&stream, expected_image) {
            return Err(
                "OCP Desktop Store bridge peer identity does not match this Windows login"
                    .to_owned(),
            );
        }
        Ok(stream)
    }

    fn store_loopback_primary_ready_at(
        origin: Option<&str>,
        port: u16,
        expected_image: &Path,
    ) -> bool {
        let Some(origin) = origin else { return false };
        let Ok(mut stream) =
            connect_verified_store(port, expected_image, Duration::from_millis(150))
        else {
            return false;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
        let request = format!(
            "GET /v1/runtime-state HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {origin}\r\nConnection: close\r\n\r\n"
        );
        if stream.write_all(request.as_bytes()).is_err() {
            return false;
        }
        let mut response = Vec::with_capacity(1024);
        if stream.read_to_end(&mut response).is_err() {
            return false;
        }
        let text = String::from_utf8_lossy(&response);
        text.starts_with("HTTP/1.1 200")
            && text.contains("\"ok\":true")
            && text.contains("\"runtimeAvailable\":true")
    }

    fn current_windows_session_id() -> Result<u32, String> {
        let mut token = std::ptr::null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err("Cannot open Windows login token".into());
        }
        let mut session = 0u32;
        let mut returned = 0u32;
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenSessionId,
                (&mut session as *mut u32).cast(),
                4,
                &mut returned,
            )
        } != 0
            && returned == 4;
        unsafe {
            CloseHandle(token);
        }
        if ok && session != 0 {
            Ok(session)
        } else {
            Err("Interactive Windows session identity is unavailable".into())
        }
    }

    fn store_bridge_descriptor(layout: &Layout) -> Result<PathBuf, String> {
        // No grants or capabilities are stored in this rendezvous descriptor.
        // LocalAppData keeps it out of potentially shared portable Data roots.
        let local = env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .ok_or_else(|| "LOCALAPPDATA is unavailable".to_owned())?;
        let install = format!(
            "{:x}",
            Sha256::digest(normalize_path(&layout.root).as_bytes())
        );
        Ok(local
            .join("OCP")
            .join("windows-session-bridge")
            .join(install)
            .join(format!("session-{}.json", current_windows_session_id()?)))
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct StoreBridgeDescriptor {
        version: u8,
        port: u16,
    }

    fn read_store_bridge_port(path: &Path) -> Option<u16> {
        let mut bytes = Vec::new();
        fs::File::open(path)
            .ok()?
            .take(1025)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() > 1024 {
            return None;
        }
        let endpoint: StoreBridgeDescriptor = serde_json::from_slice(&bytes).ok()?;
        (endpoint.version == 1 && endpoint.port != 0).then_some(endpoint.port)
    }

    fn store_loopback_primary_ready(layout: &Layout, origin: Option<&str>) -> bool {
        let Some(port) = store_bridge_descriptor(layout)
            .ok()
            .and_then(|path| read_store_bridge_port(&path))
        else {
            return false;
        };
        store_loopback_primary_ready_at(origin, port, &layout.shell)
    }

    // The installed Windows launcher holds a Local mutex for its entire
    // child lifetime. A machine-wide TCP port is neither a session identity
    // nor proof that the installed Runtime is present in this login.
    fn runtime_process_present(layout: &Layout) -> bool {
        !process_ids_by_path(&layout.runtime).is_empty()
    }

    fn relay_install_handoff_at(
        origin: &str,
        handoff: &InstallHandoff,
        port: u16,
        expected_image: &Path,
    ) -> Result<(), String> {
        let mut stream = connect_verified_store(port, expected_image, Duration::from_millis(500))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
        let body = serde_json::json!({
            "packageId": handoff.package_id,
            "version": handoff.version,
            "grant": handoff.grant,
        })
        .to_string();
        let request = format!(
            "POST /v1/install-handoff HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {origin}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|_| "Could not send install handoff to OCP Desktop".to_owned())?;
        let mut response = Vec::with_capacity(1024);
        stream
            .read_to_end(&mut response)
            .map_err(|_| "Could not read install acknowledgement from OCP Desktop".to_owned())?;
        let text = String::from_utf8_lossy(&response);
        if text.starts_with("HTTP/1.1 202") && text.contains("\"ok\":true") {
            Ok(())
        } else {
            Err("OCP Desktop rejected the install handoff".to_owned())
        }
    }

    fn relay_install_handoff(
        layout: &Layout,
        origin: &str,
        handoff: &InstallHandoff,
    ) -> Result<(), String> {
        let port = read_store_bridge_port(&store_bridge_descriptor(layout)?)
            .ok_or_else(|| "OCP Desktop Store session endpoint is unavailable".to_owned())?;
        relay_install_handoff_at(origin, handoff, port, &layout.shell)
    }

    fn relay_auth_handoff_at(
        origin: &str,
        handoff: &AuthHandoff,
        port: u16,
        expected_image: &Path,
    ) -> Result<(), String> {
        relay_auth_handoff_paired_at(origin, handoff, port, expected_image, None)
    }

    fn relay_auth_handoff_paired_at(
        origin: &str,
        handoff: &AuthHandoff,
        port: u16,
        expected_image: &Path,
        pairing: Option<&str>,
    ) -> Result<(), String> {
        let mut stream = connect_verified_store(port, expected_image, Duration::from_millis(500))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
        let body = serde_json::json!({ "grant": handoff.grant }).to_string();
        let pairing_header = pairing
            .map(|value| format!("X-OCP-Store-Pairing: {value}\r\n"))
            .unwrap_or_default();
        let request = format!(
            "POST /v1/auth-handoff HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {origin}\r\n{pairing_header}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|_| "Could not send auth handoff to OCP Desktop".to_owned())?;
        let mut response = Vec::with_capacity(1024);
        stream
            .read_to_end(&mut response)
            .map_err(|_| "Could not read auth acknowledgement from OCP Desktop".to_owned())?;
        let text = String::from_utf8_lossy(&response);
        if text.starts_with("HTTP/1.1 202") && text.contains("\"ok\":true") {
            Ok(())
        } else {
            Err("OCP Desktop rejected the auth handoff".to_owned())
        }
    }

    // Explain a common privilege mismatch without weakening peer verification.
    fn auth_handoff_launch_guidance(error: &str) -> String {
        format!(
            "{error}\n\nClose OCP and reopen it normally from the Start menu (not Run as administrator). Use the browser in the same Windows account, then sign in again.\n\nปิด OCP แล้วเปิดจาก Start Menu ตามปกติ (ไม่ใช้ Run as administrator) ใช้เบราว์เซอร์ในบัญชี Windows เดียวกัน แล้วเข้าสู่ระบบอีกครั้ง"
        )
    }

    fn relay_auth_handoff(
        layout: &Layout,
        origin: &str,
        handoff: &AuthHandoff,
    ) -> Result<(), String> {
        let port = read_store_bridge_port(&store_bridge_descriptor(layout)?)
            .ok_or_else(|| "OCP Desktop Store session endpoint is unavailable".to_owned())?;
        relay_auth_handoff_at(origin, handoff, port, &layout.shell).map_err(|error| {
            if error == "OCP Desktop Store bridge peer identity does not match this Windows login" {
                auth_handoff_launch_guidance(&error)
            } else {
                error
            }
        })
    }

    fn exit_code(status: ExitStatus) -> i32 {
        status.code().unwrap_or(-1)
    }

    fn inherited_path_or_default(value: Option<String>, default: &Path) -> String {
        value
            .filter(|candidate| !candidate.trim().is_empty())
            .unwrap_or_else(|| default.to_string_lossy().into_owned())
    }

    fn prepare_environment(
        layout: &Layout,
        apply_helper: &Path,
        session_identity: (&str, &str),
        store_origin: Option<&str>,
        update_config: Option<&UpdateConfig>,
        runtime_version: Option<&str>,
        paths: &[PathBuf; 5],
    ) -> BTreeMap<String, String> {
        let (session, token) = session_identity;
        let mut envs = BTreeMap::new();
        envs.insert(
            "OCP_IPC_SOCKET".into(),
            format!("ocp-runtime-{}", &session[..12]),
        );
        envs.insert("OCP_IPC_TOKEN".into(), token.into());
        envs.insert(
            "OCP_RUNTIME_INSTANCE_SCOPE".into(),
            "launcher-session-v1".into(),
        );
        envs.insert(
            "OCP_NATIVE_HOST_HANDOFF_PATH".into(),
            paths[0].to_string_lossy().into_owned(),
        );
        envs.insert(
            "OCP_NATIVE_HOST_EVENT_PATH".into(),
            paths[1].to_string_lossy().into_owned(),
        );
        envs.insert(
            "OCP_NATIVE_HOST_COMMAND_PATH".into(),
            paths[2].to_string_lossy().into_owned(),
        );
        envs.insert(
            "OCP_NATIVE_HOST_UI_COMMAND_PATH".into(),
            paths[3].to_string_lossy().into_owned(),
        );
        envs.insert(
            "OCP_NATIVE_HOST_BUBBLE_PATH".into(),
            paths[4].to_string_lossy().into_owned(),
        );
        envs.insert("OCP_NATIVE_HOST_TOKEN".into(), token.into());
        envs.insert("OCP_NATIVE_HOST_EMBED".into(), "1".into());
        envs.insert("OCP_NATIVE_HOST_SIZE".into(), "384".into());
        envs.insert(
            "OCP_NATIVE_HOST_HITBOX".into(),
            "0.08,0.02,0.84,0.96".into(),
        );
        envs.insert("OCP_NATIVE_INTERACTIVE".into(), "1".into());
        envs.insert("OCP_NATIVE_PRODUCTION_ENABLED".into(), "1".into());
        envs.insert("OCP_PRESENTATION_MODE".into(), "native-companion".into());
        envs.insert("OCP_DESKTOP_SHELL_ENABLED".into(), "1".into());
        envs.insert("OCP_DESKTOP_SHELL_FUNCTIONAL_ADAPTER".into(), "1".into());
        envs.extend(shell_profile_environment(&layout.data_root));
        envs.insert(
            "OCP_DESKTOP_SHELL_EXECUTABLE".into(),
            layout.shell.to_string_lossy().into_owned(),
        );
        envs.insert(
            "OCP_DESKTOP_SHELL_ROOT".into(),
            layout.shell_root.to_string_lossy().into_owned(),
        );
        if let Some(origin) = store_origin {
            envs.insert("OCP_STORE_LOOPBACK_ORIGINS".into(), origin.into());
            envs.insert("OCP_STORE_URL".into(), format!("{origin}/"));
        }
        envs.insert(
            "OCP_UPDATER_EXE".into(),
            layout.updater.to_string_lossy().into_owned(),
        );
        let staging_dir =
            inherited_path_or_default(env::var("OCP_UPDATE_STAGING_DIR").ok(), &layout.update_root);
        envs.insert("OCP_UPDATE_STAGING_DIR".into(), staging_dir);
        envs.insert(
            "OCP_UPDATE_APPLY_SCRIPT".into(),
            apply_helper.to_string_lossy().into_owned(),
        );
        envs.insert(
            "OCP_UPDATE_INSTALL_ROOT".into(),
            layout.root.to_string_lossy().into_owned(),
        );
        // The updater accepts either a native EXE or the legacy PowerShell
        // compatibility script. Production restarts must come back through the
        // native launcher so no long-running powershell.exe supervisor returns.
        envs.insert(
            "OCP_UPDATE_START_SCRIPT".into(),
            layout.launcher.to_string_lossy().into_owned(),
        );
        // Preserve updater coordination paths inherited from Apply-OcpUpdate.ps1.
        // Falling back to the launcher's default paths is correct for normal starts,
        // but replacing an inherited health path makes the transactional updater
        // wait on a different file and eventually roll back a healthy update.
        let update_status = inherited_path_or_default(
            env::var("OCP_UPDATE_STATUS_FILE").ok(),
            &layout.update_status,
        );
        envs.insert("OCP_UPDATE_STATUS_FILE".into(), update_status);
        let update_health = inherited_path_or_default(
            env::var("OCP_UPDATE_HEALTH_FILE").ok(),
            &layout.update_health,
        );
        envs.insert("OCP_UPDATE_HEALTH_FILE".into(), update_health);
        if let Some(update) = update_config {
            if let (Some(manifest), Some(key_id), Some(public_key)) = (
                update.manifest_url.as_ref(),
                update.key_id.as_ref(),
                update.public_key_base64.as_ref(),
            ) {
                envs.insert("OCP_UPDATE_MANIFEST_URL".into(), manifest.clone());
                envs.insert("OCP_UPDATE_KEY_ID".into(), key_id.clone());
                envs.insert("OCP_UPDATE_PUBLIC_KEY_B64".into(), public_key.clone());
            }
            if let (Some(manifest), Some(key_id), Some(public_key)) = (
                update.preview_manifest_url.as_ref(),
                update.preview_key_id.as_ref(),
                update.preview_public_key_base64.as_ref(),
            ) {
                envs.insert("OCP_UPDATE_PREVIEW_MANIFEST_URL".into(), manifest.clone());
                envs.insert("OCP_UPDATE_PREVIEW_KEY_ID".into(), key_id.clone());
                envs.insert(
                    "OCP_UPDATE_PREVIEW_PUBLIC_KEY_B64".into(),
                    public_key.clone(),
                );
            }
            envs.insert(
                "OCP_UPDATE_DEFAULT_CHANNEL".into(),
                update.default_channel.clone(),
            );
            envs.insert(
                "OCP_UPDATE_AUTOMATIC_CHECKS".into(),
                if update.automatic_checks { "1" } else { "0" }.into(),
            );
            envs.insert(
                "OCP_UPDATE_STABLE_TRUST_READY".into(),
                if update.stable_trust_ready { "1" } else { "0" }.into(),
            );
        }
        if let Ok(expected) = env::var("OCP_UPDATE_EXPECTED_VERSION") {
            if !expected.trim().is_empty() {
                envs.insert("OCP_UPDATE_EXPECTED_VERSION".into(), expected);
            }
        }
        if let Ok(transaction) = env::var("OCP_UPDATE_TRANSACTION_ID") {
            if transaction.len() == 32 && transaction.bytes().all(|b| b.is_ascii_hexdigit()) {
                envs.insert("OCP_UPDATE_TRANSACTION_ID".into(), transaction);
            }
        }
        if let Some(version) = runtime_version {
            envs.insert("OCP_RUNTIME_VERSION".into(), version.into());
        }
        envs.extend(resolved_proxy_environment());
        envs
    }

    fn shutdown_desktop_shell(layout: &Layout, log: &LauncherLog) {
        if process_ids_by_path(&layout.shell).is_empty() {
            return;
        }
        log.write("[launcher] requesting Desktop Shell shutdown");
        let _ = forward_shell(layout, "--ocp-exit=runtime-owner-shutdown");
        if !wait_until(Duration::from_secs(6), || {
            process_ids_by_path(&layout.shell).is_empty()
        }) {
            log.write("[launcher] Desktop Shell shutdown timeout; applying exact-path fallback");
            terminate_processes_by_path(&layout.shell);
        }
    }

    // Reconcile the installed per-user startup command before Godot launches.
    // Godot runtime initialization can lag after a Windows sign-in/update, but
    // a saved explicit preference must never silently lose its HKCU Run entry.
    // Portable and developer launches are excluded: they must not enroll
    // themselves in Windows startup simply because they share settings.
    fn saved_startup_preference(json: &str) -> Option<bool> {
        serde_json::from_str::<serde_json::Value>(json)
            .ok()?
            .get("start_with_windows")?
            .as_bool()
    }

    fn reconcile_installed_startup(layout: &Layout, log: &LauncherLog) -> Result<(), String> {
        let local =
            env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA missing for startup reconciliation")?;
        let installed = PathBuf::from(local)
            .join("Programs")
            .join("Open Companion Platform");
        if normalize_path(&layout.root) != normalize_path(&installed) {
            return Ok(());
        }
        let appdata = env::var_os("APPDATA").ok_or("APPDATA missing for startup reconciliation")?;
        let settings_path = PathBuf::from(appdata)
            .join("Godot")
            .join("app_userdata")
            .join("OCP Desktop Runtime")
            .join("runtime")
            .join("settings.json");
        let settings = match fs::read_to_string(&settings_path) {
            Ok(data) => data,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                log.write("[launcher] startup registration deferred: no persisted preference");
                return Ok(());
            }
            Err(e) => return Err(format!("Could not read startup preference: {e}")),
        };
        let Some(enabled) = saved_startup_preference(&settings) else {
            log.write("[launcher] startup registration deferred: preference unset/invalid");
            return Ok(());
        };
        let key_path = wide(OsStr::new(
            "Software\\Microsoft\\Windows\\CurrentVersion\\Run",
        ));
        let value_name = wide(OsStr::new("OpenCompanionPlatform"));
        let mut key = std::ptr::null_mut();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                key_path.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_SET_VALUE,
                std::ptr::null(),
                &mut key,
                std::ptr::null_mut(),
            )
        };
        if status != 0 {
            return Err(format!("HKCU Run cannot be opened (code {status})"));
        }
        let expected = format!(r#""{}""#, layout.launcher.display());
        let mut command_utf16: Vec<u16> = expected.encode_utf16().collect();
        command_utf16.push(0);
        let result = if enabled {
            unsafe {
                RegSetValueExW(
                    key,
                    value_name.as_ptr(),
                    0,
                    REG_SZ,
                    command_utf16.as_ptr().cast::<u8>(),
                    (command_utf16.len() * 2) as u32,
                )
            }
        } else {
            let code = unsafe { RegDeleteValueW(key, value_name.as_ptr()) };
            // ERROR_FILE_NOT_FOUND is success for an explicitly disabled value.
            if code == 2 {
                0
            } else {
                code
            }
        };
        unsafe { RegCloseKey(key) };
        if result != 0 {
            return Err(format!(
                "HKCU Run startup preference write failed (code {result})"
            ));
        }
        log.write(format!(
            "[launcher] startup registration reconciled enabled={enabled} current_user=true",
        ));
        Ok(())
    }

    /// Agent bootstrap is independent of Kernel interactive stdin and legacy
    /// OCP_IPC_TOKEN. These are secret-free log errors; only this native Launcher
    /// may choose the child PID and separately generated Agent credentials.
    #[cfg(feature = "agent-host-bootstrap")]
    struct BootstrapPublishSpec<'a> {
        audience: BootstrapAudience,
        agent_pipe: &'a str,
        agent_sec040: &'a str,
        kernel_identity: &'a TrustedBootstrapProcess,
        deadline: Duration,
    }

    #[cfg(feature = "agent-host-bootstrap")]
    fn publish_agent_bootstrap(
        publisher: HostBootstrapPublisher,
        child: &mut Child,
        spec: BootstrapPublishSpec<'_>,
        executor: &tokio::runtime::Runtime,
    ) -> Result<(), String> {
        let child_identity = TrustedBootstrapProcess::from_os_process(child.id())
            .map_err(|_| "Agent bootstrap child OS identity unavailable".to_owned())?;
        let packet = HostBootstrapPayload::new(spec.audience, spec.agent_pipe, spec.agent_sec040)
            .map_err(|_| "Agent bootstrap payload invalid".to_owned())?
            .with_agent_server(spec.kernel_identity);
        executor
            .block_on(publisher.publish_once(&child_identity, &packet, spec.deadline))
            .map_err(|error| match error.kind() {
                io::ErrorKind::TimedOut => {
                    "Agent bootstrap timed out before verified peer delivery".to_owned()
                }
                io::ErrorKind::PermissionDenied => {
                    "Agent bootstrap OS peer verification rejected".to_owned()
                }
                _ => "Agent bootstrap peer verification/delivery failed".to_owned(),
            })
    }

    fn run() -> Result<(), String> {
        let layout = layout()?;
        validate_layout(&layout)?;
        let protocol_uri = parse_protocol_uri()?;
        let open_home = parse_open_home_request();
        let store_origin = load_store_origin(&layout)?;
        let install_handoff = match protocol_uri.as_deref() {
            Some(uri) => parse_install_handoff_uri(uri)?,
            None => None,
        };
        let auth_handoff = match protocol_uri.as_deref() {
            Some(uri) => parse_auth_handoff_uri(uri)?,
            None => None,
        };

        if (install_handoff.is_some() || auth_handoff.is_some()) && store_origin.is_none() {
            return Err("Store handoff requires a configured trusted origin".into());
        }

        // Always acquire the Windows session-local launcher lock before
        // forwarding or starting children. Never adopt a Runtime merely
        // because some other login (or another application) opened a port.
        let (_mutex, already_running) = acquire_launcher_mutex()
            .map_err(|e| format!("Cannot acquire OCP launcher lock: {e}"))?;

        if already_running {
            // A second launcher can arrive while the primary is still starting
            // Runtime and before Electron has created its single-instance
            // primary. Wait for the packaged Shell instead of racing it.
            if !wait_until(Duration::from_secs(20), || {
                !process_ids_by_path(&layout.shell).is_empty()
            }) {
                return Err(
                    "OCP is starting, but Desktop Shell did not become ready within 20 seconds"
                        .to_owned(),
                );
            }
            if let Some(origin) = store_origin.as_deref() {
                if let Some(handoff) = install_handoff.as_ref() {
                    if !wait_until(Duration::from_secs(20), || {
                        store_loopback_primary_ready(&layout, Some(origin))
                    }) {
                        return Err(
                            "OCP Desktop install bridge did not become ready within 20 seconds"
                                .to_owned(),
                        );
                    }
                    relay_install_handoff(&layout, origin, handoff)?;
                    return Ok(());
                }
                if let Some(handoff) = auth_handoff.as_ref() {
                    if !wait_until(Duration::from_secs(20), || {
                        store_loopback_primary_ready(&layout, Some(origin))
                    }) {
                        return Err(auth_handoff_launch_guidance(
                            "OCP Desktop auth bridge did not become ready within 20 seconds",
                        ));
                    }
                    relay_auth_handoff(&layout, origin, handoff)?;
                    return Ok(());
                }
            }
            if let Some(uri) = protocol_uri.as_deref() {
                forward_shell(&layout, uri)?;
            } else {
                forward_shell(&layout, "--ocp-open=home")?;
            }
            return Ok(());
        }

        // Only the primary writes profile state. Keep the handle through
        // shutdown. This also serializes portable launches sharing one Data root.
        let _profile_guard = lock_profile(&layout.data_root).map_err(|error| {
            if error.raw_os_error() == Some(32) {
                "OCP is using this profile in another session. Exit that instance and retry."
                    .to_owned()
            } else {
                format!("Cannot lock the OCP data directory: {error}")
            }
        })?;

        // If the previous launcher died without its child, do not create a
        // second Runtime or adopt an unverified process. The user can exit
        // the existing same-user/session Runtime and retry.
        if runtime_process_present(&layout) {
            return Err("A Runtime from this Windows login is still running without its launcher. Exit OCP in this login and retry.".to_owned());
        }

        fs::create_dir_all(&layout.log_root)
            .map_err(|e| format!("Cannot create log directory: {e}"))?;
        fs::create_dir_all(&layout.update_root)
            .map_err(|e| format!("Cannot create update directory: {e}"))?;
        fs::create_dir_all(&layout.updater_root)
            .map_err(|e| format!("Cannot create updater directory: {e}"))?;
        let build_info = load_build_info(&layout)?;
        let movement_transport =
            movement_transport_from_info(&build_info, cfg!(target_arch = "aarch64"))?;
        let runtime_version = runtime_version_from_info(&build_info)?;
        let apply_helper = stage_immutable_update_helper(
            &layout.apply_source,
            &layout.updater_root,
            runtime_version.as_deref(),
        )?;

        let session = Uuid::new_v4().simple().to_string();
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let log = LauncherLog {
            path: layout.log_root.join(format!("launcher-{session}.log")),
        };
        log.write(format!("[launcher] start session={session}"));
        // Failure must be logged, not prevent first run or a Store handoff.
        if let Err(error) = reconcile_installed_startup(&layout, &log) {
            log.write(format!("[launcher] startup registration deferred: {error}"));
        }

        let temp = env::temp_dir();
        let paths = [
            temp.join(format!("ocp-handoff-{session}.json")),
            temp.join(format!("ocp-event-{session}.json")),
            temp.join(format!("ocp-command-{session}.json")),
            temp.join(format!("ocp-ui-command-{session}.json")),
            temp.join(format!("ocp-bubble-{session}.json")),
        ];
        let descriptor = store_bridge_descriptor(&layout)?;
        if let Some(parent) = descriptor.parent() {
            fs::create_dir_all(parent)
                .map_err(|_| "Cannot create Store session rendezvous directory".to_owned())?;
        }
        // Only the primary launcher removes its own stale descriptor. A
        // secondary invocation never deletes or replaces the live endpoint.
        if let Err(error) = fs::remove_file(&descriptor) {
            if error.kind() != io::ErrorKind::NotFound {
                return Err("Cannot clear stale Store session endpoint".into());
            }
        }
        let _temp_guard = TempFiles {
            paths: paths
                .iter()
                .cloned()
                .chain(std::iter::once(descriptor.clone()))
                .collect(),
        };
        let update_config = update_config_from_info(&build_info)?;
        let mut envs = prepare_environment(
            &layout,
            &apply_helper,
            (&session, &token),
            store_origin.as_deref(),
            update_config.as_ref(),
            runtime_version.as_deref(),
            &paths,
        );

        envs.insert(
            "OCP_STORE_BRIDGE_DESCRIPTOR".into(),
            descriptor.to_string_lossy().into_owned(),
        );
        envs.insert(
            "OCP_STORE_PEER_VERIFIER".into(),
            layout.launcher.to_string_lossy().into_owned(),
        );

        // A stale packaged Shell from an abnormal previous Runtime termination
        // must not become Electron's single-instance primary for the new bridge.
        terminate_processes_by_path(&layout.shell);

        // Opt-in Sprint 1.1M: bind both private one-use Host channels BEFORE
        // spawning their children. Pipe names are rendezvous labels, NOT secrets;
        // no privileged Agent secret is placed in env, argv or stdin.
        #[cfg(feature = "agent-host-bootstrap")]
        let agent_pipe = format!("ocp-agent-private-{session}");
        #[cfg(feature = "agent-host-bootstrap")]
        let agent_sec040 = zeroize::Zeroizing::new(format!(
            "{}{}",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple()
        ));
        #[cfg(feature = "agent-host-bootstrap")]
        let kernel_boot_pipe = format!("ocp-agent-boot-kernel-{session}");
        #[cfg(feature = "agent-host-bootstrap")]
        let runtime_boot_pipe = format!("ocp-agent-boot-runtime-{session}");
        #[cfg(feature = "agent-host-bootstrap")]
        let runtime_pin_pipe = format!("ocp-agent-runtime-pin-{session}");
        #[cfg(feature = "agent-native-approval")]
        let native_approval_qa = env::var("OCP_ENABLE_EXPERIMENTAL_NATIVE_APPROVAL")
            .ok()
            .as_deref()
            == Some("1");
        #[cfg(feature = "agent-native-approval")]
        let desktop_pin_pipe = format!("ocp-agent-desktop-pin-{session}");
        #[cfg(feature = "agent-native-approval")]
        let native_approval_pipe = format!("ocp-native-review-{session}");
        #[cfg(feature = "agent-host-bootstrap")]
        let bootstrap_executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "Agent bootstrap executor unavailable".to_owned())?;
        #[cfg(feature = "agent-host-bootstrap")]
        let (kernel_publisher, runtime_publisher, runtime_pin_publisher) = {
            // Windows Tokio named-pipe creation requires an active reactor.
            let _entered = bootstrap_executor.enter();
            let kernel = HostBootstrapPublisher::bind(&kernel_boot_pipe)
                .map_err(|_| "Could not bind private Kernel bootstrap".to_owned())?;
            let runtime = HostBootstrapPublisher::bind(&runtime_boot_pipe)
                .map_err(|_| "Could not bind private Runtime bootstrap".to_owned())?;
            let runtime_pin = HostRuntimePinPublisher::bind(&runtime_pin_pipe)
                .map_err(|_| "Could not bind Kernel runtime-pin pipe".to_owned())?;
            (kernel, runtime, runtime_pin)
        };
        #[cfg(feature = "agent-native-approval")]
        if native_approval_qa {
            envs.insert(
                "OCP_AGENT_NATIVE_APPROVAL_PIPE".into(),
                native_approval_pipe.clone(),
            );
            envs.insert("OCP_AGENT_NATIVE_APPROVAL_EXPERIMENTAL".into(), "1".into());
        }
        #[cfg(feature = "agent-host-bootstrap")]
        let mut kernel_envs = envs.clone();
        #[cfg(feature = "agent-host-bootstrap")]
        kernel_envs.insert("OCP_AGENT_BOOTSTRAP_PIPE".into(), kernel_boot_pipe);
        #[cfg(feature = "agent-host-bootstrap")]
        kernel_envs.insert("OCP_AGENT_RUNTIME_PIN_PIPE".into(), runtime_pin_pipe);
        #[cfg(feature = "agent-native-approval")]
        if native_approval_qa {
            kernel_envs.insert(
                "OCP_AGENT_DESKTOP_PIN_PIPE".into(),
                desktop_pin_pipe.clone(),
            );
        }
        #[cfg(feature = "agent-host-bootstrap")]
        let kernel_launch_env = &kernel_envs;
        #[cfg(not(feature = "agent-host-bootstrap"))]
        let kernel_launch_env = &envs;
        let mut kernel = spawn_hidden(&layout.kernel, &[], &layout.root, Some(kernel_launch_env))
            .map_err(|e| format!("Could not start OCP Kernel: {e}"))?;
        #[cfg(feature = "agent-host-bootstrap")]
        let kernel_identity = match TrustedBootstrapProcess::from_os_process(kernel.id()) {
            Ok(identity) => identity,
            Err(_) => {
                let _ = kernel.kill();
                let _ = kernel.wait();
                return Err("Kernel identity unavailable for Agent bootstrap".into());
            }
        };
        #[cfg(feature = "agent-host-bootstrap")]
        if let Err(error) = publish_agent_bootstrap(
            kernel_publisher,
            &mut kernel,
            BootstrapPublishSpec {
                audience: BootstrapAudience::Kernel,
                agent_pipe: &agent_pipe,
                agent_sec040: &agent_sec040,
                kernel_identity: &kernel_identity,
                // Cold ARM64 QA startup may spend >10s loading Kernel before
                // it connects. Retain the one-use OS-authenticated pipe and
                // bounded fail-closed deadline; never bypass peer verification.
                deadline: Duration::from_secs(30),
            },
            &bootstrap_executor,
        ) {
            let _ = kernel.kill();
            let _ = kernel.wait();
            return Err(error);
        }
        // Both the native host and Godot receive the same manifest-selected
        // movement settings. Allocate just before the native receiver starts.
        if let Err(error) = configure_movement_environment(&mut envs, movement_transport) {
            let _ = kernel.kill();
            let _ = kernel.wait();
            return Err(error);
        }
        log.write(format!(
            "[launcher] movement transport={movement_transport}"
        ));
        let mut native = match spawn_hidden(&layout.native, &[], &layout.root, Some(&envs)) {
            Ok(child) => child,
            Err(error) => {
                let _ = kernel.kill();
                let _ = kernel.wait();
                return Err(format!("Could not start native companion host: {error}"));
            }
        };
        if movement_transport == "udp" {
            let port = match wait_for_native_movement_receiver(&mut native, &paths[0], &token) {
                Ok(port) => port,
                Err(error) => {
                    for child in [&mut native, &mut kernel] {
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                    return Err(error);
                }
            };
            envs.insert("OCP_NATIVE_MOVE_UDP_PORT".into(), port.to_string());
            log.write("[launcher] native movement receiver ready");
        }
        envs.insert(
            "OCP_UPDATE_PEER_PROCESS_IDS".into(),
            format!("{},{}", kernel.id(), native.id()),
        );
        let runtime_log = layout.log_root.join(format!("runtime-{session}.log"));
        let runtime_log_arg = runtime_log.to_string_lossy().into_owned();
        let angle_available =
            layout.root.join("libEGL.dll").is_file() && layout.root.join("libGLESv2.dll").is_file();
        let render_override = env::var("OCP_RENDER_DRIVER").ok();
        let render_driver = select_runtime_render_driver(
            cfg!(target_arch = "aarch64"),
            angle_available,
            render_override.as_deref(),
        );
        let mut runtime_args: Vec<&str> = vec!["--log-file", &runtime_log_arg];
        if let Some(driver) = render_driver {
            runtime_args.extend(["--rendering-driver", driver]);
        }
        log.write(format!(
            "[launcher] runtime render_driver={} arm64={} angle_available={}",
            render_driver.unwrap_or("project-default"),
            cfg!(target_arch = "aarch64"),
            angle_available,
        ));
        #[cfg(feature = "agent-host-bootstrap")]
        envs.insert("OCP_AGENT_BOOTSTRAP_PIPE".into(), runtime_boot_pipe);
        let mut runtime = spawn_hidden(&layout.runtime, &runtime_args, &layout.root, Some(&envs))
            .map_err(|e| format!("Could not start OCP Runtime: {e}"))?;
        // Now (and only now) the OS has assigned a real Runtime PID/start/SID.
        // Deliver those facts on a *second* authenticated Host->Kernel channel
        // before the Runtime's private SEC-040 handoff. No credential is sent.
        #[cfg(feature = "agent-host-bootstrap")]
        let pin_delivery = (|| -> Result<(), String> {
            let runtime_identity = TrustedBootstrapProcess::from_os_process(runtime.id())
                .map_err(|_| "Runtime OS identity unavailable for Kernel pin".to_owned())?;
            bootstrap_executor
                .block_on(runtime_pin_publisher.publish_once(
                    &kernel_identity,
                    &runtime_identity,
                    Duration::from_secs(10),
                ))
                .map_err(|_| "Trusted Runtime process pin delivery rejected".to_owned())
        })();
        #[cfg(feature = "agent-host-bootstrap")]
        if let Err(error) = pin_delivery {
            for child in [&mut runtime, &mut native, &mut kernel] {
                let _ = child.kill();
                let _ = child.wait();
            }
            return Err(error);
        }
        #[cfg(feature = "agent-host-bootstrap")]
        if let Err(error) = publish_agent_bootstrap(
            runtime_publisher,
            &mut runtime,
            BootstrapPublishSpec {
                audience: BootstrapAudience::RuntimeNativeExtension,
                agent_pipe: &agent_pipe,
                agent_sec040: &agent_sec040,
                kernel_identity: &kernel_identity,
                deadline: Duration::from_secs(75),
            },
            &bootstrap_executor,
        ) {
            for child in [&mut runtime, &mut native, &mut kernel] {
                let _ = child.kill();
                let _ = child.wait();
            }
            return Err(error);
        }

        #[cfg(feature = "agent-native-approval")]
        let desktop_pin_cancel = Arc::new(AtomicBool::new(false));
        #[cfg(feature = "agent-native-approval")]
        let mut desktop_pin_thread = None;

        // Sprint 2 opt-in: publish the real Godot-spawned Electron MAIN
        // child only after verifying its OS image path and Runtime parent.
        // Runs independently: NEVER delay Kernel/Runtime startup waiting for UI.
        #[cfg(feature = "agent-native-approval")]
        if native_approval_qa {
            let shell = layout.shell.clone();
            let runtime_pid = runtime.id();
            let runtime_proof = TrustedBootstrapProcess::from_os_process(runtime_pid)
                .map_err(|_| "Runtime identity unavailable for Desktop process pin".to_owned())?;
            let kernel_proof = kernel_identity.clone();
            let pipe = native_approval_pipe.clone();
            let pin_pipe = desktop_pin_pipe.clone();
            // QA-only transport diagnostics: no PID, SID, token, nonce, or
            // Cloud identity is written to the persistent launcher log.
            let pin_log = LauncherLog {
                path: log.path.clone(),
            };
            let cancel = Arc::clone(&desktop_pin_cancel);
            pin_log.write("[AgentApprovalQA] launcher_desktop_pin_monitor=STARTED");
            let join_handle = thread::Builder::new()
                .name("ocp-launcher-desktop-pin".into())
                .spawn(move || {
                    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    else {
                        pin_log.write("[AgentApprovalQA] launcher_desktop_pin_monitor=REACTOR_FAILED_CLOSED");
                        return;
                    };
                    // Tokio local-socket listener must be bound and accepted on
                    // the SAME reactor; Kernel retries until this worker binds.
                    let publisher = {
                        let _entered = rt.enter();
                        match HostDesktopPinPublisher::bind(&pin_pipe) {
                            Ok(value) => value,
                            Err(_) => {
                                pin_log.write("[AgentApprovalQA] launcher_desktop_pin_monitor=LISTENER_FAILED_CLOSED");
                                return;
                            }
                        }
                    };
                    pin_log.write("[AgentApprovalQA] launcher_desktop_pin_monitor=LISTENER_READY");
                    let mut selected = None;
                    let cutoff = Instant::now() + Duration::from_secs(85);
                    while Instant::now() < cutoff {
                        if cancel.load(Ordering::Relaxed) {
                            pin_log.write("[AgentApprovalQA] launcher_desktop_pin_monitor=CANCELLED_ON_SHUTDOWN");
                            break;
                        }
                        if let Some(pid) = find_desktop_main_child(runtime_pid, &shell) {
                            if let Ok(current) = TrustedBootstrapProcess::from_os_process(pid) {
                                if current.owner_sid() == runtime_proof.owner_sid()
                                    && current.process_start_time()
                                        >= runtime_proof.process_start_time()
                                {
                                    selected = Some(current);
                                    break;
                                }
                            }
                        }
                        thread::sleep(Duration::from_millis(200));
                    }
                    if let Some(desktop) = selected {
                        let delivered = rt.block_on(publisher.publish_once(
                            &kernel_proof,
                            &runtime_proof,
                            &desktop,
                            &pipe,
                            Duration::from_secs(10),
                        ));
                        if delivered.is_ok() {
                            // Requires a reply from the independently OS-verified
                            // Kernel peer after complete process-proof validation.
                            pin_log.write("[AgentApprovalQA] launcher_desktop_pin_monitor=KERNEL_VERIFIED_ACK");
                        }
                        pin_log.write(if delivered.is_ok() {
                            "[AgentApprovalQA] launcher_desktop_process_pin=DELIVERED_TO_KERNEL"
                        } else {
                            "[AgentApprovalQA] launcher_desktop_process_pin=FAILED_CLOSED"
                        });
                    } else {
                        if !process_ids_by_path(&shell).is_empty() {
                            // Diagnostic only: NEVER adopt an unverified
                            // Electron process. An image-path match cannot
                            // substitute for a direct Runtime OS parent.
                            pin_log.write("[AgentApprovalQA] launcher_desktop_pin_monitor=ELECTRON_PRESENT_BUT_NO_DIRECT_RUNTIME_CHILD");
                        }
                        pin_log.write("[AgentApprovalQA] launcher_desktop_process_pin=NO_VERIFIED_ELECTRON_CHILD");
                    }
                    // Failure intentionally grants nothing; normal OCP remains available.
                })
                .map_err(|_| "Could not start private Desktop pin monitor".to_owned())?;
            desktop_pin_thread = Some(join_handle);
        }

        let result = (|| -> Result<(), String> {
            if protocol_uri.is_some() || open_home {
                // Seeing OCP.exe is not sufficient: Chromium can exist before the
                // Runtime-launched process has acquired Electron's single-instance
                // lock. For protocol handoff, and for normal foreground launches
                // when a Store origin is configured, wait for the authenticated
                // loopback. This also makes the installer's first launch reliably
                // open the Control Center so First Run can render.
                // A fresh Windows profile can spend longer than 20 seconds
                // initializing Electron, Godot and the first-run package.
                // The first launch must not kill a healthy Runtime merely
                // because its authenticated Shell loopback is still warming.
                const COLD_SHELL_READY_TIMEOUT: Duration = Duration::from_secs(75);
                log.write(format!(
                    "[launcher] waiting for Desktop Shell primary (cold-start timeout={}s)",
                    COLD_SHELL_READY_TIMEOUT.as_secs()
                ));
                let ready = wait_until(COLD_SHELL_READY_TIMEOUT, || {
                    if runtime.try_wait().ok().flatten().is_some() {
                        return true;
                    }
                    if process_ids_by_path(&layout.shell).is_empty() {
                        return false;
                    }
                    match store_origin.as_deref() {
                        Some(_) => store_loopback_primary_ready(&layout, store_origin.as_deref()),
                        None => protocol_uri.is_none(),
                    }
                });
                if runtime.try_wait().map_err(|e| e.to_string())?.is_some() {
                    return Err(format!(
                        "OCP Runtime exited before Desktop Shell handoff. See {}",
                        runtime_log.display()
                    ));
                }
                if !ready {
                    log.write(format!(
                        "[launcher] cold-start timeout=75s shell_processes={} runtime_process_present={} store_loopback_ready={}; runtime_log={}",
                        process_ids_by_path(&layout.shell).len(),
                        runtime_process_present(&layout),
                        store_loopback_primary_ready(&layout, store_origin.as_deref()),
                        runtime_log.display()
                    ));
                    return Err(format!(
                        "OCP Desktop Shell primary did not become ready within 75 seconds. See {}",
                        runtime_log.display()
                    ));
                }
                log.write("[launcher] Desktop Shell primary ready after cold start");
                if protocol_uri.is_some()
                    && !store_loopback_primary_ready(&layout, store_origin.as_deref())
                {
                    let error = "OCP Desktop Shell primary did not expose the authenticated Store loopback within 75 seconds";
                    return Err(if auth_handoff.is_some() {
                        auth_handoff_launch_guidance(error)
                    } else {
                        error.to_owned()
                    });
                }
                if let (Some(handoff), Some(origin)) =
                    (install_handoff.as_ref(), store_origin.as_deref())
                {
                    relay_install_handoff(&layout, origin, handoff)?;
                } else if let (Some(handoff), Some(origin)) =
                    (auth_handoff.as_ref(), store_origin.as_deref())
                {
                    relay_auth_handoff(&layout, origin, handoff)?;
                } else if let Some(uri) = protocol_uri.as_deref() {
                    forward_shell(&layout, uri)?;
                } else {
                    forward_shell(&layout, "--ocp-open=home")?;
                    log.write("[launcher] foreground launch opened OCP Control Center");
                }
            }

            // The early Runtime bootstrap can reinitialize its Settings UI and
            // remove the login Run entry before the user profile is available.
            // Reconcile a second time, once the authenticated Desktop bridge is
            // ready, without overriding later explicit user setting changes.
            let mut startup_reconciled_after_ready = false;
            loop {
                if !startup_reconciled_after_ready
                    && store_origin.as_deref().map_or_else(
                        || runtime_process_present(&layout),
                        |origin| store_loopback_primary_ready(&layout, Some(origin)),
                    )
                {
                    if let Err(error) = reconcile_installed_startup(&layout, &log) {
                        log.write(format!(
                            "[launcher] post-ready startup reconciliation failed: {error}"
                        ));
                    } else {
                        log.write("[launcher] post-ready startup reconciliation complete");
                    }
                    startup_reconciled_after_ready = true;
                }
                if let Some(status) = native
                    .try_wait()
                    .map_err(|e| format!("Native host wait failed: {e}"))?
                {
                    if !status.success() {
                        return Err(format!(
                            "OCP native host exited with code {}",
                            exit_code(status)
                        ));
                    }
                    break;
                }
                if let Some(status) = runtime
                    .try_wait()
                    .map_err(|e| format!("Runtime wait failed: {e}"))?
                {
                    return Err(format!(
                        "OCP Runtime exited with code {}. See {}",
                        exit_code(status),
                        runtime_log.display()
                    ));
                }
                thread::sleep(Duration::from_millis(250));
            }

            let runtime_clean = wait_until(Duration::from_secs(8), || {
                runtime.try_wait().ok().flatten().is_some()
            });
            if runtime_clean {
                if let Some(status) = runtime
                    .try_wait()
                    .map_err(|e| format!("Runtime wait failed: {e}"))?
                {
                    if !status.success() {
                        return Err(format!(
                            "OCP Runtime exited with code {}. See {}",
                            exit_code(status),
                            runtime_log.display()
                        ));
                    }
                }
            } else {
                log.write("[launcher] Runtime graceful shutdown exceeded 8 seconds; cleanup fallback will run");
            }

            shutdown_desktop_shell(&layout, &log);
            Ok(())
        })();

        for child in [&mut runtime, &mut native, &mut kernel] {
            if child.try_wait().ok().flatten().is_none() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        // Join the diagnostics monitor on QA shutdown; otherwise a detached
        // thread can be terminated before recording the missing Desktop pin.
        // Cancellation only stops observation; it never grants consent.
        #[cfg(feature = "agent-native-approval")]
        {
            desktop_pin_cancel.store(true, Ordering::Relaxed);
            if let Some(handle) = desktop_pin_thread.take() {
                if handle.join().is_err() {
                    log.write(
                        "[AgentApprovalQA] launcher_desktop_pin_monitor=THREAD_PANIC_FAILED_CLOSED",
                    );
                }
            }
        }
        log.write(format!("[launcher] exit ok={}", result.is_ok()));
        result
    }

    // Existing launcher API entrypoint follows its historical test module.
    #[cfg(test)]
    #[allow(clippy::items_after_test_module)]
    mod tests {
        use super::{
            configure_movement_environment, movement_transport_from_info,
            native_movement_handoff_port,
        };
        use super::{
            data_root_candidates, directory_is_writable, inherited_path_or_default,
            normalize_proxy_override, parse_auth_handoff_uri, parse_build_info,
            parse_install_handoff_uri, parse_wininet_proxy_server, portable_data_root,
            relay_auth_handoff_at, relay_install_handoff_at, runtime_version_from_info,
            saved_startup_preference, select_runtime_render_driver, stage_immutable_update_helper,
            stage_update_helper, store_loopback_primary_ready_at, update_config_from_info,
            AuthHandoff, InstallHandoff,
        };
        use std::collections::BTreeMap;
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::path::Path;
        use std::thread;

        #[test]
        fn auth_handoff_failure_guides_normal_windows_launch() {
            let reason = "OCP Desktop Store bridge peer identity does not match this Windows login";
            let message = super::auth_handoff_launch_guidance(reason);
            assert!(message.starts_with(reason));
            assert!(message.contains("not Run as administrator"));
            assert!(message.contains("same Windows account"));
            assert!(message.contains("เปิดจาก Start Menu"));
        }

        #[test]
        fn shared_profile_rejects_concurrent_writer_and_allows_relaunch() {
            let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
            let other = root.join("other");
            std::fs::create_dir_all(&other).unwrap();
            let first = super::lock_profile(&root).unwrap();
            let second = super::lock_profile(&root).unwrap_err();
            assert_eq!(second.raw_os_error(), Some(32)); // ERROR_SHARING_VIOLATION
            let independent = super::lock_profile(&other).unwrap();
            drop(first);
            drop(super::lock_profile(&root).unwrap());
            drop(independent);
            std::fs::remove_dir_all(root).unwrap();
        }

        #[test]
        fn desktop_shell_forwarding_uses_runtime_owned_profile() {
            use super::{apply_managed_env, shell_profile_environment};
            use std::process::Command;

            let data_root = Path::new(r"C:\Users\OCP-QA\AppData\Local\OCP");
            let envs = shell_profile_environment(data_root);
            assert_eq!(envs.len(), 2);
            assert_eq!(envs["OCP_DATA_ROOT"], data_root.to_string_lossy());
            assert_eq!(
                envs["OCP_DESKTOP_SHELL_USER_DATA"],
                data_root
                    .join("data")
                    .join("desktop-shell")
                    .to_string_lossy()
            );
            let mut command = Command::new("unused.exe");
            apply_managed_env(&mut command, &envs);
            assert!(command.get_envs().any(|(key, value)| {
                key == "OCP_DESKTOP_SHELL_USER_DATA"
                    && value == Some(std::ffi::OsStr::new(&envs["OCP_DESKTOP_SHELL_USER_DATA"]))
            }));
            for key in [
                "OCP_DESKTOP_SHELL_FUNCTIONAL_ADAPTER",
                "OCP_NATIVE_HOST_TOKEN",
                "OCP_RUNTIME_INSTANCE_SCOPE",
            ] {
                assert!(command.get_envs().any(|(k, v)| k == key && v.is_none()));
            }
        }

        #[test]
        fn source_qa_controls_cannot_enter_shipping_child() {
            use super::{apply_managed_env, is_source_qa_env};
            use std::collections::BTreeMap;
            use std::process::Command;
            let flags = [
                "OCP_SOURCE_QA_HARNESS",
                "ocp_source_qa_dev_smoke",
                "OCP_SOURCE_QA_DEV_SECONDS",
                "OCP_SOURCE_QA_DEV_VSYNC_DISABLED",
                "OCP_NATIVE_MOVE_RELIABLE_V1",
                "OCP_QA_COVER_CLIMB_DOWN",
            ];
            let mut values = BTreeMap::new();
            for flag in flags {
                assert!(is_source_qa_env(flag));
                values.insert(flag.to_string(), "1".into());
            }
            values.insert("OCP_RUNTIME_VERSION".into(), "0.1.0".into());
            let mut command = Command::new("unused.exe");
            apply_managed_env(&mut command, &values);
            for flag in flags {
                assert!(command
                    .get_envs()
                    .any(|(k, v)| k.to_string_lossy().eq_ignore_ascii_case(flag) && v.is_none()));
            }
            assert!(command
                .get_envs()
                .any(|(k, v)| k == "OCP_RUNTIME_VERSION" && v.is_some()));
        }

        #[cfg(feature = "agent-native-approval")]
        #[test]
        fn agent_desktop_pin_zero_one_many_pids_fail_closed_without_panicking() {
            use super::unique_verified_desktop_pid;
            assert_eq!(unique_verified_desktop_pid(&[]), None);
            assert_eq!(unique_verified_desktop_pid(&[0]), None);
            assert_eq!(unique_verified_desktop_pid(&[1234]), Some(1234));
            assert_eq!(unique_verified_desktop_pid(&[1234, 5678]), None);
            assert_eq!(unique_verified_desktop_pid(&[0, 1234]), None);
        }

        #[test]
        fn installed_startup_preference_requires_explicit_boolean() {
            assert_eq!(
                saved_startup_preference(r#"{"start_with_windows":true}"#),
                Some(true)
            );
            assert_eq!(
                saved_startup_preference(r#"{"start_with_windows":false}"#),
                Some(false)
            );
            assert_eq!(
                saved_startup_preference(r#"{"theme_preset":"solid"}"#),
                None
            );
            assert_eq!(
                saved_startup_preference(r#"{"start_with_windows":"true"}"#),
                None
            );
            assert_eq!(saved_startup_preference("{"), None);
        }

        #[test]
        fn runtime_angle_selection_supports_windows_architectures_and_rollback() {
            assert_eq!(
                select_runtime_render_driver(true, true, None),
                Some("opengl3_angle")
            );
            assert_eq!(
                select_runtime_render_driver(false, true, None),
                Some("opengl3_angle")
            );
            assert_eq!(select_runtime_render_driver(true, false, None), None);
            assert_eq!(select_runtime_render_driver(false, false, None), None);
            assert_eq!(
                select_runtime_render_driver(false, true, Some("opengl3")),
                Some("opengl3")
            );
            assert_eq!(
                select_runtime_render_driver(false, false, Some("opengl3_angle")),
                Some("opengl3")
            );
            assert_eq!(
                select_runtime_render_driver(true, true, Some("opengl3")),
                Some("opengl3")
            );
            assert_eq!(
                select_runtime_render_driver(true, false, Some("opengl3_angle")),
                Some("opengl3")
            );
            assert_eq!(
                select_runtime_render_driver(false, true, Some("opengl3_angle")),
                Some("opengl3_angle")
            );
        }

        #[test]
        fn identical_read_only_update_helper_is_already_staged() {
            let root = std::env::temp_dir().join(format!(
                "ocp-launcher-stage-helper-{}",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::create_dir_all(&root).expect("create helper fixture");
            let source = root.join("source.ps1");
            let destination = root.join("destination.ps1");
            std::fs::write(&source, b"Write-Output 'same helper'").expect("write source helper");
            std::fs::copy(&source, &destination).expect("seed destination helper");
            let mut permissions = std::fs::metadata(&destination)
                .expect("destination metadata")
                .permissions();
            permissions.set_readonly(true);
            std::fs::set_permissions(&destination, permissions).expect("lock destination helper");

            assert_eq!(
                stage_update_helper(&source, &destination),
                Ok(false),
                "identical staged bytes must not be overwritten"
            );

            let mut cleanup_permissions = std::fs::metadata(&destination)
                .expect("cleanup metadata")
                .permissions();
            cleanup_permissions.set_readonly(false);
            std::fs::set_permissions(&destination, cleanup_permissions)
                .expect("unlock destination helper");
            std::fs::remove_dir_all(&root).expect("remove helper fixture");
        }

        #[test]
        fn immutable_helper_name_is_version_and_hash_bound() {
            let root = std::env::temp_dir().join(format!(
                "ocp-launcher-immutable-helper-{}",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::create_dir_all(&root).expect("create helper fixture");
            let source = root.join("source.ps1");
            std::fs::write(&source, b"Write-Output 'helper'").expect("write source helper");
            let staged = stage_immutable_update_helper(&source, &root, Some("1.2.3+qa"))
                .expect("stage immutable helper");
            assert!(staged
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("Apply-OcpUpdate-1.2.3_qa-"));
            assert_eq!(
                std::fs::read(&source).unwrap(),
                std::fs::read(&staged).unwrap()
            );
            std::fs::remove_dir_all(&root).expect("remove helper fixture");
        }

        #[test]
        fn portable_mode_marker_is_explicit_and_selects_sibling_data_folder() {
            let root = std::env::temp_dir().join(format!(
                "ocp-portable-data-test-{}",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::create_dir_all(&root).expect("create portable fixture");
            assert_eq!(portable_data_root(&root), None);
            std::fs::write(root.join("portable.mode"), b"").expect("create portable marker");
            assert_eq!(portable_data_root(&root), Some(root.join("Data")));
            std::fs::create_dir_all(root.join("Data")).expect("create portable data");
            assert!(directory_is_writable(&root.join("Data")));
            std::fs::remove_dir_all(&root).expect("remove portable fixture");
        }

        #[test]
        fn recovery_data_root_stays_in_the_current_users_local_app_data() {
            let local = Path::new(r"C:\\Users\\Ada\\AppData\\Local");
            assert_eq!(
                data_root_candidates(local),
                [local.join("OCP"), local.join("Open Companion Platform")]
            );
        }

        fn serve_loopback_once_with_runtime(
            expected_origin: &'static str,
            runtime_available: bool,
        ) -> u16 {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind test loopback");
            let port = listener.local_addr().expect("test loopback addr").port();
            thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("accept test loopback");
                let mut buffer = [0u8; 2048];
                let count = stream.read(&mut buffer).expect("read readiness request");
                let request = String::from_utf8_lossy(&buffer[..count]);
                let allowed = request.contains(&format!("Origin: {expected_origin}"));
                let (status, body) = if allowed {
                    if runtime_available {
                        ("200 OK", "{\"ok\":true,\"runtimeAvailable\":true}")
                    } else {
                        ("200 OK", "{\"ok\":true,\"runtimeAvailable\":false}")
                    }
                } else {
                    ("403 Forbidden", "{\"ok\":false}")
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream
                    .write_all(response.as_bytes())
                    .expect("write readiness response");
            });
            port
        }

        fn serve_loopback_once(expected_origin: &'static str) -> u16 {
            serve_loopback_once_with_runtime(expected_origin, true)
        }

        fn serve_auth_handoff_once(expected_origin: &'static str) -> u16 {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind auth loopback");
            let port = listener.local_addr().expect("auth loopback addr").port();
            thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("accept auth handoff");
                let mut buffer = [0u8; 4096];
                let count = stream.read(&mut buffer).expect("read auth handoff");
                let request = String::from_utf8_lossy(&buffer[..count]);
                assert!(request.starts_with("POST /v1/auth-handoff HTTP/1.1"));
                assert!(request.contains(&format!("Origin: {expected_origin}")));
                assert!(request.contains("\"grant\":"));
                assert!(!request.contains("accessToken"));
                assert!(!request.contains("refreshToken"));
                let body = "{\"ok\":true}";
                let response = format!(
                    "HTTP/1.1 202 Accepted\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream
                    .write_all(response.as_bytes())
                    .expect("write auth acknowledgement");
            });
            port
        }

        fn serve_install_handoff_once(expected_origin: &'static str) -> u16 {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind install loopback");
            let port = listener.local_addr().expect("install loopback addr").port();
            thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("accept install handoff");
                let mut buffer = [0u8; 4096];
                let count = stream.read(&mut buffer).expect("read install handoff");
                let request = String::from_utf8_lossy(&buffer[..count]);
                assert!(request.starts_with("POST /v1/install-handoff HTTP/1.1"));
                assert!(request.contains(&format!("Origin: {expected_origin}")));
                assert!(request.contains("\"packageId\":\"character.sabai-sompoo\""));
                assert!(request.contains("\"version\":\"1.0.1\""));
                assert!(request.contains("\"grant\":"));
                let body = "{\"ok\":true}";
                let response = format!(
                    "HTTP/1.1 202 Accepted\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream
                    .write_all(response.as_bytes())
                    .expect("write install acknowledgement");
            });
            port
        }

        #[test]
        fn inherited_update_coordination_path_wins_over_default() {
            let default =
                Path::new(r"C:\\Users\\tester\\AppData\\Local\\OCP\\updates\\startup-ok.json");
            let inherited = r"D:\\staging\\health.json".to_string();
            assert_eq!(
                inherited_path_or_default(Some(inherited.clone()), default),
                inherited
            );
            assert_eq!(
                inherited_path_or_default(Some("   ".to_string()), default),
                default.to_string_lossy()
            );
            assert_eq!(
                inherited_path_or_default(None, default),
                default.to_string_lossy()
            );
        }

        #[test]
        fn install_protocol_is_strict_and_projects_handoff() {
            let grant = "A".repeat(43);
            let uri = format!("ocp://install/character.sabai-sompoo?version=1.0.1&grant={grant}");
            let handoff = parse_install_handoff_uri(&uri)
                .expect("valid install URI")
                .expect("install handoff");
            assert_eq!(handoff.package_id, "character.sabai-sompoo");
            assert_eq!(handoff.version, "1.0.1");
            assert_eq!(handoff.grant, grant);
            assert!(
                parse_install_handoff_uri("ocp://install/bad?version=1.0.1&grant=short").is_err()
            );
            assert!(
                parse_install_handoff_uri("ocp://store/character.sabai-sompoo?version=1.0.1")
                    .expect("non-install URI")
                    .is_none()
            );
        }

        #[test]
        fn auth_protocol_is_strict_and_projects_one_time_grant() {
            let grant = "C".repeat(64);
            let uri = format!("ocp://auth?grant={grant}");
            let handoff = parse_auth_handoff_uri(&uri)
                .expect("valid auth URI")
                .expect("auth handoff");
            assert_eq!(handoff.grant, grant);
            assert!(parse_auth_handoff_uri("ocp://auth?grant=short").is_err());
            assert!(
                parse_auth_handoff_uri(&format!("ocp://auth/path?grant={}", "D".repeat(64)))
                    .is_err()
            );
            assert!(parse_auth_handoff_uri(&format!(
                "ocp://auth?grant={}&token=x",
                "D".repeat(64)
            ))
            .is_err());
            assert!(parse_auth_handoff_uri(&format!(
                "ocp://install/character.sabai?version=1.0.0&grant={}",
                "A".repeat(43)
            ))
            .expect("non-auth URI")
            .is_none());
        }

        #[test]
        fn incoming_store_peer_requires_both_live_endpoints_and_exact_shell_path() {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            let (server, _) = listener.accept().unwrap();
            let client_port = client.local_addr().unwrap().port();
            let own = std::env::current_exe().unwrap();
            assert!(super::verify_incoming_store_connection(
                port,
                client_port,
                &own,
                Some(&own)
            ));
            assert!(!super::verify_incoming_store_connection(
                port,
                client_port,
                &own.with_file_name("wrong.exe"),
                None
            ));
            assert!(!super::verify_incoming_store_connection(
                port, port, &own, None
            ));
            drop(server);
            drop(client);
        }

        #[test]
        fn unverified_store_peer_receives_no_auth_grant() {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let receiver = thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                    .unwrap();
                let mut received = Vec::new();
                socket.read_to_end(&mut received).unwrap();
                assert!(received.is_empty(), "unverified peer must receive no bytes");
            });
            let handoff = AuthHandoff {
                grant: "D".repeat(64),
            };
            let wrong = std::env::current_exe()
                .unwrap()
                .with_file_name("not-ocp-shell.exe");
            assert!(relay_auth_handoff_at("https://ocp.example", &handoff, port, &wrong).is_err());
            receiver.join().unwrap();
        }

        #[test]
        fn existing_desktop_auth_bridge_accepts_native_launcher_handoff() {
            let port = serve_auth_handoff_once("https://ocp.example");
            let handoff = AuthHandoff {
                grant: "D".repeat(64),
            };
            relay_auth_handoff_at(
                "https://ocp.example",
                &handoff,
                port,
                &std::env::current_exe().unwrap(),
            )
            .expect("existing Desktop bridge should accept auth handoff");
        }

        #[test]
        fn existing_desktop_install_bridge_accepts_native_launcher_handoff() {
            let port = serve_install_handoff_once("https://ocp.example");
            let handoff = InstallHandoff {
                package_id: "character.sabai-sompoo".to_owned(),
                version: "1.0.1".to_owned(),
                grant: "B".repeat(43),
            };
            relay_install_handoff_at(
                "https://ocp.example",
                &handoff,
                port,
                &std::env::current_exe().unwrap(),
            )
            .expect("existing Desktop bridge should accept install handoff");
        }

        #[test]
        fn store_loopback_readiness_requires_exact_origin_and_ok_response() {
            let port = serve_loopback_once("https://ocp.example");
            assert!(store_loopback_primary_ready_at(
                Some("https://ocp.example"),
                port,
                &std::env::current_exe().unwrap()
            ));

            let port = serve_loopback_once("https://ocp.example");
            assert!(!store_loopback_primary_ready_at(
                Some("https://wrong.example"),
                port,
                &std::env::current_exe().unwrap()
            ));
            assert!(!store_loopback_primary_ready_at(
                None,
                port,
                &std::env::current_exe().unwrap()
            ));

            let port = serve_loopback_once_with_runtime("https://ocp.example", false);
            assert!(!store_loopback_primary_ready_at(
                Some("https://ocp.example"),
                port,
                &std::env::current_exe().unwrap()
            ));
        }

        #[test]
        fn wininet_proxy_parser_supports_generic_and_protocol_specific_values() {
            let (http, https) = parse_wininet_proxy_server("proxy.toshiba.co.jp:8080");
            assert_eq!(http.as_deref(), Some("http://proxy.toshiba.co.jp:8080"));
            assert_eq!(https.as_deref(), Some("http://proxy.toshiba.co.jp:8080"));

            let (http, https) =
                parse_wininet_proxy_server("http=proxy-http:8080;https=proxy-secure:8443");
            assert_eq!(http.as_deref(), Some("http://proxy-http:8080"));
            assert_eq!(https.as_deref(), Some("http://proxy-secure:8443"));
        }

        #[test]
        fn wininet_proxy_override_always_preserves_local_runtime_addresses() {
            let value = normalize_proxy_override("<local>;*.toshiba.co.jp;10.*");
            assert!(value.contains("127.0.0.1"));
            assert!(value.contains("localhost"));
            assert!(value.contains("::1"));
            assert!(value.contains("*.toshiba.co.jp"));
            assert!(value.contains("10.*"));
            assert!(!value.contains("<local>"));
        }

        #[test]
        fn movement_transport_is_manifest_bound_and_architecture_aware() {
            let udp =
                parse_build_info(r#"{"version":"0.1.0-s9rc.20261212","movementTransport":"udp"}"#)
                    .unwrap();
            assert_eq!(movement_transport_from_info(&udp, false).unwrap(), "udp");
            assert_eq!(movement_transport_from_info(&udp, true).unwrap(), "udp");
            let file =
                parse_build_info(r#"{"version":"0.1.0-s9rc.20261212","movementTransport":"file"}"#)
                    .unwrap();
            assert!(movement_transport_from_info(&file, false).is_err());
            assert_eq!(movement_transport_from_info(&file, true).unwrap(), "file");
            let local =
                parse_build_info(r#"{"version":"0.1.0-local.65","movementTransport":"file","qaOnly":true,"publishable":false}"#)
                    .unwrap();
            assert_eq!(movement_transport_from_info(&local, false).unwrap(), "file");
            let fake_local = parse_build_info(r#"{"version":"0.1.0-local.65","movementTransport":"file","qaOnly":true,"publishable":true}"#).unwrap();
            assert!(movement_transport_from_info(&fake_local, false).is_err());
            let unmarked_local =
                parse_build_info(r#"{"version":"0.1.0-local.65","movementTransport":"file"}"#)
                    .unwrap();
            assert!(movement_transport_from_info(&unmarked_local, false).is_err());
            for json in [
                r#"{}"#,
                r#"{"movementTransport":""}"#,
                r#"{"movementTransport":"tcp"}"#,
            ] {
                let info = parse_build_info(json).unwrap();
                assert!(movement_transport_from_info(&info, false).is_err());
                assert!(movement_transport_from_info(&info, true).is_err());
            }
        }

        #[test]
        fn native_movement_readiness_requires_matching_session() {
            let ready =
                r#"{"status":"ready","token":"session-a","hwnd":123,"movement_udp_port":49152}"#;
            assert_eq!(
                native_movement_handoff_port(ready, "session-a"),
                Some(49152)
            );
            assert_eq!(native_movement_handoff_port(ready, "session-b"), None);
            for invalid in [
                r#"{"status":"godot-ready","token":"session-a","hwnd":123,"movement_udp_port":49152}"#,
                r#"{"status":"ready","token":"session-a","hwnd":0,"movement_udp_port":49152}"#,
                r#"{"status":"ready","token":"session-a","hwnd":123}"#,
                r#"{"status":"ready","token":"session-a","hwnd":123,"movement_udp_port":0}"#,
                r#"{"status":"ready","token":"session-a","hwnd":123,"movement_udp_port":65536}"#,
                "invalid",
            ] {
                assert_eq!(native_movement_handoff_port(invalid, "session-a"), None);
            }
        }

        #[test]
        fn movement_environment_clears_qa_override_and_binds_shared_port() {
            let mut values = BTreeMap::from([
                ("OCP_QA_MOVEMENT_UDP".into(), "1".into()),
                ("OCP_NATIVE_MOVE_UDP_PORT".into(), "1".into()),
            ]);
            configure_movement_environment(&mut values, "udp").unwrap();
            assert_eq!(
                values.get("OCP_MOVEMENT_TRANSPORT").map(String::as_str),
                Some("udp")
            );
            assert_eq!(
                values.get("OCP_QA_MOVEMENT_UDP").map(String::as_str),
                Some("0")
            );
            assert_eq!(values["OCP_NATIVE_MOVE_UDP_PORT"], "0");
            configure_movement_environment(&mut values, "file").unwrap();
            assert_eq!(
                values.get("OCP_MOVEMENT_TRANSPORT").map(String::as_str),
                Some("file")
            );
            assert!(!values.contains_key("OCP_NATIVE_MOVE_UDP_PORT"));
            assert!(configure_movement_environment(&mut values, "tcp").is_err());
        }

        #[test]
        fn build_info_accepts_utf8_bom() {
            let info = parse_build_info("\u{feff}{\"storeOrigin\":\"https://ocp.example\"}")
                .expect("BOM-prefixed BUILD-INFO should parse");
            assert_eq!(info.store_origin.as_deref(), Some("https://ocp.example"));
        }

        #[test]
        fn build_info_accepts_plain_json() {
            let info = parse_build_info("{\"storeOrigin\":\"https://ocp.example\"}")
                .expect("plain BUILD-INFO should parse");
            assert_eq!(info.store_origin.as_deref(), Some("https://ocp.example"));
        }

        #[test]
        fn build_info_still_rejects_malformed_json() {
            assert!(parse_build_info("\u{feff}{not-json}").is_err());
        }

        #[test]
        fn build_info_runtime_version_requires_semver() {
            let info = parse_build_info("{\"version\":\"0.1.0-local.28\"}")
                .expect("runtime version BUILD-INFO should parse");
            assert_eq!(
                runtime_version_from_info(&info).expect("valid runtime version"),
                Some("0.1.0-local.28".to_owned())
            );

            let invalid = parse_build_info("{\"version\":\"release 28\"}")
                .expect("invalid version should still parse structurally");
            assert!(runtime_version_from_info(&invalid).is_err());
        }

        #[test]
        fn update_config_requires_complete_pinned_https_metadata() {
            let info = parse_build_info(
                "{\"storeOrigin\":\"https://ocp.example\",\"updateManifestUrl\":\"https://github.com/opencompanionplatform/ocp-releases/releases/latest/download/update-manifest.json\",\"updateKeyId\":\"ed25519:release-1\",\"updatePublicKeyBase64\":\"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\",\"automaticUpdateChecks\":true,\"stableUpdateTrustReady\":true}",
            )
            .expect("configured BUILD-INFO should parse");
            let update = update_config_from_info(&info)
                .expect("update config should validate")
                .expect("update config should exist");
            assert_eq!(update.key_id.as_deref(), Some("ed25519:release-1"));
            assert!(update
                .manifest_url
                .as_deref()
                .unwrap_or_default()
                .starts_with("https://github.com/"));
            assert!(update.automatic_checks);
            assert!(update.stable_trust_ready);
            assert_eq!(update.default_channel, "stable");
            assert!(update.preview_manifest_url.is_none());

            let preview = parse_build_info(
                "{\"updatePreviewManifestUrl\":\"https://github.com/opencompanionplatform/ocp-releases/releases/download/v0.2.0-preview/update-manifest.json\",\"updatePreviewKeyId\":\"ed25519:preview-1\",\"updatePreviewPublicKeyBase64\":\"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\",\"defaultUpdateChannel\":\"preview\",\"automaticUpdateChecks\":true}",
            )
            .expect("preview BUILD-INFO should parse");
            let preview_update = update_config_from_info(&preview)
                .expect("preview update config should validate")
                .expect("preview update config should exist");
            assert!(preview_update.manifest_url.is_none());
            assert_eq!(
                preview_update.preview_key_id.as_deref(),
                Some("ed25519:preview-1")
            );
            assert!(!preview_update.stable_trust_ready);
            assert_eq!(preview_update.default_channel, "preview");

            let partial = parse_build_info(
                "{\"updateManifestUrl\":\"https://updates.example/manifest.json\",\"automaticUpdateChecks\":true}",
            )
            .expect("partial JSON should parse structurally");
            assert!(update_config_from_info(&partial).is_err());

            let partial_preview = parse_build_info(
                "{\"updatePreviewManifestUrl\":\"https://updates.example/preview.json\",\"automaticUpdateChecks\":true}",
            )
            .expect("partial preview JSON should parse structurally");
            assert!(update_config_from_info(&partial_preview).is_err());

            let unpinned_auto = parse_build_info("{\"automaticUpdateChecks\":true}")
                .expect("automatic-only JSON should parse structurally");
            assert!(update_config_from_info(&unpinned_auto).is_err());
        }
    }

    #[cfg(all(debug_assertions, feature = "dev-store-auth"))]
    fn dev_store_shell(value: &str) -> Option<PathBuf> {
        let shell = PathBuf::from(value);
        if !shell.is_absolute() || !shell.is_file() {
            return None;
        }
        let name = shell.file_name()?.to_str()?;
        if !name.eq_ignore_ascii_case("OCP-Desktop-Dev.exe")
            && !name.eq_ignore_ascii_case("electron.exe")
        {
            return None;
        }
        let parent = shell.parent()?;
        if !parent.ends_with(Path::new("node_modules").join("electron").join("dist")) {
            return None;
        }
        Some(shell)
    }

    #[cfg(all(debug_assertions, feature = "dev-store-auth"))]
    fn dev_store_auth_command(args: &[String]) -> Option<bool> {
        let command = args.first()?.as_str();
        if command == "--ocp-dev-verify-store-peer" && args.len() == 5 {
            let server = args[1].parse::<u16>().ok()?;
            let client = args[2].parse::<u16>().ok()?;
            let shell = dev_store_shell(&args[3])?;
            let exe = env::current_exe().ok()?;
            let expected = match args[4].as_str() {
                "native" => Some(exe.as_path()),
                "session" => None,
                _ => return None,
            };
            return Some(verify_incoming_store_connection(
                server, client, &shell, expected,
            ));
        }
        if command == "--ocp-dev-browser-auth" && args.len() == 4 {
            // DEV-only diagnostics: never record arguments or credentials.
            fn trace(stage: &str) {
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(env::temp_dir().join("OCP-DEV-store-auth-relay.log"))
                {
                    let stamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or_default();
                    let _ = writeln!(file, "{stamp} pid={} {stage}", std::process::id());
                }
            }
            trace("START");
            let port = args[1].parse::<u16>().ok()?;
            let shell = dev_store_shell(&args[2])?;
            let (grant, pairing) = args[3]
                .strip_prefix("ocp-dev-auth://auth/?grant=")?
                .split_once("&pairing=")?;
            if !valid_auth_grant(grant)
                || pairing.len() != 64
                || !pairing
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            {
                return None;
            }
            trace("VALIDATED");
            let result = relay_auth_handoff_paired_at(
                "https://ocp-store-staging.pages.dev",
                &AuthHandoff {
                    grant: grant.to_owned(),
                },
                port,
                &shell,
                Some(pairing),
            );
            trace(match result.as_ref().map_err(String::as_str) {
                Ok(()) => "BRIDGE_ACCEPTED",
                Err("OCP Desktop Store bridge is unavailable") => "BRIDGE_UNAVAILABLE",
                Err("OCP Desktop Store bridge peer identity does not match this Windows login") => {
                    "BRIDGE_PEER_REJECTED"
                }
                Err("OCP Desktop rejected the auth handoff") => "HANDOFF_REJECTED",
                Err(_) => "HANDOFF_IO_FAILED",
            });
            return Some(result.is_ok());
        }
        if command == "--ocp-dev-relay-auth" && args.len() == 3 {
            let port = args[1].parse::<u16>().ok()?;
            let shell = dev_store_shell(&args[2])?;
            let mut bytes = Vec::new();
            io::stdin().take(257).read_to_end(&mut bytes).ok()?;
            let grant = String::from_utf8(bytes).ok()?;
            if !valid_auth_grant(&grant) {
                return None;
            }
            return Some(
                relay_auth_handoff_at(
                    "https://ocp-store-staging.pages.dev",
                    &AuthHandoff { grant },
                    port,
                    &shell,
                )
                .is_ok(),
            );
        }
        None
    }

    pub fn main() {
        // DEV commands are consumed here even when the feature is absent. A
        // release binary must never fall back to an ordinary launch for them.
        let dev_args: Vec<String> = env::args().skip(1).collect();
        if dev_args
            .first()
            .is_some_and(|arg| arg.starts_with("--ocp-dev-"))
        {
            #[cfg(all(debug_assertions, feature = "dev-store-auth"))]
            let allowed = dev_store_auth_command(&dev_args).unwrap_or(false);
            #[cfg(not(all(debug_assertions, feature = "dev-store-auth")))]
            let allowed = false;
            std::process::exit(if allowed { 0 } else { 1 });
        }
        // Narrow, noninteractive helper: no GUI, profile mutation, mutex or
        // fallback to normal launch on a malformed verifier invocation.
        let args: Vec<String> = env::args().skip(1).collect();
        if args
            .first()
            .is_some_and(|arg| arg == "--ocp-verify-store-peer")
        {
            let valid = (|| {
                if args.len() != 4 {
                    return None;
                }
                let server_port = args[1].parse::<u16>().ok()?;
                let client_port = args[2].parse::<u16>().ok()?;
                let exe = env::current_exe().ok()?;
                let shell = exe.parent()?.join("desktop-shell").join("OCP.exe");
                let expected_client = match args[3].as_str() {
                    "native" => Some(exe.as_path()),
                    "session" => None,
                    _ => return None,
                };
                Some(verify_incoming_store_connection(
                    server_port,
                    client_port,
                    &shell,
                    expected_client,
                ))
            })()
            .unwrap_or(false);
            std::process::exit(if valid { 0 } else { 1 });
        }
        if let Err(error) = run() {
            if let Ok(layout) = layout() {
                let _ = fs::create_dir_all(&layout.log_root);
                let fallback = LauncherLog {
                    path: layout.log_root.join("launcher-fatal.log"),
                };
                fallback.write(format!("[launcher] fatal: {error}"));
            }
            show_error(&error);
        }
    }
}

#[cfg(windows)]
fn main() {
    windows_launcher::main();
}
