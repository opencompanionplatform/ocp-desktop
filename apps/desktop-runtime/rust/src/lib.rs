//! GDExtension bridge — the Rust half of the Godot reference runtime
//! (RUNTIME.md "Implementation notes I2", RUNTIME_API, ADR-0003/0005).
//!
//! Everything security/contract-relevant lives here, not in GDScript:
//! - the IPC connection to the Native Core Service (`ocp_ipc::transport`,
//!   SEC-040 token handshake);
//! - the §5 rendering rule (`ocp_runtime_api::sanitize_display_text`) — text
//!   crosses into GDScript only after sanitization;
//! - translating envelopes to/from Godot signals/calls.
//!
//! GDScript (`godot/scripts/companion.gd`) owns presentation only: it reacts
//! to signals and draws things. It never sees a raw envelope.
//!
//! SKELETON STATUS: written against the gdext 0.5 API surface as documented
//! at the time of writing (see Cargo.toml comment). gdext's signal-emission
//! API in particular has shifted across releases — expect to reconcile
//! `emit_signal` call sites against `cargo doc -p godot --open` on first
//! build, the same way the wasmtime-wasi module path needed one fix-up in I1.
//!
//! Networking simplification (revisit once wired end-to-end): inbound and
//! outbound traffic use two independent authenticated connections rather
//! than multiplexing one duplex stream, to avoid needing a nonblocking-read
//! or stream-splitting API whose availability we haven't verified for the
//! `interprocess` version pinned in `packages/ipc`.

// Godot-exposed bridge methods mirror stable GDScript ABI shapes, several of
// which intentionally exceed Clippy's generic argument-count heuristic.
#![allow(clippy::too_many_arguments)]

use std::thread;
use std::time::Duration;
use std::{
    fs,
    io::Read,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{channel, Receiver, Sender},
        Arc,
    },
};

use base64::Engine as _;
use godot::classes::display_server::WindowFlags;
use godot::classes::{ColorRect, DisplayServer, INode};
use godot::prelude::*;

use ed25519_dalek::VerifyingKey;
use ocp_character_package::{parse_character_entry, validate as validate_character_entry};
use ocp_llm_router::{CredentialStore, OsKeystoreCredentialStore};
use ocp_package_loader::{load as load_package, PackageType, TrustStore};
use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};
mod resource_probe;
mod snapshot_publish;

use ocp_ipc::transport::{connect_authenticated_with_intent, set_receive_timeout};
use ocp_ipc::{recv_envelope, send_envelope, IpcError, INTENT_PUBLISH, INTENT_SUBSCRIBE};
use ocp_runtime_api::{
    sanitize_display_text, AnimationRequested, BubbleRequested, CompanionFollowRequested,
    CompanionRef, CompanionSleepRequested, CompanionSpawnRequested, EmotionChanged,
    LookAtCursorRequested, Position, SpeechRequested, WindowPolicy,
};
use ocp_shared_types::Envelope;
use ocp_voice::{
    AcousticEchoCanceller, VadConfig, VadState, VadTransition, VoiceActivityDetector,
    WakeWordConfig, WakeWordDetector,
};
use serde::Deserialize;

#[cfg(all(windows, feature = "agent-host-bootstrap"))]
mod agent_cloud_proof;
#[cfg(all(windows, feature = "agent-task-preview"))]
mod agent_dpapi;
mod credential_broker;

#[cfg(target_os = "windows")]
mod windows_app_identity {
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SetCurrentProcessExplicitAppUserModelID(app_id: *const u16) -> i32;
    }

    const OCP_RUNTIME_APP_ID: &str = "OpenCompanion.OCP.Runtime";

    pub fn apply() {
        let mut wide: Vec<u16> = OCP_RUNTIME_APP_ID.encode_utf16().collect();
        wide.push(0);
        let result = unsafe { SetCurrentProcessExplicitAppUserModelID(wide.as_ptr()) };
        if result < 0 {
            eprintln!("[OCP Runtime] failed to set Windows AppUserModelID hr=0x{result:08x}");
        } else {
            eprintln!("[OCP Runtime] Windows AppUserModelID={OCP_RUNTIME_APP_ID}");
        }
    }
}

#[cfg(target_os = "windows")]
mod native_mouse_capture {
    use std::ffi::c_void;
    type Hwnd = *mut c_void;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetCapture(hwnd: Hwnd) -> Hwnd;
        fn GetCapture() -> Hwnd;
        fn ReleaseCapture() -> i32;
    }

    pub fn begin(hwnd_value: i64) -> bool {
        if hwnd_value == 0 {
            return false;
        }
        let hwnd = hwnd_value as usize as Hwnd;
        unsafe {
            SetCapture(hwnd);
            GetCapture() == hwnd
        }
    }

    pub fn end() -> bool {
        unsafe { ReleaseCapture() != 0 }
    }
}

#[cfg(not(target_os = "windows"))]
mod native_mouse_capture {
    pub fn begin(_hwnd_value: i64) -> bool {
        false
    }
    pub fn end() -> bool {
        false
    }
}

#[derive(Debug, Clone, PartialEq)]
struct CompanionMovedPresentation {
    companion_id: String,
    x: f64,
    y: f64,
    velocity_x: f64,
    velocity_y: f64,
    grounded: bool,
    movement_state: String,
    motion: String,
    sequence: u64,
}

fn parse_companion_moved(data: &serde_json::Value) -> Option<CompanionMovedPresentation> {
    let position = data.get("position")?;
    if position.get("space")?.as_str()? != "desktop-logical"
        || position.get("anchor")?.as_str()? != "character-feet"
    {
        return None;
    }

    let motion = data.get("motion")?.as_str()?;
    if !matches!(motion, "continuous" | "authoritative-snap" | "teleport") {
        return None;
    }

    let movement_state = data.get("movementState")?.as_str()?;
    if !matches!(
        movement_state,
        "stationary"
            | "sitting"
            | "walking"
            | "climbing"
            | "climb-ready"
            | "hanging"
            | "airborne-rising"
            | "airborne-falling"
    ) {
        return None;
    }

    let velocity = data.get("velocity")?;
    let x = position.get("x")?.as_f64()?;
    let y = position.get("y")?.as_f64()?;
    let velocity_x = velocity.get("x")?.as_f64()?;
    let velocity_y = velocity.get("y")?.as_f64()?;

    if !x.is_finite() || !y.is_finite() || !velocity_x.is_finite() || !velocity_y.is_finite() {
        return None;
    }

    Some(CompanionMovedPresentation {
        companion_id: data.get("companionId")?.as_str()?.to_owned(),
        x,
        y,
        velocity_x,
        velocity_y,
        grounded: data.get("grounded")?.as_bool()?,
        movement_state: movement_state.to_owned(),
        motion: motion.to_owned(),
        sequence: data.get("sequence")?.as_u64()?,
    })
}

#[derive(Debug, Clone, PartialEq)]
struct CompanionPresentationState {
    companion_id: String,
    body_id: u64,
    x: f64,
    y: f64,
    velocity_x: f64,
    velocity_y: f64,
    grounded: bool,
    movement_state: String,
    attachment_state: String,
    surface_kind: Option<String>,
    facing: String,
    update_kind: String,
    sequence: u64,
    revision: u64,
}

fn parse_companion_presentation_state(
    data: &serde_json::Value,
) -> Option<CompanionPresentationState> {
    if data.get("schemaVersion")?.as_u64()? != 1 {
        return None;
    }
    let feet = data.get("desktopFeet")?;
    if feet.get("space")?.as_str()? != "desktop-logical"
        || feet.get("anchor")?.as_str()? != "character-feet"
    {
        return None;
    }
    let velocity = data.get("velocity")?;
    let x = feet.get("x")?.as_f64()?;
    let y = feet.get("y")?.as_f64()?;
    let velocity_x = velocity.get("x")?.as_f64()?;
    let velocity_y = velocity.get("y")?.as_f64()?;
    if !x.is_finite() || !y.is_finite() || !velocity_x.is_finite() || !velocity_y.is_finite() {
        return None;
    }

    let movement_state = data.get("movementState")?.as_str()?;
    if !matches!(
        movement_state,
        "stationary"
            | "sitting"
            | "walking"
            | "climbing"
            | "climb-ready"
            | "hanging"
            | "airborne-rising"
            | "airborne-falling"
    ) {
        return None;
    }
    let attachment_state = data.get("attachmentState")?.as_str()?;
    if !matches!(
        attachment_state,
        "grounded" | "airborne" | "attached" | "hanging"
    ) {
        return None;
    }
    let surface_kind = data
        .get("surfaceKind")
        .and_then(serde_json::Value::as_str)
        .filter(|kind| {
            matches!(
                *kind,
                "desktop_floor"
                    | "taskbar_top"
                    | "dock_top"
                    | "window_top"
                    | "monitor_edge"
                    | "window_left"
                    | "window_right"
                    | "window_bottom"
                    | "widget_edge"
                    | "floating_panel_edge"
                    | "custom"
            )
        })
        .map(str::to_owned);
    let facing = data.get("facing")?.as_str()?;
    if !matches!(facing, "left" | "right" | "unchanged") {
        return None;
    }
    let update_kind = data.get("updateKind")?.as_str()?;
    if !matches!(
        update_kind,
        "continuous" | "spawn" | "drag-commit" | "correction" | "teleport"
    ) {
        return None;
    }

    Some(CompanionPresentationState {
        companion_id: data.get("companionId")?.as_str()?.to_owned(),
        body_id: data.get("bodyId")?.as_u64()?,
        x,
        y,
        velocity_x,
        velocity_y,
        grounded: data.get("grounded")?.as_bool()?,
        movement_state: movement_state.to_owned(),
        attachment_state: attachment_state.to_owned(),
        surface_kind,
        facing: facing.to_owned(),
        update_kind: update_kind.to_owned(),
        sequence: data.get("sequence")?.as_u64()?,
        revision: data.get("revision")?.as_u64()?,
    })
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProactiveSuggestionWire {
    schema: String,
    suggestion_id: String,
    skill_id: String,
    action_id: String,
    observed_event_id: String,
    observed_event_type: String,
    privacy_projection: String,
    requires_user_choice: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProactivePreferencesWire {
    schema: String,
    enabled: bool,
    allowed_skill_ids: Vec<String>,
    quiet_hours_enabled: bool,
    quiet_start_minute: u16,
    quiet_end_minute: u16,
    cooldown_minutes: u16,
    suppress_when_do_not_disturb: bool,
    suppress_when_session_locked: bool,
}

fn valid_proactive_skill_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty()
        || bytes.len() > 128
        || !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit()
    {
        return false;
    }
    bytes.iter().all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(*byte, b'.' | b'_' | b'-')
    })
}

fn proactive_preferences_envelope(raw_json: &str) -> Option<Envelope> {
    if raw_json.is_empty() || raw_json.len() > 8_192 {
        return None;
    }
    let wire: ProactivePreferencesWire = serde_json::from_str(raw_json).ok()?;
    if wire.schema != "ocp.proactive-preferences/1"
        || wire.allowed_skill_ids.len() > 64
        || wire.quiet_start_minute >= 1440
        || wire.quiet_end_minute >= 1440
        || (wire.quiet_hours_enabled && wire.quiet_start_minute == wire.quiet_end_minute)
        || !(1..=1440).contains(&wire.cooldown_minutes)
        || wire
            .allowed_skill_ids
            .iter()
            .any(|skill_id| !valid_proactive_skill_id(skill_id))
    {
        return None;
    }
    let mut seen = std::collections::HashSet::new();
    if wire
        .allowed_skill_ids
        .iter()
        .any(|skill_id| !seen.insert(skill_id.as_str()))
    {
        return None;
    }

    Envelope::new(
        "ocp.runtime.proactive-preferences-changed",
        "runtime",
        serde_json::json!({
            "schema": wire.schema,
            "enabled": wire.enabled,
            "allowedSkillIds": wire.allowed_skill_ids,
            "quietHoursEnabled": wire.quiet_hours_enabled,
            "quietStartMinute": wire.quiet_start_minute,
            "quietEndMinute": wire.quiet_end_minute,
            "cooldownMinutes": wire.cooldown_minutes,
            "suppressWhenDoNotDisturb": wire.suppress_when_do_not_disturb,
            "suppressWhenSessionLocked": wire.suppress_when_session_locked,
        }),
    )
    .ok()
}

fn companion_position_request_envelope(companion_id: &str, x: f64, y: f64) -> Option<Envelope> {
    if companion_id.trim().is_empty() || !x.is_finite() || !y.is_finite() {
        return None;
    }
    Envelope::new(
        "ocp.runtime.companion-position-requested",
        "runtime",
        serde_json::json!({
            "companionId": companion_id,
            "position": {
                "space": "desktop-logical",
                "anchor": "character-feet",
                "x": x,
                "y": y,
            },
            "mode": "authoritative-snap",
        }),
    )
    .ok()
}

fn companion_movement_request_envelope(companion_id: &str, action: &str) -> Option<Envelope> {
    if companion_id.trim().is_empty()
        || !matches!(
            action,
            "walk-left"
                | "walk-right"
                | "climb-up"
                | "climb-down"
                | "hang-left"
                | "hang-right"
                | "hang-to-center"
                | "hang-to-far-edge"
                | "hang-to-climb-down-edge"
                | "detach"
                | "teleport-current-monitor"
                | "stop"
        )
    {
        return None;
    }
    Envelope::new(
        "ocp.runtime.companion-movement-requested",
        "runtime",
        serde_json::json!({
            "schemaVersion": 1,
            "companionId": companion_id,
            "action": action,
            "edgeBehavior": "stop-at-edge",
            "source": "offline-presence",
        }),
    )
    .ok()
}

/// POC-only publisher public key. This is the public half of the demo key
/// used by `pack_character`; Runtime never contains a signing/private key.
const POC_BIBLE_KEY_ID: &str = "ed25519:demo-1";
const POC_BIBLE_PUBLIC_KEY: [u8; 32] = [
    234, 74, 108, 99, 226, 156, 82, 10, 190, 245, 80, 123, 19, 46, 197, 249, 149, 71, 118, 174,
    190, 190, 123, 146, 66, 30, 234, 105, 20, 70, 210, 44,
];

fn poc_character_trust_store() -> Result<TrustStore, String> {
    let key = VerifyingKey::from_bytes(&POC_BIBLE_PUBLIC_KEY)
        .map_err(|_| "Runtime POC trust store is invalid".to_owned())?;
    let mut trust = TrustStore::new();
    trust.add_key(POC_BIBLE_KEY_ID, key);
    Ok(trust)
}

fn install_verified_character_archive(
    source: &Path,
    packages_root: &Path,
) -> Result<(String, String), String> {
    install_verified_character_archive_with_expectations(
        source,
        packages_root,
        poc_character_trust_store()?,
        None,
        None,
        None,
    )
}

fn install_verified_character_archive_with_expectations(
    source: &Path,
    packages_root: &Path,
    trust: TrustStore,
    expected_sha256: Option<&str>,
    expected_signature_key_id: Option<&str>,
    expected_signature: Option<&str>,
) -> Result<(String, String), String> {
    let bytes = fs::read(source).map_err(|_| "Cannot read package file".to_owned())?;

    if let Some(expected) = expected_sha256 {
        let expected = expected.trim().to_ascii_lowercase();
        if expected.len() != 64 || !expected.chars().all(|ch| ch.is_ascii_hexdigit()) {
            return Err("Cloud package SHA-256 is invalid".to_owned());
        }
        let actual = format!("{:x}", Sha256::digest(&bytes));
        if actual != expected {
            return Err("Cloud package SHA-256 mismatch".to_owned());
        }
    }

    let package = load_package(&bytes, &trust)
        .map_err(|_| "Package signature, manifest, or asset digest was rejected".to_owned())?;

    if let Some(expected_key_id) = expected_signature_key_id {
        if expected_key_id.trim() != package.manifest.signature.key_id {
            return Err("Cloud signature key does not match the verified package".to_owned());
        }
    }
    if let Some(expected_value) = expected_signature {
        if expected_value.trim() != package.manifest.signature.value {
            return Err("Cloud signature metadata does not match the verified package".to_owned());
        }
    }
    if !matches!(package.manifest.package_type, PackageType::Character) {
        return Err("Only character packages can be installed here".to_owned());
    }

    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&package.archive_bytes))
        .map_err(|_| "Verified package could not be read".to_owned())?;
    let mut entry_bytes = Vec::new();
    archive
        .by_name(&package.manifest.entry)
        .map_err(|_| "Verified package entry is missing".to_owned())?
        .read_to_end(&mut entry_bytes)
        .map_err(|_| "Verified package entry could not be read".to_owned())?;
    let entry = parse_character_entry(&entry_bytes)
        .map_err(|_| "Character entry was rejected".to_owned())?;
    let declared: Vec<&str> = package
        .manifest
        .assets
        .iter()
        .map(|asset| asset.path.as_str())
        .collect();
    validate_character_entry(&entry, &declared)
        .map_err(|_| "Character assets were rejected".to_owned())?;
    let target = packages_root
        .join(&package.manifest.id)
        .join(&package.manifest.version);
    if target.exists() {
        return Err("This character version is already installed".to_owned());
    }
    let staging = packages_root.join(format!(
        ".staging-{}-{}",
        package.manifest.id, package.manifest.version
    ));
    if staging.exists() {
        return Err("A previous installation needs recovery".to_owned());
    }
    fs::create_dir_all(&staging).map_err(|_| "Cannot create install directory".to_owned())?;
    let mut files = vec![(
        "manifest.json".to_owned(),
        serde_json::to_vec(&package.manifest)
            .map_err(|_| "Verified manifest could not be serialized".to_owned())?,
    )];
    for asset in &package.manifest.assets {
        let mut data = Vec::new();
        archive
            .by_name(&asset.path)
            .map_err(|_| "Verified asset is missing".to_owned())?
            .read_to_end(&mut data)
            .map_err(|_| "Verified asset could not be read".to_owned())?;
        files.push((asset.path.clone(), data));
    }
    for (relative, data) in files {
        let output = staging.join(relative);
        let parent = output
            .parent()
            .ok_or_else(|| "Invalid package destination".to_owned())?;
        fs::create_dir_all(parent).map_err(|_| "Cannot create asset directory".to_owned())?;
        fs::write(output, data).map_err(|_| "Cannot write verified asset".to_owned())?;
    }
    fs::create_dir_all(
        target
            .parent()
            .ok_or_else(|| "Invalid character destination".to_owned())?,
    )
    .map_err(|_| "Cannot create character directory".to_owned())?;
    fs::rename(staging, target).map_err(|_| "Cannot finalize character installation".to_owned())?;
    Ok((package.manifest.id, package.manifest.version))
}

#[cfg(feature = "agent-pack-marketplace-preview")]
mod agent_pack_cloud;
mod cloud_package;

struct OcpExtension;

#[gdextension]
unsafe impl ExtensionLibrary for OcpExtension {
    fn on_stage_init(stage: InitStage) {
        #[cfg(target_os = "windows")]
        if stage == InitStage::Scene {
            windows_app_identity::apply();
        }
    }
}

/// One item handed from a background thread to the main-thread `process()`.
enum Inbound {
    Envelope(Envelope),
    Disconnected,
    Reconnected,
}

/// Reconnect backoff (RUNTIME_API §4.4: retry with backoff, re-auth on
/// reconnect, no decisions queued while disconnected).
const RECONNECT_BACKOFF: Duration = Duration::from_secs(2);

#[derive(GodotClass)]
#[class(base=Node)]
pub struct OcpRuntimeBridge {
    base: Base<Node>,
    // Privileged, typed one-shot Host bootstrap; never exported to Godot signals.
    #[cfg(all(windows, feature = "agent-host-bootstrap"))]
    agent_host_bootstrap: Option<ocp_ipc::host_bootstrap::HostBootstrapPayload>,
    #[cfg(all(windows, feature = "agent-host-bootstrap"))]
    agent_cloud_proof: agent_cloud_proof::NativeAgentCloudProof,
    inbox: Option<Receiver<Inbound>>,
    outbox: Option<Sender<Envelope>>,
    connected: bool,
    /// I7 V1 slice 4b: `speech-completed` is no longer faked at dispatch time —
    /// it fires when GDScript reports playback done. This maps each in-flight
    /// `speechId` to its causing `speech-requested` envelope id so the deferred
    /// outcome stays correlated (NFR-004). Cleared on completion.
    pending_speech: std::collections::HashMap<uuid::Uuid, uuid::Uuid>,
    /// I8A slice 1: `animation-completed` is likewise no longer faked at
    /// dispatch — it fires when GDScript reports the animation actually ended.
    /// `animation-requested` carries no per-request id (unlike `speechId`), so
    /// the bridge mints an **animation instance token** per request, passes it
    /// to the signal, and maps it here to the causing envelope id for the
    /// deferred, correlated `animation-completed`. Cleared on completion.
    pending_animation: std::collections::HashMap<uuid::Uuid, uuid::Uuid>,
    /// I8A slice 2b: `emotion-presented`'s `expressionSet`/`fallback` are no
    /// longer hardcoded at dispatch — only GDScript (the Expression module,
    /// RFC-0008 §4.1) knows which expression it actually rendered. Same
    /// instance-token bridge as animations: mint per emotion-changed, map to
    /// the cause envelope, emit the honest outcome on GDScript's report.
    pending_emotion: std::collections::HashMap<uuid::Uuid, uuid::Uuid>,
    /// G8 opt-in render-host lifecycle. This bridge only reports lifecycle;
    /// native HWND ownership remains outside Godot until production G8 passes.
    render_host_attached: bool,
    worker_stop: Arc<AtomicBool>,
    worker_threads: Vec<thread::JoinHandle<()>>,
    resource_probe: resource_probe::ResourceProbe,
    credential_broker: Option<credential_broker::CredentialBroker>,
    voice_vad: VoiceActivityDetector,
    voice_aec: AcousticEchoCanceller,
    wake_word: Option<WakeWordDetector>,
    wake_word_error: String,
}

/// The local WAV path for an `audioRef` id (I7 V1 slice 4b, file-backed audio
/// store). `OCP_AUDIO_DIR` overrides the default temp location; the kernel's
/// audio store and this runtime must agree on it (they are co-located).
fn audio_clip_path(id: uuid::Uuid) -> std::path::PathBuf {
    let dir = std::env::var_os("OCP_AUDIO_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("ocp-audio"));
    dir.join(format!("{id}.wav"))
}

fn progression_event_id(event_json: &str) -> Result<String, String> {
    let value: serde_json::Value = serde_json::from_str(event_json)
        .map_err(|_| "Progression event is not valid JSON".to_owned())?;
    let event_id = value
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "Progression event id is required".to_owned())?;
    uuid::Uuid::parse_str(event_id).map_err(|_| "Progression event id is not a UUID".to_owned())?;
    Ok(event_id.to_owned())
}

fn open_progression_queue(database_path: &Path) -> Result<Connection, String> {
    if database_path.as_os_str().is_empty() {
        return Err("Progression queue database path is required".to_owned());
    }
    if let Some(parent) = database_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|_| "Cannot create progression queue directory".to_owned())?;
    }
    let connection = Connection::open(database_path)
        .map_err(|_| "Cannot open progression queue database".to_owned())?;
    connection
        .busy_timeout(Duration::from_secs(2))
        .map_err(|_| "Cannot configure progression queue database".to_owned())?;
    connection
        .execute_batch(
            "PRAGMA journal_mode=WAL;\n\
             CREATE TABLE IF NOT EXISTS progression_pending_events (\n\
               event_id TEXT PRIMARY KEY NOT NULL,\n\
               event_json TEXT NOT NULL,\n\
               created_at_ms INTEGER NOT NULL\n\
             );\n\
             CREATE INDEX IF NOT EXISTS idx_progression_pending_created\n\
               ON progression_pending_events(created_at_ms, event_id);\n\
             CREATE TABLE IF NOT EXISTS progression_projection_cache (\n\
               user_id TEXT PRIMARY KEY NOT NULL,\n\
               projection_json TEXT NOT NULL,\n\
               updated_at_ms INTEGER NOT NULL\n\
             );",
        )
        .map_err(|_| "Cannot initialize progression queue database".to_owned())?;
    Ok(connection)
}

fn progression_queue_enqueue_db(database_path: &Path, event_json: &str) -> Result<bool, String> {
    let event_id = progression_event_id(event_json)?;
    let connection = open_progression_queue(database_path)?;
    let inserted = connection
        .execute(
            "INSERT OR IGNORE INTO progression_pending_events(event_id, event_json, created_at_ms) VALUES (?1, ?2, ?3)",
            params![event_id, event_json, chrono::Utc::now().timestamp_millis()],
        )
        .map_err(|_| "Cannot enqueue progression event".to_owned())?;
    Ok(inserted == 1)
}

fn progression_queue_list_db(database_path: &Path, limit: usize) -> Result<Vec<String>, String> {
    let connection = open_progression_queue(database_path)?;
    let safe_limit = limit.clamp(1, 100);
    let mut statement = connection
        .prepare(
            "SELECT event_json FROM progression_pending_events ORDER BY created_at_ms ASC, event_id ASC LIMIT ?1",
        )
        .map_err(|_| "Cannot read progression queue".to_owned())?;
    let rows = statement
        .query_map(params![safe_limit as i64], |row| row.get::<_, String>(0))
        .map_err(|_| "Cannot read progression queue".to_owned())?;
    let mut events = Vec::new();
    for row in rows {
        events.push(row.map_err(|_| "Cannot decode progression queue row".to_owned())?);
    }
    Ok(events)
}

fn progression_queue_ack_db(database_path: &Path, event_ids_json: &str) -> Result<usize, String> {
    let raw_ids: Vec<String> = serde_json::from_str(event_ids_json)
        .map_err(|_| "Progression acknowledgement ids are not valid JSON".to_owned())?;
    if raw_ids.is_empty() || raw_ids.len() > 100 {
        return Err("Progression acknowledgement batch must contain 1 to 100 ids".to_owned());
    }
    for event_id in &raw_ids {
        uuid::Uuid::parse_str(event_id)
            .map_err(|_| "Progression acknowledgement contains an invalid UUID".to_owned())?;
    }
    let mut connection = open_progression_queue(database_path)?;
    let transaction = connection
        .transaction()
        .map_err(|_| "Cannot start progression acknowledgement".to_owned())?;
    let mut removed = 0usize;
    for event_id in raw_ids {
        removed += transaction
            .execute(
                "DELETE FROM progression_pending_events WHERE event_id = ?1",
                params![event_id],
            )
            .map_err(|_| "Cannot acknowledge progression event".to_owned())?;
    }
    transaction
        .commit()
        .map_err(|_| "Cannot commit progression acknowledgement".to_owned())?;
    Ok(removed)
}

fn progression_projection_store_db(
    database_path: &Path,
    user_id: &str,
    projection_json: &str,
) -> Result<(), String> {
    uuid::Uuid::parse_str(user_id)
        .map_err(|_| "Progression projection user id is not a UUID".to_owned())?;
    let value: serde_json::Value = serde_json::from_str(projection_json)
        .map_err(|_| "Progression projection is not valid JSON".to_owned())?;
    let revision = value
        .get("revision")
        .and_then(serde_json::Value::as_i64)
        .ok_or_else(|| "Progression projection revision is required".to_owned())?;
    if revision < 0
        || !value
            .get("companions")
            .is_some_and(serde_json::Value::is_array)
    {
        return Err("Progression projection shape is invalid".to_owned());
    }

    let connection = open_progression_queue(database_path)?;
    connection
        .execute(
            "INSERT INTO progression_projection_cache(user_id, projection_json, updated_at_ms) \
             VALUES (?1, ?2, ?3) \
             ON CONFLICT(user_id) DO UPDATE SET \
               projection_json = excluded.projection_json, \
               updated_at_ms = excluded.updated_at_ms",
            params![
                user_id,
                projection_json,
                chrono::Utc::now().timestamp_millis()
            ],
        )
        .map_err(|_| "Cannot cache progression projection".to_owned())?;
    Ok(())
}

fn progression_projection_load_db(
    database_path: &Path,
    user_id: &str,
) -> Result<Option<String>, String> {
    uuid::Uuid::parse_str(user_id)
        .map_err(|_| "Progression projection user id is not a UUID".to_owned())?;
    let connection = open_progression_queue(database_path)?;
    let mut statement = connection
        .prepare("SELECT projection_json FROM progression_projection_cache WHERE user_id = ?1")
        .map_err(|_| "Cannot read progression projection cache".to_owned())?;
    let mut rows = statement
        .query(params![user_id])
        .map_err(|_| "Cannot read progression projection cache".to_owned())?;
    let Some(row) = rows
        .next()
        .map_err(|_| "Cannot read progression projection cache".to_owned())?
    else {
        return Ok(None);
    };
    let projection_json: String = row
        .get(0)
        .map_err(|_| "Cannot decode progression projection cache".to_owned())?;
    Ok(Some(projection_json))
}

impl OcpRuntimeBridge {
    fn shutdown_ipc_workers(&mut self) {
        self.worker_stop.store(true, Ordering::Release);
        // Closing the final Sender wakes the writer's blocking recv().
        self.outbox.take();
        // Dropping the main-thread receiver makes the reader return as soon as
        // its bounded socket read wakes.
        self.inbox.take();
        for worker in self.worker_threads.drain(..) {
            let _ = worker.join();
        }
    }
}

#[godot_api]
impl INode for OcpRuntimeBridge {
    fn init(base: Base<Node>) -> Self {
        Self {
            base,
            inbox: None,
            outbox: None,
            connected: false,
            #[cfg(all(windows, feature = "agent-host-bootstrap"))]
            agent_host_bootstrap: None,
            #[cfg(all(windows, feature = "agent-host-bootstrap"))]
            agent_cloud_proof: agent_cloud_proof::NativeAgentCloudProof::new(),
            pending_speech: std::collections::HashMap::new(),
            pending_animation: std::collections::HashMap::new(),
            pending_emotion: std::collections::HashMap::new(),
            render_host_attached: false,
            worker_stop: Arc::new(AtomicBool::new(false)),
            worker_threads: Vec::new(),
            resource_probe: resource_probe::ResourceProbe::default(),
            credential_broker: None,
            voice_vad: VoiceActivityDetector::new(VadConfig::default()),
            voice_aec: AcousticEchoCanceller::new(),
            wake_word: None,
            wake_word_error: String::new(),
        }
    }

    fn ready(&mut self) {
        #[cfg(all(windows, feature = "agent-host-bootstrap"))]
        if let Ok(pipe) = std::env::var("OCP_AGENT_BOOTSTRAP_PIPE") {
            // Fail-closed Agent only; the ordinary Desktop IPC path continues.
            // The parent is obtained from Windows process metadata, NOT UI JSON.
            use ocp_ipc::host_bootstrap::{
                receive_once, BootstrapAudience, TrustedBootstrapProcess,
            };
            let receive = (|| -> Result<_, String> {
                let host = TrustedBootstrapProcess::parent_of_current()
                    .map_err(|_| "parent process proof unavailable")?;
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| "Agent bootstrap executor unavailable")?;
                let packet = runtime
                    .block_on(receive_once(
                        &pipe,
                        &host,
                        BootstrapAudience::RuntimeNativeExtension,
                        Duration::from_secs(75),
                    ))
                    .map_err(|_| "Agent bootstrap process verification rejected")?;
                if packet.agent_server().is_none() {
                    return Err("Agent Kernel identity missing".to_owned());
                }
                Ok(packet)
            })();
            match receive {
                Ok(packet) => {
                    self.agent_host_bootstrap = Some(packet);
                }
                Err(reason) => godot_error!("OcpRuntimeBridge: {reason}; Agent disabled"),
            }
        }
        // Provisioning is out-of-band per packages/ipc::transport docs; the
        // skeleton reads env vars set by whatever launches the editor/build.
        // TODO(I2 follow-up): real secure token delivery from the kernel
        // launcher (DEPLOYMENT.md), not a bare env var.
        let socket_name =
            std::env::var("OCP_IPC_SOCKET").unwrap_or_else(|_| "ocp-runtime".to_owned());
        let token = std::env::var("OCP_IPC_TOKEN").unwrap_or_default();
        if token.is_empty() {
            godot_warn!(
                "OcpRuntimeBridge: OCP_IPC_TOKEN is not set — the kernel will reject the handshake (SEC-040)"
            );
        }

        let (in_tx, in_rx) = channel::<Inbound>();
        let (out_tx, out_rx) = channel::<Envelope>();
        self.inbox = Some(in_rx);
        self.outbox = Some(out_tx);

        self.worker_stop.store(false, Ordering::Release);
        let read_socket = socket_name.clone();
        let read_token = token.clone();
        let read_stop = Arc::clone(&self.worker_stop);
        self.worker_threads.push(thread::spawn(move || {
            read_loop(read_socket, read_token, in_tx, read_stop)
        }));
        let write_stop = Arc::clone(&self.worker_stop);
        self.worker_threads.push(thread::spawn(move || {
            write_loop(socket_name, token, out_rx, write_stop)
        }));
    }

    fn process(&mut self, _delta: f64) {
        let mut items = Vec::new();
        if let Some(rx) = &self.inbox {
            while let Ok(item) = rx.try_recv() {
                items.push(item);
            }
        }
        for item in items {
            match item {
                Inbound::Envelope(env) => self.dispatch(&env),
                Inbound::Disconnected => {
                    self.connected = false;
                    self.base_mut().emit_signal("connection_lost", &[]);
                }
                Inbound::Reconnected => {
                    self.connected = true;
                    self.base_mut().emit_signal("connection_restored", &[]);
                }
            }
        }
    }

    fn exit_tree(&mut self) {
        self.resource_probe.stop();
        // Dispose the privileged opt-in bootstrap immediately on Runtime exit.
        // Zeroizing<String> prevents keeping the SEC-040 secret alive for a
        // Godot object that may outlive its scene/node lifecycle.
        #[cfg(all(windows, feature = "agent-host-bootstrap"))]
        self.agent_cloud_proof.revoke();
        #[cfg(all(windows, feature = "agent-host-bootstrap"))]
        self.agent_host_bootstrap.take();
        self.shutdown_ipc_workers();
    }
}

fn json_value_gstring(value: serde_json::Value) -> GString {
    let text = value.to_string();
    GString::from(text.as_str())
}

#[allow(clippy::too_many_arguments)]
#[godot_api]
impl OcpRuntimeBridge {
    /// S1.1M: invoked ONLY by the trusted CloudSession Service after a direct,
    /// explicit user activation. This never accepts a profileId, userId or
    /// session authority from UI JSON; Kernel independently verifies /v1/me.
    /// Result means a pending private challenge started, NOT a Cloud grant.
    #[func]
    fn agent_activate_cloud_proof(&mut self, token: GString, generation: i64) -> bool {
        #[cfg(all(windows, feature = "agent-host-bootstrap"))]
        {
            if generation <= 0 {
                return false;
            }
            let Some(boot) = self.agent_host_bootstrap.as_ref() else {
                return false;
            };
            self.agent_cloud_proof
                .activate(
                    boot,
                    zeroize::Zeroizing::new(token.to_string()),
                    generation as u64,
                )
                .is_ok()
        }
        #[cfg(not(all(windows, feature = "agent-host-bootstrap")))]
        {
            let _ = (token, generation);
            false
        }
    }

    /// Called synchronously from the CloudSession invalidation signal. This
    /// stops the native proof worker and drops its OS-pinned private pipe.
    /// No Task execution or UI-owned grant is created by this API.
    #[func]
    fn agent_revoke_cloud_proof(&mut self) -> bool {
        #[cfg(all(windows, feature = "agent-host-bootstrap"))]
        {
            self.agent_cloud_proof.revoke()
        }
        #[cfg(not(all(windows, feature = "agent-host-bootstrap")))]
        {
            false
        }
    }

    /// Separate Scheduler consent; no token or identity enters the command body.
    #[func]
    fn agent_scheduler_start(
        &mut self,
        token: GString,
        generation: i64,
        request_id: GString,
    ) -> bool {
        #[cfg(all(windows, feature = "agent-scheduler-experimental"))]
        {
            if generation <= 0 {
                return false;
            }
            let Ok(id) = uuid::Uuid::parse_str(&request_id.to_string()) else {
                return false;
            };
            let Some(boot) = self.agent_host_bootstrap.as_ref() else {
                return false;
            };
            self.agent_cloud_proof
                .start_scheduler(
                    boot,
                    zeroize::Zeroizing::new(token.to_string()),
                    generation as u64,
                    id,
                )
                .is_ok()
        }
        #[cfg(not(all(windows, feature = "agent-scheduler-experimental")))]
        {
            let _ = (token, generation, request_id);
            false
        }
    }

    #[func]
    fn agent_scheduler_submit(
        &mut self,
        generation: i64,
        request_id: GString,
        request: GString,
    ) -> bool {
        #[cfg(all(windows, feature = "agent-scheduler-experimental"))]
        {
            if generation <= 0 {
                return false;
            }
            let Ok(id) = uuid::Uuid::parse_str(&request_id.to_string()) else {
                return false;
            };
            self.agent_cloud_proof
                .scheduler_submit(generation as u64, id, &request.to_string())
        }
        #[cfg(not(all(windows, feature = "agent-scheduler-experimental")))]
        {
            let _ = (generation, request_id, request);
            false
        }
    }

    #[func]
    fn agent_scheduler_take_result(&mut self, generation: i64) -> GString {
        #[cfg(all(windows, feature = "agent-scheduler-experimental"))]
        {
            if generation <= 0 {
                return GString::from("");
            }
            GString::from(
                self.agent_cloud_proof
                    .take_scheduler_result(generation as u64)
                    .unwrap_or_default()
                    .as_str(),
            )
        }
        #[cfg(not(all(windows, feature = "agent-scheduler-experimental")))]
        {
            let _ = generation;
            GString::from("")
        }
    }

    /// Trusted CloudSession invokes this ONLY for one explicit user request.
    /// The Cloud bearer is never placed in Shell IPC, Task JSON or events.
    /// A pending result is not an authorization or proof of Task success.
    #[func]
    fn agent_preview_meeting_notes(
        &mut self,
        token: GString,
        generation: i64,
        protected_notes: GString,
        request_key: GString,
        account_binding: GString,
        use_local_model: bool,
    ) -> bool {
        #[cfg(all(windows, feature = "agent-task-preview"))]
        {
            if generation <= 0 {
                return false;
            }
            // DPAPI requires the same Windows logon identity as Electron
            // Main. Never accept plaintext notes from Godot/command file.
            let Ok(notes) = crate::agent_dpapi::decrypt_notes(
                &protected_notes.to_string(),
                &account_binding.to_string(),
            ) else {
                return false;
            };
            let Some(boot) = self.agent_host_bootstrap.as_ref() else {
                return false;
            };
            self.agent_cloud_proof
                .start_preview_meeting_notes(
                    boot,
                    zeroize::Zeroizing::new(token.to_string()),
                    generation as u64,
                    notes,
                    request_key.to_string(),
                    use_local_model,
                )
                .is_ok()
        }
        #[cfg(not(all(windows, feature = "agent-task-preview")))]
        {
            let _ = (
                token,
                generation,
                protected_notes,
                request_key,
                account_binding,
                use_local_model,
            );
            false
        }
    }

    /// S7 opt-in, verified owner-bound delegation preview. Kernel controls
    /// Task ownership; untrusted UI identifiers never become credentials.
    #[func]
    fn agent_preview_delegation_request(
        &mut self,
        token: GString,
        generation: i64,
        task_id: GString,
        child_id: GString,
        request_key: GString,
        operation: GString,
    ) -> bool {
        #[cfg(all(windows, feature = "agent-delegation-experimental"))]
        {
            if generation <= 0 { return false; }
            let Ok(task) = uuid::Uuid::parse_str(task_id.to_string().as_str()) else { return false; };
            let Ok(child) = uuid::Uuid::parse_str(child_id.to_string().as_str()) else { return false; };
            let Some(boot) = self.agent_host_bootstrap.as_ref() else { return false; };
            self.agent_cloud_proof.start_preview_delegation_request(
                boot,
                zeroize::Zeroizing::new(token.to_string()),
                generation as u64,
                task,
                child,
                request_key.to_string(),
                operation.to_string().as_str(),
            ).is_ok()
        }
        #[cfg(not(all(windows, feature = "agent-delegation-experimental")))]
        {
            let _ = (token, generation, task_id, child_id, request_key, operation);
            false
        }
    }

    /// Consume a completed preview result once; the OS-pinned native worker
    /// owns it until this direct trusted CloudSession call. No EventBus copy.
    #[func]
    fn agent_take_meeting_notes_result(&mut self) -> GString {
        #[cfg(all(windows, feature = "agent-task-preview"))]
        {
            GString::from(
                self.agent_cloud_proof
                    .take_preview_result()
                    .unwrap_or_default()
                    .as_str(),
            )
        }
        #[cfg(not(all(windows, feature = "agent-task-preview")))]
        {
            GString::from("")
        }
    }

    /// QA-only fixed offline mock email. Electron MAIN must obtain explicit
    /// consent before this Runtime method can be reached. The Kernel's real
    /// OS-pinned native dialog remains the only place for Allow Once/Deny.
    #[func]
    fn agent_preview_mock_email(
        &mut self,
        token: GString,
        generation: i64,
        request_key: GString,
    ) -> bool {
        #[cfg(all(windows, feature = "agent-task-preview"))]
        {
            if generation <= 0 {
                return false;
            }
            let Some(boot) = self.agent_host_bootstrap.as_ref() else {
                return false;
            };
            self.agent_cloud_proof
                .start_preview_mock_email(
                    boot,
                    zeroize::Zeroizing::new(token.to_string()),
                    generation as u64,
                    request_key.to_string(),
                )
                .is_ok()
        }
        #[cfg(not(all(windows, feature = "agent-task-preview")))]
        {
            let _ = (token, generation, request_key);
            false
        }
    }

    #[func]
    fn agent_take_mock_email_result(&mut self) -> GString {
        #[cfg(all(windows, feature = "agent-task-preview"))]
        {
            GString::from(
                self.agent_cloud_proof
                    .take_preview_result()
                    .unwrap_or_default()
                    .as_str(),
            )
        }
        #[cfg(not(all(windows, feature = "agent-task-preview")))]
        {
            GString::from("")
        }
    }

    /// Safe diagnostic state: no token, SID, profileId, pipe, or Cloud user.
    #[func]
    fn agent_cloud_proof_state(&self) -> GString {
        #[cfg(all(windows, feature = "agent-host-bootstrap"))]
        {
            let state = match self.agent_cloud_proof.state() {
                agent_cloud_proof::ProofState::Idle => "disabled",
                agent_cloud_proof::ProofState::Pending => "pending",
                agent_cloud_proof::ProofState::Verified => "verified-cloud-only",
                agent_cloud_proof::ProofState::Revoked => "revoked",
                agent_cloud_proof::ProofState::Failed => "denied",
            };
            GString::from(state)
        }
        #[cfg(not(all(windows, feature = "agent-host-bootstrap")))]
        {
            GString::from("disabled")
        }
    }

    /// Lazily start the ADR-0042 Windows-only credential broker. The returned
    /// launch arguments are passed directly to Electron main by trusted Runtime
    /// code; renderer code never receives the pipe name or capability.
    #[func]
    fn start_credential_broker(&mut self, capability: GString) -> PackedStringArray {
        if self.credential_broker.is_none() {
            let capability = capability.to_string();
            let mut hasher = Sha256::new();
            hasher.update(capability.as_bytes());
            hasher.update(std::process::id().to_le_bytes());
            hasher.update(
                chrono::Utc::now()
                    .timestamp_nanos_opt()
                    .unwrap_or_default()
                    .to_le_bytes(),
            );
            let digest = hasher.finalize();
            let suffix = digest[..16]
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            self.credential_broker = credential_broker::CredentialBroker::start(
                format!("ocp-credential-{suffix}"),
                capability,
            );
        }
        let mut result = PackedStringArray::new();
        if let Some(broker) = &self.credential_broker {
            for argument in broker.launch_arguments() {
                let argument = GString::from(argument.as_str());
                result.push(&argument);
            }
        }
        result
    }

    /// Return a read-only resource snapshot for the Runtime widget.
    ///
    /// System pressure and OCP-owned memory are intentionally separate. The
    /// previous contract exposed whole-machine RAM as "memory_percent", which
    /// made the UI look as if OCP itself consumed that percentage. Keep the
    /// system percentages for pressure policy, but also report a bounded
    /// process-family breakdown so Settings can show the actual OCP footprint.
    #[func]
    fn resource_usage(&mut self) -> Dictionary<Variant, Variant> {
        let mut usage: Dictionary<Variant, Variant> = Dictionary::new();
        let Some(sample) = self.resource_probe.poll() else {
            usage.set("available", false);
            return usage;
        };
        usage.set("available", true);
        usage.set("system_cpu_percent", sample.system_cpu_percent);
        usage.set("system_memory_percent", sample.system_memory_percent);
        usage.set("ocp_memory_bytes", sample.ocp_memory_bytes as i64);
        usage.set("runtime_memory_bytes", sample.runtime_memory_bytes as i64);
        usage.set("desktop_shell_memory_bytes", sample.desktop_shell_memory_bytes as i64);
        usage.set("kernel_memory_bytes", sample.kernel_memory_bytes as i64);
        usage.set("native_host_memory_bytes", sample.native_host_memory_bytes as i64);
        usage.set("ai_memory_bytes", sample.ai_memory_bytes as i64);
        usage.set("sampled_at_ms", sample.sampled_at_ms);
        usage.set("scan_ms", sample.scan_ms);
        usage
    }

    /// Store one AI-provider credential in the OS keystore. The secret is never
    /// written to Godot settings, IPC envelopes, logs, or return values.
    #[func]
    fn store_provider_credential(
        &mut self,
        provider_id: GString,
        credential: GString,
    ) -> Dictionary<Variant, Variant> {
        let provider_id = provider_id.to_string().trim().to_owned();
        let credential = credential.to_string();
        let mut result: Dictionary<Variant, Variant> = Dictionary::new();
        if provider_id.is_empty() || credential.trim().is_empty() {
            result.set("ok", false);
            result.set("error", "Provider id and credential are required");
            return result;
        }

        let store = OsKeystoreCredentialStore::new("ocp-ai-provider");
        match store.set(&provider_id, &credential) {
            Ok(()) => {
                result.set("ok", true);
                result.set("provider_id", provider_id);
                result.set("present", true);
            }
            Err(_) => {
                result.set("ok", false);
                result.set("error", "OS credential store unavailable");
            }
        }
        result
    }

    /// Query credential presence without exposing the secret back to GDScript.
    #[func]
    fn provider_credential_present(&mut self, provider_id: GString) -> bool {
        let provider_id = provider_id.to_string().trim().to_owned();
        if provider_id.is_empty() {
            return false;
        }
        OsKeystoreCredentialStore::new("ocp-ai-provider")
            .get(&provider_id)
            .is_some()
    }

    /// Remove a provider credential from the same OS-keystore namespace used
    /// by the kernel AI Router.
    #[func]
    fn delete_provider_credential(&mut self, provider_id: GString) -> Dictionary<Variant, Variant> {
        let provider_id = provider_id.to_string().trim().to_owned();
        let mut result: Dictionary<Variant, Variant> = Dictionary::new();
        if provider_id.is_empty() {
            result.set("ok", false);
            result.set("error", "Provider id is required");
            return result;
        }

        let store = OsKeystoreCredentialStore::new("ocp-ai-provider");
        match store.delete(&provider_id) {
            Ok(()) => {
                result.set("ok", true);
                result.set("provider_id", provider_id);
                result.set("present", false);
            }
            Err(_) => {
                result.set("ok", false);
                result.set("error", "OS credential store unavailable");
            }
        }
        result
    }

    /// Persist the hosted-cloud refresh token in an OS-keystore namespace that
    /// is separate from AI provider credentials. The token is never written to
    /// Godot settings, SQLite, IPC, or logs.
    #[func]
    fn store_cloud_refresh_token(
        &mut self,
        refresh_token: GString,
    ) -> Dictionary<Variant, Variant> {
        let token = refresh_token.to_string();
        let mut result: Dictionary<Variant, Variant> = Dictionary::new();
        if token.trim().is_empty() {
            result.set("ok", false);
            result.set("error", "Refresh token is required");
            return result;
        }
        let store = OsKeystoreCredentialStore::new("ocp-cloud-session");
        match store.set("refresh-token", &token) {
            Ok(()) => {
                result.set("ok", true);
                result.set("present", true);
            }
            Err(_) => {
                result.set("ok", false);
                result.set("error", "OS credential store unavailable");
            }
        }
        result
    }

    /// Read the refresh token only for immediate Cloud Auth rotation. Callers
    /// must not persist, log, or publish the returned value.
    #[func]
    fn load_cloud_refresh_token(&mut self) -> Dictionary<Variant, Variant> {
        let mut result: Dictionary<Variant, Variant> = Dictionary::new();
        let store = OsKeystoreCredentialStore::new("ocp-cloud-session");
        match store.get("refresh-token") {
            Some(token) if !token.trim().is_empty() => {
                result.set("ok", true);
                result.set("refresh_token", token);
            }
            _ => {
                result.set("ok", false);
                result.set("error", "Cloud refresh token unavailable");
            }
        }
        result
    }

    #[func]
    fn delete_cloud_refresh_token(&mut self) -> Dictionary<Variant, Variant> {
        let mut result: Dictionary<Variant, Variant> = Dictionary::new();
        let store = OsKeystoreCredentialStore::new("ocp-cloud-session");
        match store.delete("refresh-token") {
            Ok(()) => {
                result.set("ok", true);
                result.set("present", false);
            }
            Err(_) => {
                result.set("ok", false);
                result.set("error", "OS credential store unavailable");
            }
        }
        result
    }

    #[func]
    fn new_uuid_v7(&self) -> GString {
        let value = uuid::Uuid::now_v7().to_string();
        GString::from(value.as_str())
    }

    #[func]
    fn begin_native_mouse_capture(&mut self, native_window_handle: i64) -> bool {
        native_mouse_capture::begin(native_window_handle)
    }

    #[func]
    fn end_native_mouse_capture(&mut self) -> bool {
        native_mouse_capture::end()
    }

    /// G8 opt-in lifecycle bridge. The token is opaque to Godot and must be
    /// non-empty; this does not move or resize any native window.
    #[func]
    fn attach_render_surface(&mut self, companion_id: GString, host_token: GString) -> bool {
        if companion_id.to_string().trim().is_empty() || host_token.to_string().trim().is_empty() {
            return false;
        }
        self.render_host_attached = true;
        self.base_mut().emit_signal(
            "render_host_ready",
            &[companion_id.to_variant(), host_token.to_variant()],
        );
        true
    }

    #[func]
    fn set_render_client_size(&mut self, width: i64, height: i64) -> bool {
        if !self.render_host_attached || width <= 0 || height <= 0 {
            return false;
        }
        self.base_mut().emit_signal(
            "render_host_resized",
            &[width.to_variant(), height.to_variant()],
        );
        true
    }

    #[func]
    fn detach_render_surface(&mut self, companion_id: GString) -> bool {
        if !self.render_host_attached || companion_id.to_string().trim().is_empty() {
            return false;
        }
        self.render_host_attached = false;
        self.base_mut()
            .emit_signal("render_host_detached", &[companion_id.to_variant()]);
        true
    }

    /// Publish an authoritative desktop-feet drag commit to Kernel.
    /// Returning true means the validated envelope was queued to the IPC
    /// writer; Kernel remains the authority that resolves the final surface.
    #[func]
    fn commit_companion_position(&mut self, companion_id: GString, x: f64, y: f64) -> bool {
        let companion_id = companion_id.to_string();
        if companion_id.trim().is_empty() || !x.is_finite() || !y.is_finite() {
            return false;
        }

        let Some(env) = companion_position_request_envelope(&companion_id, x, y) else {
            return false;
        };

        self.outbox
            .as_ref()
            .is_some_and(|sender| sender.send(env).is_ok())
    }

    /// Publish the user's persisted Sprint3 proactive preferences to Kernel.
    /// Rust re-validates the complete bounded schema before it enters the
    /// authenticated INTENT_PUBLISH channel. This carries policy only and
    /// cannot request a Skill/action execution.
    #[func]
    fn publish_proactive_preferences(&mut self, preferences_json: GString) -> bool {
        let Some(env) = proactive_preferences_envelope(&preferences_json.to_string()) else {
            return false;
        };
        self.outbox
            .as_ref()
            .is_some_and(|sender| sender.send(env).is_ok())
    }

    /// Request a bounded, allowlisted autonomous movement. Kernel validates
    /// the request and remains the sole Physics/coordinate authority.
    #[func]
    fn request_companion_movement(&mut self, companion_id: GString, action: GString) -> bool {
        let Some(env) =
            companion_movement_request_envelope(&companion_id.to_string(), &action.to_string())
        else {
            return false;
        };
        self.outbox
            .as_ref()
            .is_some_and(|sender| sender.send(env).is_ok())
    }

    /// Request one serialized chat TTS chunk from the kernel voice router.
    /// Secrets and provider transport stay kernel-side; Runtime sends only the
    /// stable voice preference plus display-safe text.
    // Godot ABI surface: keeping these scalar arguments explicit avoids a
    // Dictionary/Variant bag at the script boundary and preserves the v1 wire contract.
    #[allow(clippy::too_many_arguments)]
    #[func]
    fn request_tts(
        &mut self,
        message_id: GString,
        chunk_index: i64,
        text: GString,
        voice: GString,
        provider_id: GString,
        model_id: GString,
        final_chunk: bool,
    ) -> bool {
        let (clean, _) = sanitize_display_text(&text.to_string());
        if clean.trim().is_empty() {
            return false;
        }
        let data = serde_json::json!({
            "schemaVersion": 1,
            "messageId": message_id.to_string(),
            "chunkIndex": chunk_index,
            "text": clean,
            "voice": voice.to_string(),
            "providerId": provider_id.to_string(),
            "modelId": model_id.to_string(),
            "final": final_chunk,
            "companionId": "default",
        });
        let Ok(env) = Envelope::new("ocp.runtime.tts-requested", "runtime", data) else {
            return false;
        };
        self.outbox
            .as_ref()
            .is_some_and(|sender| sender.send(env).is_ok())
    }

    /// Request one low-latency streaming chat TTS chunk from the kernel voice
    /// router. Kernel falls back to the normal whole-clip router when the
    /// selected provider cannot stream or the streaming credential is absent.
    #[allow(clippy::too_many_arguments)]
    #[func]
    fn request_tts_streaming(
        &mut self,
        message_id: GString,
        chunk_index: i64,
        text: GString,
        voice: GString,
        provider_id: GString,
        model_id: GString,
        final_chunk: bool,
    ) -> bool {
        let (clean, _) = sanitize_display_text(&text.to_string());
        if clean.trim().is_empty() {
            return false;
        }
        let data = serde_json::json!({
            "schemaVersion": 1,
            "messageId": message_id.to_string(),
            "chunkIndex": chunk_index,
            "text": clean,
            "voice": voice.to_string(),
            "providerId": provider_id.to_string(),
            "modelId": model_id.to_string(),
            "deliveryMode": "streaming",
            "final": final_chunk,
            "companionId": "default",
        });
        let Ok(env) = Envelope::new("ocp.runtime.tts-requested", "runtime", data) else {
            return false;
        };
        self.outbox
            .as_ref()
            .is_some_and(|sender| sender.send(env).is_ok())
    }

    /// Configure the optional offline sherpa-onnx wake-word detector. The model
    /// directory is local-only; microphone audio never leaves the process for
    /// wake-word detection. Missing/invalid models fail visibly and leave the
    /// detector disabled.
    #[func]
    fn voice_wake_word_configure(&mut self, model_dir: GString) -> bool {
        let model_dir = model_dir.to_string().trim().to_owned();
        if model_dir.is_empty() || model_dir.len() > 4096 {
            self.wake_word = None;
            self.wake_word_error = "wake-word model directory is missing or invalid".to_owned();
            return false;
        }
        let config = WakeWordConfig::from_model_dir(model_dir);
        match WakeWordDetector::create(&config) {
            Ok(detector) => {
                self.wake_word = Some(detector);
                self.wake_word_error.clear();
                true
            }
            Err(error) => {
                self.wake_word = None;
                self.wake_word_error = error;
                false
            }
        }
    }

    #[func]
    fn voice_wake_word_disable(&mut self) {
        self.wake_word = None;
        self.wake_word_error.clear();
    }

    #[func]
    fn voice_wake_word_reset(&mut self) {
        if let Some(detector) = self.wake_word.as_mut() {
            detector.reset();
        }
    }

    /// Feed one 16 kHz mono PCM16 frame to the offline detector. The return
    /// payload is intentionally tiny JSON so GDScript can distinguish
    /// unavailable / idle / detected without receiving model internals.
    #[func]
    fn voice_wake_word_process_pcm16(&mut self, pcm: PackedByteArray) -> GString {
        let bytes = pcm.as_slice();
        if bytes.is_empty() || bytes.len() > 64 * 1024 || !bytes.len().is_multiple_of(2) {
            return json_value_gstring(serde_json::json!({"ok": false, "error": "invalid-pcm"}));
        }
        let Some(detector) = self.wake_word.as_mut() else {
            return json_value_gstring(serde_json::json!({
                "ok": false,
                "error": if self.wake_word_error.is_empty() { "wake-word-unavailable" } else { self.wake_word_error.as_str() },
            }));
        };
        match detector.process_pcm16_le(bytes) {
            Ok(Some(hit)) => json_value_gstring(serde_json::json!({
                "ok": true,
                "detected": true,
                "keyword": hit.keyword,
                "startTimeSeconds": hit.start_time_seconds,
            })),
            Ok(None) => json_value_gstring(serde_json::json!({"ok": true, "detected": false})),
            Err(error) => {
                self.wake_word_error = error.clone();
                json_value_gstring(serde_json::json!({"ok": false, "error": error}))
            }
        }
    }

    #[func]
    fn voice_wake_word_status_json(&self) -> GString {
        json_value_gstring(serde_json::json!({
            "available": self.wake_word.is_some(),
            "error": self.wake_word_error,
            "backend": "sherpa-onnx-offline",
        }))
    }

    /// Reset the local acoustic echo canceller and discard stale far-end reference.
    #[func]
    fn voice_aec_reset(&mut self) {
        self.voice_aec.reset();
    }

    /// Feed the exact PCM rendered by OCP into the AEC far-end reference path.
    #[func]
    fn voice_aec_push_reference_pcm16(&mut self, pcm: PackedByteArray, sample_rate: i64) -> bool {
        let bytes = pcm.as_slice();
        if bytes.is_empty() || bytes.len() > 256 * 1024 || !bytes.len().is_multiple_of(2) {
            return false;
        }
        let Ok(sample_rate) = u32::try_from(sample_rate) else {
            return false;
        };
        if !(8_000..=96_000).contains(&sample_rate) {
            return false;
        }
        self.voice_aec.push_reference_pcm16_le(bytes, sample_rate);
        true
    }

    /// Return one echo-cancelled 16 kHz PCM16 microphone frame. Invalid input
    /// degrades to an empty packet so Godot can keep its original PCM fallback.
    #[func]
    fn voice_aec_process_pcm16(&mut self, pcm: PackedByteArray) -> PackedByteArray {
        let bytes = pcm.as_slice();
        if bytes.is_empty() || bytes.len() > 64 * 1024 || !bytes.len().is_multiple_of(2) {
            return PackedByteArray::new();
        }
        PackedByteArray::from(self.voice_aec.process_mic_pcm16_le(bytes).as_slice())
    }

    #[func]
    fn voice_aec_metrics_json(&self) -> GString {
        let metrics = self.voice_aec.metrics();
        json_value_gstring(serde_json::json!({
            "estimatedDelayMs": metrics.estimated_delay_ms,
            "referenceCorrelation": metrics.reference_correlation,
            "micRms": metrics.mic_rms,
            "referenceRms": metrics.reference_rms,
            "outputRms": metrics.output_rms,
            "erleDb": metrics.erle_db,
        }))
    }

    /// Reset the allocation-free client-side voice activity detector.
    #[func]
    fn voice_vad_reset(&mut self) {
        self.voice_vad.reset();
    }

    /// Calibrate VAD against the current microphone environment. Runtime
    /// measures a short startup noise window and sends its lower-percentile RMS
    /// here; the detector raises (never lowers) its start/continue thresholds.
    #[func]
    fn voice_vad_set_noise_floor(&mut self, noise_floor: f64) -> bool {
        if !noise_floor.is_finite() || !(0.0..=1.0).contains(&noise_floor) {
            return false;
        }
        self.voice_vad.set_noise_floor(noise_floor as f32);
        true
    }

    /// Raise/lower VAD thresholds while OCP's own TTS is audible. This is a
    /// lightweight acoustic echo guard rather than full echo cancellation: it
    /// suppresses typical speaker leakage but keeps the microphone open so a
    /// nearby user can still barge in with stronger speech.
    #[func]
    fn voice_vad_set_echo_guard(&mut self, enabled: bool) {
        let config = if enabled {
            VadConfig {
                start_threshold: 0.055,
                continue_threshold: 0.025,
                start_frames: 4,
                end_frames: 12,
            }
        } else {
            VadConfig::default()
        };
        self.voice_vad.set_config(config);
    }

    /// Process one PCM16 little-endian mono frame locally. Return codes are
    /// intentionally scalar for cheap Godot calls: -1 invalid, 0 silence,
    /// 1 speech-started, 2 speech-active, 3 speech-ended.
    #[func]
    fn voice_vad_process_pcm16(&mut self, pcm: PackedByteArray) -> i64 {
        let bytes = pcm.as_slice();
        if bytes.is_empty() || bytes.len() > 64 * 1024 || !bytes.len().is_multiple_of(2) {
            return -1;
        }
        let decision = self.voice_vad.process_pcm16_le_bytes(bytes);
        match decision.transition {
            Some(VadTransition::SpeechStarted) => 1,
            Some(VadTransition::SpeechEnded) => 3,
            None if decision.state == VadState::Speech => 2,
            None => 0,
        }
    }

    /// Start one client-VAD-controlled live ASR turn. The Gemini credential
    /// remains Kernel-side; Runtime sends only a bounded session id and optional
    /// BCP-47 language hints.
    #[func]
    fn request_asr_start(
        &mut self,
        session_id: GString,
        language_codes: PackedStringArray,
    ) -> bool {
        let session_id = session_id.to_string();
        let session_id = session_id.trim();
        if session_id.is_empty() || session_id.len() > 128 {
            return false;
        }
        let languages: Vec<String> = language_codes
            .as_slice()
            .iter()
            .map(ToString::to_string)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty() && value.len() <= 32)
            .take(4)
            .collect();
        let Ok(env) = Envelope::new(
            "ocp.runtime.asr-start",
            "runtime",
            serde_json::json!({
                "schemaVersion": 1,
                "sessionId": session_id,
                "languageCodes": languages,
            }),
        ) else {
            return false;
        };
        self.outbox
            .as_ref()
            .is_some_and(|sender| sender.send(env).is_ok())
    }

    /// Send one mono PCM16 audio chunk to the active ASR turn. Chunks are
    /// bounded before base64 encoding to keep IPC envelopes small and prevent
    /// accidental retention of long microphone buffers.
    #[func]
    fn request_asr_audio(
        &mut self,
        session_id: GString,
        pcm: PackedByteArray,
        sample_rate: i64,
    ) -> bool {
        let session_id = session_id.to_string();
        let session_id = session_id.trim();
        let bytes = pcm.as_slice();
        if session_id.is_empty()
            || session_id.len() > 128
            || sample_rate != 16_000
            || bytes.is_empty()
            || bytes.len() > 64 * 1024
            || !bytes.len().is_multiple_of(2)
        {
            return false;
        }
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        let Ok(env) = Envelope::new(
            "ocp.runtime.asr-audio",
            "runtime",
            serde_json::json!({
                "schemaVersion": 1,
                "sessionId": session_id,
                "sampleRate": sample_rate,
                "pcmBase64": encoded,
            }),
        ) else {
            return false;
        };
        self.outbox
            .as_ref()
            .is_some_and(|sender| sender.send(env).is_ok())
    }

    #[func]
    fn request_asr_end(&mut self, session_id: GString) -> bool {
        let session_id = session_id.to_string();
        let session_id = session_id.trim();
        if session_id.is_empty() || session_id.len() > 128 {
            return false;
        }
        let Ok(env) = Envelope::new(
            "ocp.runtime.asr-end",
            "runtime",
            serde_json::json!({
                "schemaVersion": 1,
                "sessionId": session_id,
            }),
        ) else {
            return false;
        };
        self.outbox
            .as_ref()
            .is_some_and(|sender| sender.send(env).is_ok())
    }

    /// Open one persistent Gemini 3.8 Live audio-to-audio session. Credentials
    /// stay Kernel-side; Runtime supplies only a bounded display-safe character
    /// instruction and a session id.
    #[func]
    fn request_live_voice_start(
        &mut self,
        session_id: GString,
        system_instruction: GString,
    ) -> bool {
        let session_id = session_id.to_string();
        let session_id = session_id.trim();
        if session_id.is_empty() || session_id.len() > 128 {
            return false;
        }
        let (instruction, _) = sanitize_display_text(&system_instruction.to_string());
        let instruction: String = instruction.chars().take(2400).collect();
        let Ok(env) = Envelope::new(
            "ocp.runtime.live-voice-start",
            "runtime",
            serde_json::json!({
                "schemaVersion": 1,
                "sessionId": session_id,
                "systemInstruction": instruction,
            }),
        ) else {
            return false;
        };
        self.outbox
            .as_ref()
            .is_some_and(|sender| sender.send(env).is_ok())
    }

    /// Open an explicitly selected Live Voice provider. Gemini remains the
    /// default for compatibility; OpenAI Realtime is optional and uses a
    /// distinct API-key credential namespace.
    #[func]
    fn request_live_voice_start_with_provider(
        &mut self,
        session_id: GString,
        system_instruction: GString,
        provider_id: GString,
    ) -> bool {
        let session_id = session_id.to_string();
        let session_id = session_id.trim();
        let provider_id = provider_id.to_string().trim().to_ascii_lowercase();
        if session_id.is_empty()
            || session_id.len() > 128
            || !matches!(provider_id.as_str(), "gemini-live" | "openai-realtime")
        {
            return false;
        }
        let (instruction, _) = sanitize_display_text(&system_instruction.to_string());
        let instruction: String = instruction.chars().take(2400).collect();
        let Ok(env) = Envelope::new(
            "ocp.runtime.live-voice-start",
            "runtime",
            serde_json::json!({
                "schemaVersion": 1,
                "sessionId": session_id,
                "systemInstruction": instruction,
                "providerId": provider_id,
            }),
        ) else {
            return false;
        };
        self.outbox
            .as_ref()
            .is_some_and(|sender| sender.send(env).is_ok())
    }

    /// Start Live Voice with a BCP-47 input transcription hint. It is a hint,
    /// never a hard language lock; older runtimes retain the existing method.
    #[func]
    fn request_live_voice_start_with_provider_and_language(
        &mut self,
        session_id: GString,
        system_instruction: GString,
        provider_id: GString,
        input_language_code: GString,
    ) -> bool {
        let session_id = session_id.to_string();
        let provider_id = provider_id.to_string().trim().to_ascii_lowercase();
        let locale = input_language_code.to_string().trim().to_owned();
        if session_id.trim().is_empty()
            || session_id.len() > 128
            || !matches!(provider_id.as_str(), "gemini-live" | "openai-realtime")
            || !matches!(locale.as_str(), "" | "th-TH" | "en-US")
        {
            return false;
        }
        let (instruction, _) = sanitize_display_text(&system_instruction.to_string());
        let instruction: String = instruction.chars().take(2400).collect();
        let Ok(env) = Envelope::new(
            "ocp.runtime.live-voice-start",
            "runtime",
            serde_json::json!({
                "schemaVersion": 1,
                "sessionId": session_id.trim(),
                "systemInstruction": instruction,
                "providerId": provider_id,
                "inputLanguageCode": if provider_id == "gemini-live" { locale.as_str() } else { "" },
            }),
        ) else {
            return false;
        };
        self.outbox
            .as_ref()
            .is_some_and(|sender| sender.send(env).is_ok())
    }

    #[func]
    fn request_live_voice_activity_start(&mut self, session_id: GString) -> bool {
        self.request_live_voice_control_event("ocp.runtime.live-voice-activity-start", session_id)
    }

    #[func]
    fn request_live_voice_audio(
        &mut self,
        session_id: GString,
        pcm: PackedByteArray,
        sample_rate: i64,
    ) -> bool {
        let session_id = session_id.to_string();
        let session_id = session_id.trim();
        let bytes = pcm.as_slice();
        if session_id.is_empty()
            || session_id.len() > 128
            || sample_rate != 16_000
            || bytes.is_empty()
            || bytes.len() > 64 * 1024
            || !bytes.len().is_multiple_of(2)
        {
            return false;
        }
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        let Ok(env) = Envelope::new(
            "ocp.runtime.live-voice-audio",
            "runtime",
            serde_json::json!({
                "schemaVersion": 1,
                "sessionId": session_id,
                "sampleRate": sample_rate,
                "pcmBase64": encoded,
            }),
        ) else {
            return false;
        };
        self.outbox
            .as_ref()
            .is_some_and(|sender| sender.send(env).is_ok())
    }

    #[func]
    fn request_live_voice_activity_end(&mut self, session_id: GString) -> bool {
        self.request_live_voice_control_event("ocp.runtime.live-voice-activity-end", session_id)
    }

    #[func]
    fn request_live_voice_close(&mut self, session_id: GString) -> bool {
        self.request_live_voice_control_event("ocp.runtime.live-voice-close", session_id)
    }

    fn request_live_voice_control_event(&mut self, event_type: &str, session_id: GString) -> bool {
        let session_id = session_id.to_string();
        let session_id = session_id.trim();
        if session_id.is_empty() || session_id.len() > 128 {
            return false;
        }
        let Ok(env) = Envelope::new(
            event_type,
            "runtime",
            serde_json::json!({
                "schemaVersion": 1,
                "sessionId": session_id,
            }),
        ) else {
            return false;
        };
        self.outbox
            .as_ref()
            .is_some_and(|sender| sender.send(env).is_ok())
    }

    /// Submit one non-streaming cloud chat turn to Kernel. Provider credentials
    /// stay in the OS keystore; Godot sends only display-safe prompt/config.
    // Godot ABI surface: explicit scalar parameters keep the script contract
    // typed and versioned instead of hiding required fields inside Variant data.
    #[allow(clippy::too_many_arguments)]
    #[func]
    fn request_cloud_ai(
        &mut self,
        message_id: GString,
        prompt: GString,
        system_prompt: GString,
        provider_id: GString,
        base_url: GString,
        model: GString,
        timeout_seconds: i64,
        semantic_emotion_enabled: bool,
    ) -> bool {
        let (clean_prompt, _) = sanitize_display_text(&prompt.to_string());
        let (clean_system_prompt, _) = sanitize_display_text(&system_prompt.to_string());
        if clean_prompt.trim().is_empty() {
            return false;
        }
        let timeout_seconds = timeout_seconds.clamp(5, 300);
        let data = serde_json::json!({
            "schemaVersion": 1,
            "messageId": message_id.to_string(),
            "prompt": clean_prompt,
            "systemPrompt": clean_system_prompt,
            "providerId": provider_id.to_string(),
            "baseUrl": base_url.to_string(),
            "model": model.to_string(),
            "timeoutSeconds": timeout_seconds,
            "maxOutputTokens": 1024,
            "companionId": "default",
            "semanticEmotionEnabled": semantic_emotion_enabled,
        });
        let Ok(env) = Envelope::new("ocp.runtime.ai-requested", "runtime", data) else {
            return false;
        };
        self.outbox
            .as_ref()
            .is_some_and(|sender| sender.send(env).is_ok())
    }

    /// Submit a ChatGPT-plan turn with bounded explicit conversation history.
    /// OAuth credentials stay in Kernel/OS-keystore; Runtime carries only
    /// renderer-safe text context and the fixed public Responses endpoint.
    #[allow(clippy::too_many_arguments)]
    #[func]
    fn request_chatgpt_plan_ai(
        &mut self,
        message_id: GString,
        prompt: GString,
        history_json: GString,
        system_prompt: GString,
        model: GString,
        timeout_seconds: i64,
        semantic_emotion_enabled: bool,
    ) -> bool {
        let (clean_prompt, _) = sanitize_display_text(&prompt.to_string());
        let (clean_system_prompt, _) = sanitize_display_text(&system_prompt.to_string());
        let clean_model = model.to_string().trim().to_owned();
        if clean_prompt.trim().is_empty() || clean_model.is_empty() || clean_model.len() > 160 {
            return false;
        }
        let parsed_history = serde_json::from_str::<serde_json::Value>(&history_json.to_string())
            .ok()
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default();
        let mut history = Vec::with_capacity(parsed_history.len().min(24));
        for entry in parsed_history
            .into_iter()
            .rev()
            .take(24)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            let Some(object) = entry.as_object() else {
                continue;
            };
            let role = object
                .get("role")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            if !matches!(role, "user" | "assistant") {
                continue;
            }
            let raw_text = object
                .get("text")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let (text, _) = sanitize_display_text(raw_text);
            let text = text.trim();
            if text.is_empty() || text.len() > 8_000 {
                continue;
            }
            history.push(serde_json::json!({ "role": role, "text": text }));
        }
        let data = serde_json::json!({
            "schemaVersion": 1,
            "messageId": message_id.to_string(),
            "prompt": clean_prompt,
            "history": history,
            "systemPrompt": clean_system_prompt,
            "providerId": "chatgpt-plan",
            "baseUrl": "https://api.openai.com/v1",
            "model": clean_model,
            "timeoutSeconds": timeout_seconds.clamp(5, 300),
            "maxOutputTokens": 1024,
            "companionId": "default",
            "semanticEmotionEnabled": semantic_emotion_enabled,
        });
        let Ok(env) = Envelope::new("ocp.runtime.ai-requested", "runtime", data) else {
            return false;
        };
        self.outbox
            .as_ref()
            .is_some_and(|sender| sender.send(env).is_ok())
    }

    /// Notify Kernel that the verified Store Skill projection changed. The
    /// payload is identity-only and grants no authority; Kernel rediscovers
    /// policy/tool metadata from its trusted Runtime roots before the next turn.
    #[func]
    fn notify_skill_catalog_changed(
        &mut self,
        package_id: GString,
        version: GString,
        action: GString,
    ) -> bool {
        let package_id = package_id.to_string();
        let version = version.to_string();
        let action = action.to_string();
        if !package_id.starts_with("skill.")
            || package_id.len() > 160
            || package_id.contains('/')
            || package_id.contains('\\')
            || package_id.contains("..")
            || version.trim().is_empty()
            || version.len() > 64
            || !matches!(
                action.as_str(),
                "installed" | "invalidating" | "uninstalled"
            )
        {
            return false;
        }
        let Ok(env) = Envelope::new(
            "ocp.runtime.skill-catalog-changed",
            "runtime",
            serde_json::json!({
                "schemaVersion": 1,
                "packageId": package_id,
                "version": version,
                "action": action,
            }),
        ) else {
            return false;
        };
        self.outbox
            .as_ref()
            .is_some_and(|sender| sender.send(env).is_ok())
    }

    /// S7 history requests never carry account, owner, credential or vault key.
    /// The Kernel must derive the owner from an authenticated session.
    #[func]
    fn request_chat_history(&mut self, op: GString, request_id: GString, conversation_id: GString, message_id: GString, role: GString, text: GString, limit: i64) -> bool {
        let op = op.to_string();
        let request_id = request_id.to_string();
        let conversation_id = conversation_id.to_string();
        let message_id = message_id.to_string();
        let role = role.to_string();
        let text = text.to_string();
        let valid_id = |s: &str| !s.is_empty() && s.len() <= 128 && !s.bytes().any(|b| b.is_ascii_control());
        if !valid_id(&request_id) || !valid_id(&conversation_id) { return false; }
        let mut data = serde_json::json!({"schemaVersion":1,"op":op,"requestId":request_id,"conversationId":conversation_id});
        match op.as_str() {
            "list" if (1..=80).contains(&limit) => data["limit"] = serde_json::json!(limit),
            "delete" => {},
            "save" if valid_id(&message_id) && matches!(role.as_str(), "user" | "assistant") && !text.is_empty() && text.len() <= 131072 => {
                data["messageId"] = serde_json::json!(message_id);
                data["role"] = serde_json::json!(role);
                data["text"] = serde_json::json!(text);
            }
            _ => return false,
        }
        let Ok(env) = Envelope::new("ocp.runtime.chat-history-requested", "runtime", data) else { return false; };
        self.outbox.as_ref().is_some_and(|sender| sender.send(env).is_ok())
    }

    #[func]
    fn request_memory_recent(
        &mut self,
        request_id: GString,
        companion_id: GString,
        limit: i64,
    ) -> bool {
        let request_id = request_id.to_string();
        if request_id.trim().is_empty() {
            return false;
        }
        let data = serde_json::json!({
            "schemaVersion": 1,
            "requestId": request_id,
            "companionId": companion_id.to_string(),
            "limit": limit.clamp(1, 12),
        });
        let Ok(env) = Envelope::new("ocp.runtime.memory-recent-requested", "runtime", data) else {
            return false;
        };
        self.outbox
            .as_ref()
            .is_some_and(|sender| sender.send(env).is_ok())
    }

    #[func]
    fn request_memory_relevant(
        &mut self,
        request_id: GString,
        companion_id: GString,
        query: GString,
        max_excerpts: i64,
    ) -> bool {
        let request_id = request_id.to_string();
        let (clean_query, _) = sanitize_display_text(&query.to_string());
        if request_id.trim().is_empty() || clean_query.trim().is_empty() {
            return false;
        }
        let data = serde_json::json!({
            "schemaVersion": 1,
            "requestId": request_id,
            "companionId": companion_id.to_string(),
            "query": clean_query,
            "maxExcerpts": max_excerpts.clamp(1, 8),
        });
        let Ok(env) = Envelope::new("ocp.runtime.memory-relevant-requested", "runtime", data)
        else {
            return false;
        };
        self.outbox
            .as_ref()
            .is_some_and(|sender| sender.send(env).is_ok())
    }

    #[func]
    fn request_memory_turn_write(
        &mut self,
        message_id: GString,
        companion_id: GString,
        user_text: GString,
        assistant_text: GString,
    ) -> bool {
        let (clean_user_text, _) = sanitize_display_text(&user_text.to_string());
        let (clean_assistant_text, _) = sanitize_display_text(&assistant_text.to_string());
        if message_id.to_string().trim().is_empty()
            || clean_user_text.trim().is_empty()
            || clean_assistant_text.trim().is_empty()
        {
            return false;
        }
        let data = serde_json::json!({
            "schemaVersion": 1,
            "messageId": message_id.to_string(),
            "companionId": companion_id.to_string(),
            "userText": clean_user_text,
            "assistantText": clean_assistant_text,
        });
        let Ok(env) = Envelope::new("ocp.runtime.memory-turn-write", "runtime", data) else {
            return false;
        };
        self.outbox
            .as_ref()
            .is_some_and(|sender| sender.send(env).is_ok())
    }

    // --- Signals: request-facts translated for GDScript (RUNTIME_API §2) ---
    // `text` arguments are already sanitized (§5) before the signal fires.

    // §8.1 (I6.5 slice 4): every per-companion presentation signal now leads
    // with `companion_id` so GDScript can address the right node. Single-
    // companion payloads default to DEFAULT_COMPANION_ID upstream in
    // ocp-runtime-api, so legacy senders keep working unchanged.

    #[signal]
    fn proactive_suggestion_received(suggestion_id: GString, skill_id: GString, action_id: GString);

    #[signal]
    fn bubble_requested(
        companion_id: GString,
        bubble_id: GString,
        text: GString,
        tone: GString,
        duration_ms: i64,
        truncated: bool,
    );

    // `audio_path` (I7 V1 slice 4b): the local WAV file to play, or "" when TTS
    // was unavailable (GDScript then shows the subtitle / speaks `text` itself).
    #[signal]
    fn speech_requested(
        companion_id: GString,
        speech_id: GString,
        text: GString,
        subtitle: bool,
        audio_path: GString,
    );

    #[signal]
    fn speech_route_diagnostic(speech_id: GString, reason_code: GString);

    /// Voice Realtime V2 input transcription lifecycle. These signals contain
    /// only session ids, transcript text and route metadata; provider
    /// credentials never cross the Kernel/Runtime boundary.
    #[signal]
    fn asr_ready(session_id: GString, provider_id: GString, model_id: GString, sample_rate: i64);

    #[signal]
    fn asr_interim(session_id: GString, text: GString);

    #[signal]
    fn asr_final(session_id: GString, text: GString);

    #[signal]
    fn asr_turn_complete(session_id: GString);

    #[signal]
    fn asr_interrupted(session_id: GString);

    #[signal]
    fn asr_error(session_id: GString, reason_code: GString);

    #[signal]
    fn asr_closed(session_id: GString);

    #[signal]
    fn live_voice_ready(
        session_id: GString,
        model_id: GString,
        input_sample_rate: i64,
        output_sample_rate: i64,
    );

    #[signal]
    fn live_voice_input_transcript(session_id: GString, text: GString);

    #[signal]
    fn live_voice_output_transcript(session_id: GString, text: GString);

    #[signal]
    fn live_voice_audio_chunk(session_id: GString, audio: PackedByteArray, sample_rate: i64);

    #[signal]
    fn live_voice_turn_complete(session_id: GString);

    #[signal]
    fn live_voice_interrupted(session_id: GString);

    #[signal]
    fn live_voice_error(session_id: GString, reason_code: GString);

    #[signal]
    fn live_voice_closed(session_id: GString);

    /// Internal bridge lifecycle used by RuntimeV3TTSService. `speech_started`
    /// fires before the existing `speech_requested` presentation signal so the
    /// Chat lifecycle is armed before any synchronous tts-unavailable finish.
    #[signal]
    fn speech_started(companion_id: GString, speech_id: GString, text: GString);

    /// Voice Realtime V2 correlation-preserving lifecycle. Legacy signals stay
    /// available for older Runtime scripts, while V2 consumers receive the
    /// originating Chat message/chunk identity directly instead of matching by
    /// display text.
    #[signal]
    fn speech_started_v2(
        companion_id: GString,
        speech_id: GString,
        message_id: GString,
        chunk_index: i64,
        final_chunk: bool,
        text: GString,
    );

    /// Gemini streaming lifecycle. Chunks are raw PCM encoded as base64 in the
    /// kernel envelope and decoded once at the Rust/Godot boundary.
    #[signal]
    fn speech_stream_started(
        companion_id: GString,
        speech_id: GString,
        text: GString,
        sample_rate: i64,
        channels: i64,
        sample_width: i64,
    );

    #[signal]
    fn speech_stream_started_v2(
        companion_id: GString,
        speech_id: GString,
        message_id: GString,
        chunk_index: i64,
        final_chunk: bool,
        text: GString,
        sample_rate: i64,
        channels: i64,
        sample_width: i64,
    );

    #[signal]
    fn speech_audio_chunk(speech_id: GString, audio: PackedByteArray);

    #[signal]
    fn speech_stream_finished(speech_id: GString, companion_id: GString, outcome: GString);

    #[signal]
    fn speech_finished(speech_id: GString, companion_id: GString, outcome: GString);

    #[signal]
    fn chat_history_response(request_id: GString, ok: bool, result_json: GString);

    #[signal]
    fn memory_recent_received(request_id: GString, companion_id: GString, records_json: GString);

    #[signal]
    fn memory_recent_failed(request_id: GString, companion_id: GString, error: GString);

    #[signal]
    fn memory_relevant_received(request_id: GString, companion_id: GString, excerpts_json: GString);

    #[signal]
    fn memory_relevant_failed(request_id: GString, companion_id: GString, error: GString);

    #[signal]
    fn memory_turn_written(message_id: GString, companion_id: GString, record_id: GString);

    #[signal]
    fn memory_turn_write_failed(message_id: GString, companion_id: GString, error: GString);

    #[signal]
    fn ai_response_received(
        message_id: GString,
        text: GString,
        provider_id: GString,
        model: GString,
        semantic_emotion_json: GString,
    );

    #[signal]
    fn ai_skill_tool_used(message_id: GString, tool_name: GString, provider_id: GString);

    #[signal]
    fn ai_response_failed(message_id: GString, error: GString, provider_id: GString);

    #[signal]
    fn emotion_changed(companion_id: GString, emotion: GString, emotion_instance: GString);

    #[signal]
    fn animation_requested(
        companion_id: GString,
        animation_id: GString,
        looped: bool,
        priority: GString,
        blend_ms: i64,
        animation_instance: GString,
    );

    // --- §8.2 companion lifecycle (ADR-0013, I6.5 slice 4) ---

    #[signal]
    fn companion_spawn_requested(
        companion_id: GString,
        character_package_id: GString,
        x: i64,
        y: i64,
    );

    #[signal]
    fn companion_despawn_requested(companion_id: GString);

    #[signal]
    fn companion_sleep_requested(companion_id: GString, active: bool);

    #[signal]
    fn companion_visibility_requested(companion_id: GString, visible: bool);

    #[signal]
    fn companion_focus_requested(companion_id: GString);

    #[signal]
    fn companion_follow_requested(
        companion_id: GString,
        leader_companion_id: GString,
        active: bool,
        distance_px: i64,
    );

    #[signal]
    fn look_at_cursor_requested(companion_id: GString, duration_ms: i64);

    #[signal]
    fn window_policy_changed(transparent: bool, always_on_top: bool, click_through: GString);

    #[signal]
    fn state_changed(from_state: GString, to_state: GString);

    #[signal]
    fn connection_lost();

    #[signal]
    fn connection_restored();

    #[signal]
    fn world_event_received(event_type: GString, payload_json: GString);

    // Rust validates the complete movement contract before exposing one
    // Godot-safe Dictionary payload. The signal ABI stays stable as the
    // contract gains optional fields.
    #[signal]
    fn companion_moved(payload: Dictionary<Variant, Variant>);

    #[signal]
    fn companion_presentation_state(payload: Dictionary<Variant, Variant>);

    #[signal]
    fn render_host_ready(companion_id: GString, host_token: GString);

    #[signal]
    fn render_host_resized(width: i64, height: i64);

    #[signal]
    fn render_host_detached(companion_id: GString);

    /// Local, non-authoritative progression event queue. The database is only
    /// a retry/cache boundary; hosted C4 remains the sole XP/level authority.
    #[func]
    fn progression_queue_enqueue(
        &self,
        database_path: GString,
        event_json: GString,
    ) -> Dictionary<Variant, Variant> {
        let mut result = Dictionary::new();
        match progression_queue_enqueue_db(
            Path::new(&database_path.to_string()),
            &event_json.to_string(),
        ) {
            Ok(inserted) => {
                result.set("ok", true);
                result.set("inserted", inserted);
            }
            Err(message) => {
                result.set("ok", false);
                result.set("error", message);
            }
        }
        result
    }

    #[func]
    fn progression_queue_list(
        &self,
        database_path: GString,
        limit: i64,
    ) -> Dictionary<Variant, Variant> {
        let mut result = Dictionary::new();
        let safe_limit = usize::try_from(limit).unwrap_or(0);
        match progression_queue_list_db(Path::new(&database_path.to_string()), safe_limit) {
            Ok(events) => {
                result.set("ok", true);
                result.set(
                    "events_json",
                    serde_json::to_string(&events).unwrap_or_else(|_| "[]".to_owned()),
                );
            }
            Err(message) => {
                result.set("ok", false);
                result.set("error", message);
            }
        }
        result
    }

    #[func]
    fn progression_queue_ack(
        &self,
        database_path: GString,
        event_ids_json: GString,
    ) -> Dictionary<Variant, Variant> {
        let mut result = Dictionary::new();
        match progression_queue_ack_db(
            Path::new(&database_path.to_string()),
            &event_ids_json.to_string(),
        ) {
            Ok(removed) => {
                result.set("ok", true);
                result.set("removed", removed as i64);
            }
            Err(message) => {
                result.set("ok", false);
                result.set("error", message);
            }
        }
        result
    }

    #[func]
    fn progression_projection_store(
        &self,
        database_path: GString,
        user_id: GString,
        projection_json: GString,
    ) -> Dictionary<Variant, Variant> {
        let mut result = Dictionary::new();
        match progression_projection_store_db(
            Path::new(&database_path.to_string()),
            &user_id.to_string(),
            &projection_json.to_string(),
        ) {
            Ok(()) => {
                result.set("ok", true);
            }
            Err(message) => {
                result.set("ok", false);
                result.set("error", message);
            }
        }
        result
    }

    #[func]
    fn progression_projection_load(
        &self,
        database_path: GString,
        user_id: GString,
    ) -> Dictionary<Variant, Variant> {
        let mut result = Dictionary::new();
        match progression_projection_load_db(
            Path::new(&database_path.to_string()),
            &user_id.to_string(),
        ) {
            Ok(projection) => {
                result.set("ok", true);
                result.set("projection_json", projection.unwrap_or_default());
            }
            Err(message) => {
                result.set("ok", false);
                result.set("error", message);
            }
        }
        result
    }

    /// Security boundary for the Bible POC installer. `packages_root` is a
    /// Godot-globalized `user://packages/characters` path supplied by the host.
    #[func]
    fn install_character_package(
        &mut self,
        archive_path: GString,
        packages_root: GString,
    ) -> Dictionary<Variant, Variant> {
        let mut result = Dictionary::new();
        match install_verified_character_archive(
            Path::new(&archive_path.to_string()),
            Path::new(&packages_root.to_string()),
        ) {
            Ok((package_id, version)) => {
                result.set("ok", true);
                result.set("package_id", package_id);
                result.set("version", version);
            }
            Err(message) => {
                result.set("ok", false);
                result.set("error", message);
            }
        }
        result
    }

    /// Local Creator Studio Skill install boundary. The package bytes must
    /// match the Desktop-computed SHA-256 and verify against the exact protected
    /// Creator signing identity before the normal Skill runtime projection is
    /// refreshed. Only public verification material crosses this boundary.
    #[func]
    fn install_local_creator_skill_package(
        &mut self,
        archive_path: GString,
        packages_root: GString,
        expected_sha256: GString,
        publisher_id: GString,
        key_id: GString,
        public_key_hex: GString,
    ) -> Dictionary<Variant, Variant> {
        let mut result = Dictionary::new();
        match cloud_package::install_local_creator_skill(
            Path::new(&archive_path.to_string()),
            Path::new(&packages_root.to_string()),
            &expected_sha256.to_string(),
            &publisher_id.to_string(),
            &key_id.to_string(),
            &public_key_hex.to_string(),
        ) {
            Ok(installed) => {
                result.set("ok", true);
                result.set("package_id", installed.id);
                result.set("version", installed.version);
                result.set("package_type", installed.package_type);
                result.set("already_installed", installed.already_installed);
            }
            Err(message) => {
                result.set("ok", false);
                result.set("error", message);
            }
        }
        result
    }

    /// Removes a Store-origin Skill only after the caller has identified the
    /// exact active verified package/version. Browser code cannot call this
    /// native method directly; Electron/Runtime system command routing owns it.
    #[func]
    fn uninstall_store_skill_package(
        &mut self,
        packages_root: GString,
        package_id: GString,
        version: GString,
    ) -> Dictionary<Variant, Variant> {
        let mut result = Dictionary::new();
        match cloud_package::uninstall_store_skill(
            Path::new(&packages_root.to_string()),
            &package_id.to_string(),
            &version.to_string(),
        ) {
            Ok(skill_id) => {
                result.set("ok", true);
                result.set("package_id", &package_id);
                result.set("version", &version);
                result.set("skill_id", skill_id);
            }
            Err(message) => {
                result.set("ok", false);
                result.set("error", message);
            }
        }
        result
    }

    /// QA-only signed inventory readback. Restores disabled metadata after
    /// restart and never returns executable handles or a consent receipt.
    #[cfg(feature = "agent-pack-marketplace-preview")]
    #[func]
    fn inspect_cloud_agent_packs(
        &mut self,
        packages_root: GString,
        marketplace_trust_bundle: GString,
    ) -> Dictionary<Variant, Variant> {
        let mut result = Dictionary::new();
        match agent_pack_cloud::inspect(
            Path::new(&packages_root.to_string()),
            &marketplace_trust_bundle.to_string(),
        ) {
            Ok((ids, evidence)) => {
                result.set("ok", true);
                result.set(
                    "pack_ids_json",
                    serde_json::to_string(&ids).unwrap_or_else(|_| "[]".to_string()),
                );
                result.set("routing_enabled", false);
                result.set("execution_enabled", false);
                result.set("trust_mode", evidence.mode);
            }
            Err(_) => {
                result.set("ok", false);
                result.set("error", "Agent Pack inventory cannot be verified");
            }
        }
        result
    }

    /// QA-only Agent Pack boundary. A redeemed Store download is revalidated
    /// against pinned native Marketplace trust and installed disabled.
    /// There is no public renderer IPC, automatic grant, or execution here.
    #[cfg(feature = "agent-pack-marketplace-preview")]
    #[func]
    fn install_cloud_agent_pack(
        &mut self,
        archive_path: GString,
        packages_root: GString,
        expected_sha256: GString,
        expected_signature_key_id: GString,
        expected_signature: GString,
        marketplace_trust_bundle: GString,
    ) -> Dictionary<Variant, Variant> {
        let mut result = Dictionary::new();
        match agent_pack_cloud::install(
            Path::new(&archive_path.to_string()),
            Path::new(&packages_root.to_string()),
            &expected_sha256.to_string(),
            &expected_signature_key_id.to_string(),
            &expected_signature.to_string(),
            &marketplace_trust_bundle.to_string(),
        ) {
            Ok((installed, trust)) => {
                result.set("ok", true);
                result.set("package_id", installed.id);
                result.set("version", installed.version);
                result.set("package_type", "plugin");
                result.set("already_installed", installed.already_installed);
                result.set("execution_enabled", false);
                result.set("routing_enabled", false);
                result.set("trust_mode", trust.mode);
                result.set("revocation_stale", trust.revocation_stale);
            }
            Err(error) => {
                result.set("ok", false);
                result.set("error", error);
            }
        }
        result
    }

    /// Select the isolated candidate download route only for a compiled Cloud pin.
    #[func]
    fn uses_cloud_managed_marketplace_trust(&self) -> bool {
        if cfg!(any(feature = "local-beta-trust", feature = "staging-marketplace-trust")) {
            return false;
        }
        let floor = option_env!("OCP_MARKETPLACE_TRUST_MIN_SEQUENCE")
            .and_then(|s| s.parse::<u64>().ok());
        let pin = option_env!("OCP_MARKETPLACE_TRUST_ROOT_JSON")
            .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
        floor.is_some_and(|n| n >= 5)
            && pin.as_ref().and_then(|p| p["custody"].as_str()) == Some("online-release")
    }

    /// Cloud-marketplace install boundary. The R2 object must match the immutable
    /// Cloud API SHA/signature metadata and still pass the runtime trust store.
    /// This keeps the browser/Cloud API from being able to bypass package trust.
    #[func]
    fn install_cloud_package(
        &mut self,
        archive_path: GString,
        packages_root: GString,
        expected_sha256: GString,
        expected_signature_key_id: GString,
        expected_signature: GString,
        marketplace_trust_bundle: GString,
    ) -> Dictionary<Variant, Variant> {
        let mut result = Dictionary::new();
        let archive_path = archive_path.to_string();
        let packages_root = packages_root.to_string();
        let expected_sha256 = expected_sha256.to_string();
        let expected_signature_key_id = expected_signature_key_id.to_string();
        let expected_signature = expected_signature.to_string();
        let marketplace_trust_bundle = marketplace_trust_bundle.to_string();
        match cloud_package::install(
            Path::new(&archive_path),
            Path::new(&packages_root),
            &expected_sha256,
            &expected_signature_key_id,
            &expected_signature,
            &marketplace_trust_bundle,
        ) {
            Ok((installed, evidence)) => {
                result.set("ok", true);
                result.set("package_id", installed.id);
                result.set("version", installed.version);
                result.set("package_type", installed.package_type);
                result.set("already_installed", installed.already_installed);
                result.set("revocation_stale", evidence.revocation_stale);
                result.set("trust_mode", evidence.mode);
                result.set(
                    "trust_sequence",
                    i64::try_from(evidence.sequence).unwrap_or(i64::MAX),
                );
                result.set(
                    "trusted_publishers",
                    i64::try_from(evidence.publisher_count).unwrap_or(i64::MAX),
                );
            }
            Err(message) => {
                result.set("ok", false);
                result.set("error", message);
            }
        }
        result
    }

    /// Backward-compatible character install entrypoint. New marketplace
    /// clients should use install_cloud_package so effect-pack can share the
    /// same immutable archive and trust boundary.
    #[func]
    fn install_cloud_character_package(
        &mut self,
        archive_path: GString,
        packages_root: GString,
        expected_sha256: GString,
        expected_signature_key_id: GString,
        expected_signature: GString,
        marketplace_trust_bundle: GString,
    ) -> Dictionary<Variant, Variant> {
        self.install_cloud_package(
            archive_path,
            packages_root,
            expected_sha256,
            expected_signature_key_id,
            expected_signature,
            marketplace_trust_bundle,
        )
    }

    /// Stateless filesystem verification; safe to use without opening IPC.
    #[func]
    fn verify_installed_cloud_package(package_path: GString) -> Dictionary<Variant, Variant> {
        let mut result = Dictionary::new();
        match cloud_package::verify_installed_with_evidence(Path::new(&package_path.to_string())) {
            Ok(package) => {
                result.set("ok", true);
                result.set("managed", package.is_some());
                if let Some((package, evidence)) = package {
                    match cloud_package::member(&package, &package.manifest.entry).and_then(
                        |bytes| {
                            String::from_utf8(bytes)
                                .map_err(|_| "Invalid package entry JSON encoding".to_owned())
                        },
                    ) {
                        Ok(entry) => {
                            result.set("entry_json", entry);
                            // Native verifier returned a trusted publisher binding and the same trust result.
                            result.set("trust_mode", evidence.mode);
                            result.set("trust_sequence", i64::try_from(evidence.sequence).unwrap_or(i64::MAX));
                            result.set("revocation_stale", evidence.revocation_stale);
                            result.set("verified_publisher_id", package.manifest.publisher.id.as_str());
                            result.set("verified_at_unix", chrono::Utc::now().timestamp());
                            result.set(
                                "manifest_json",
                                serde_json::to_string(&package.manifest)
                                    .expect("serializable manifest"),
                            );
                        }
                        Err(error) => {
                            result.set("ok", false);
                            result.set("error", error);
                        }
                    }
                }
            }
            Err(error) => {
                result.set("ok", false);
                result.set("error", error);
            }
        }
        result
    }

    /// Backward-compatible verifier used by the existing character repository.
    #[func]
    fn verify_installed_cloud_character(package_path: GString) -> Dictionary<Variant, Variant> {
        Self::verify_installed_cloud_package(package_path)
    }

    /// Called by GDScript to report input (RUNTIME_API §2.7). The runtime
    /// reports the fact; core decides what it means. Text is sanitized like
    /// any other display-adjacent string before it leaves this process.
    #[func]
    fn capture_input(&mut self, modality: GString, text: GString, target: GString) {
        let (clean, _) = sanitize_display_text(&text.to_string());
        let data = serde_json::json!({
            "inputId": uuid::Uuid::now_v7(),
            "modality": modality.to_string(),
            "text": if clean.is_empty() { serde_json::Value::Null } else { clean.into() },
            "target": target.to_string(),
        });
        if let Ok(env) = Envelope::new("ocp.runtime.input-captured", "runtime", data) {
            if let Some(tx) = &self.outbox {
                let _ = tx.send(env);
            }
        }
    }

    /// Called by GDScript when a speech clip finishes (or is interrupted, or
    /// had no audio to play), so the **real** `speech-completed` fires with
    /// true timing (I7 V1 slice 4b) — retiring I2's fake-immediate completion.
    /// `outcome` is `finished` | `interrupted` | `tts-unavailable`
    /// (RUNTIME_API §2.6). A report for an unknown/expired `speechId` is
    /// dropped (idempotent — a double-report can't emit twice).
    #[func]
    fn report_speech_finished(
        &mut self,
        speech_id: GString,
        companion_id: GString,
        outcome: GString,
    ) {
        let Ok(speech_uuid) = uuid::Uuid::parse_str(&speech_id.to_string()) else {
            return;
        };
        let Some(cause_id) = self.pending_speech.remove(&speech_uuid) else {
            return;
        };
        self.base_mut().emit_signal(
            "speech_finished",
            &[
                speech_id.to_variant(),
                companion_id.to_variant(),
                outcome.to_variant(),
            ],
        );
        self.emit_outcome_correlated(
            "ocp.runtime.speech-completed",
            serde_json::json!({
                "speechId": speech_id.to_string(),
                "companionId": companion_id.to_string(),
                "outcome": outcome.to_string(),
            }),
            cause_id,
        );
    }

    /// Called by GDScript when an animation actually ends, so the **real**
    /// `animation-completed` fires with true §7 timing (I8A slice 1) — retiring
    /// I2's fake-immediate completion. `outcome` is `finished` | `cancelled` |
    /// `missing-asset` (RUNTIME_API §2.2). `animation_instance` is the token the
    /// `animation_requested` signal carried; a report for an unknown/expired
    /// token is dropped (idempotent — a double-report can't emit twice).
    #[func]
    fn report_animation_finished(
        &mut self,
        animation_instance: GString,
        companion_id: GString,
        animation_id: GString,
        outcome: GString,
    ) {
        let Ok(instance) = uuid::Uuid::parse_str(&animation_instance.to_string()) else {
            return;
        };
        let Some(cause_id) = self.pending_animation.remove(&instance) else {
            return;
        };
        self.emit_outcome_correlated(
            "ocp.runtime.animation-completed",
            serde_json::json!({
                "animationId": animation_id.to_string(),
                "companionId": companion_id.to_string(),
                "outcome": outcome.to_string(),
            }),
            cause_id,
        );
    }

    /// Called by GDScript's Expression module after it renders `emotion-changed`,
    /// so `emotion-presented` carries the **real** `expressionSet` and `fallback`
    /// (RUNTIME_API §2.5) instead of the bridge's old hardcoded guess (I8A slice
    /// 2b — the last fake runtime outcome retired). A report for an
    /// unknown/expired token is dropped.
    #[func]
    fn report_emotion_presented(
        &mut self,
        emotion_instance: GString,
        companion_id: GString,
        emotion: GString,
        expression_set: GString,
        fallback: bool,
    ) {
        let Ok(instance) = uuid::Uuid::parse_str(&emotion_instance.to_string()) else {
            return;
        };
        let Some(cause_id) = self.pending_emotion.remove(&instance) else {
            return;
        };
        self.emit_outcome_correlated(
            "ocp.runtime.emotion-presented",
            serde_json::json!({
                "companionId": companion_id.to_string(),
                "emotion": emotion.to_string(),
                "expressionSet": expression_set.to_string(),
                "fallback": fallback,
            }),
            cause_id,
        );
    }

    /// Like [`Self::emit_outcome`] but correlates to a remembered cause id
    /// rather than a live `&Envelope` — for outcomes that fire later than their
    /// trigger (the deferred `speech-completed`, I7 V1 slice 4b).
    fn emit_outcome_correlated(
        &self,
        event_type: &str,
        data: serde_json::Value,
        correlation_id: uuid::Uuid,
    ) {
        if let Ok(env) = Envelope::new(event_type, "runtime", data) {
            let env = env.with_correlation(correlation_id);
            if let Some(tx) = &self.outbox {
                let _ = tx.send(env);
            }
        }
    }

    /// Send one outcome fact back over IPC, correlated to its cause (NFR-004).
    fn emit_outcome(&self, event_type: &str, data: serde_json::Value, cause: &Envelope) {
        if let Ok(env) = Envelope::new(event_type, "runtime", data) {
            let env = env.with_correlation(cause.id);
            if let Some(tx) = &self.outbox {
                let _ = tx.send(env);
            }
        }
    }

    /// Apply a window policy at the OS/compositor level and report what
    /// actually stuck (RUNTIME_API §3.1: degrade, never fail silently). This
    /// lives in Rust, not GDScript, because truthful degradation reporting is
    /// a contract obligation (§1), not presentation.
    ///
    /// SKELETON STATUS: written against the DisplayServer API surface as
    /// documented in Godot 4's window-transparency/mouse-passthrough guides
    /// (project setting `display/window/per_pixel_transparency/allowed` must
    /// also be enabled in `godot/project.godot`, done). Per-pixel transparency
    /// is known to be finicky across Godot 4.x point releases/renderers/
    /// resolutions (e.g. godotengine/godot#99903) — if the window renders
    /// solid black instead of transparent despite `degraded` coming back
    /// empty (flag read-back says it took), that is this known engine-level
    /// issue, not a contract violation; the fix there is disabling "Embed
    /// Game" in the editor and/or confirming the Compatibility renderer is
    /// active (already the project default). `window_set_flag`'s exact
    /// default-window-id calling convention in gdext 0.5 may need a one-line
    /// fix-up on first build, same pattern as every other GDExtension API
    /// surface in this crate so far.
    fn apply_window_policy(&mut self, policy: &WindowPolicy) -> Vec<String> {
        let mut degraded = Vec::new();
        let mut ds = DisplayServer::singleton();

        // §3.1 Transparency: both the flag and the viewport's own opt-in are
        // required (Godot 4 quirk — the flag alone renders solid black).
        ds.window_set_flag(WindowFlags::TRANSPARENT, policy.transparent);
        self.base()
            .get_tree()
            .get_root()
            .expect("main window root always present while the runtime is live")
            .set_transparent_background(policy.transparent);
        if policy.transparent && !ds.window_get_flag(WindowFlags::TRANSPARENT) {
            degraded.push("transparent".to_owned());
        }

        // §3.2 Always-on-top.
        ds.window_set_flag(WindowFlags::ALWAYS_ON_TOP, policy.always_on_top);
        if policy.always_on_top && !ds.window_get_flag(WindowFlags::ALWAYS_ON_TOP) {
            degraded.push("alwaysOnTop".to_owned());
        }

        // §3.3 Click-through. `always` = whole window ignores clicks.
        // `outside-sprite` bounds the passthrough region to the placeholder
        // `CompanionSprite` ColorRect's own rect (I3 slice 4) — a real alpha
        // mask still belongs to the character package (later increment), but
        // a rectangular region is a real, honest bound rather than a guess.
        // If the node isn't found (e.g. a scene without a sprite), fall back
        // to `never` and report the gap instead of silently over/under-
        // passing clicks.
        //
        // SKELETON STATUS: `window_set_mouse_passthrough`'s exact region
        // convention (window-local coords, winding order) is written against
        // the Godot 4 docs, unverified against gdext 0.5's binding — expect a
        // possible one-line fix-up on first build, same as other DisplayServer
        // call sites in this file.
        match policy.click_through.as_str() {
            "always" => ds.window_set_flag(WindowFlags::MOUSE_PASSTHROUGH, true),
            "never" => ds.window_set_flag(WindowFlags::MOUSE_PASSTHROUGH, false),
            "outside-sprite" => {
                let sprite = self
                    .base()
                    .try_get_node_as::<ColorRect>("../CompanionSprite");
                if let Some(sprite) = sprite {
                    let rect = sprite.get_global_rect();
                    let top_left = rect.position;
                    let top_right = Vector2::new(rect.position.x + rect.size.x, rect.position.y);
                    let bottom_right = rect.position + rect.size;
                    let bottom_left = Vector2::new(rect.position.x, rect.position.y + rect.size.y);
                    let region = PackedVector2Array::from(
                        &[top_left, top_right, bottom_right, bottom_left][..],
                    );
                    ds.window_set_mouse_passthrough(&region);
                } else {
                    ds.window_set_flag(WindowFlags::MOUSE_PASSTHROUGH, false);
                    degraded.push("clickThrough".to_owned());
                }
            }
            _ => {}
        }

        degraded
    }

    /// Translate one inbound request-fact into a Godot signal + the matching
    /// outcome fact. Mirrors `ocp_runtime_stub::StubRuntime::handle` — same
    /// enforcement, different presentation surface.
    fn dispatch(&mut self, env: &Envelope) {
        if env.event_type == "ocp.runtime.companion-presentation-state" {
            let Some(state) = parse_companion_presentation_state(&env.data) else {
                return;
            };
            let mut payload: Dictionary<Variant, Variant> = Dictionary::new();
            payload.set("schemaVersion", 1_i64);
            payload.set("companionId", state.companion_id);
            payload.set("bodyId", i64::try_from(state.body_id).unwrap_or(i64::MAX));
            payload.set("desktopFeet", Vector2::new(state.x as f32, state.y as f32));
            payload.set(
                "velocity",
                Vector2::new(state.velocity_x as f32, state.velocity_y as f32),
            );
            payload.set("grounded", state.grounded);
            payload.set("movementState", state.movement_state);
            payload.set("attachmentState", state.attachment_state);
            if let Some(surface_kind) = state.surface_kind {
                payload.set("surfaceKind", surface_kind);
            }
            payload.set("facing", state.facing);
            payload.set("updateKind", state.update_kind);
            payload.set(
                "sequence",
                i64::try_from(state.sequence).unwrap_or(i64::MAX),
            );
            payload.set(
                "revision",
                i64::try_from(state.revision).unwrap_or(i64::MAX),
            );

            self.base_mut()
                .emit_signal("companion_presentation_state", &[payload.to_variant()]);
            return;
        }

        if env.event_type == "ocp.runtime.companion-moved" {
            let Some(moved) = parse_companion_moved(&env.data) else {
                return;
            };
            let sequence = i64::try_from(moved.sequence).unwrap_or(i64::MAX);
            let mut payload: Dictionary<Variant, Variant> = Dictionary::new();
            payload.set("companionId", moved.companion_id);
            payload.set("position", Vector2::new(moved.x as f32, moved.y as f32));
            payload.set(
                "velocity",
                Vector2::new(moved.velocity_x as f32, moved.velocity_y as f32),
            );
            payload.set("grounded", moved.grounded);
            payload.set("movementState", moved.movement_state);
            payload.set("motion", moved.motion);
            payload.set("sequence", sequence);

            self.base_mut()
                .emit_signal("companion_moved", &[payload.to_variant()]);
            return;
        }

        if env.event_type.starts_with("ocp.world.")
            || env.event_type.starts_with("ocp.surface.")
            || env.event_type.starts_with("ocp.runtime.desktop-world-")
        {
            let payload_json = serde_json::to_string(&env.data).unwrap_or_else(|_| "{}".to_owned());
            self.base_mut().emit_signal(
                "world_event_received",
                &[env.event_type.to_variant(), payload_json.to_variant()],
            );
            return;
        }

        match env.event_type.as_str() {
            "ocp.runtime.chat-history-response" => {
                let request_id = env.data.get("requestId").and_then(serde_json::Value::as_str).unwrap_or_default();
                let ok = env.data.get("ok").and_then(serde_json::Value::as_bool) == Some(true);
                let result_json = serde_json::to_string(&env.data).unwrap_or_else(|_| "{}".into());
                self.base_mut().emit_signal("chat_history_response", &[request_id.to_variant(), ok.to_variant(), result_json.to_variant()]);
            }
            "ocp.runtime.memory-recent" => {
                let request_id = env
                    .data
                    .get("requestId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let companion_id = env
                    .data
                    .get("companionId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("default");
                if env.data.get("ok").and_then(serde_json::Value::as_bool) == Some(true) {
                    let records_json = env.data.get("records").map_or_else(
                        || "[]".to_owned(),
                        |records| {
                            serde_json::to_string(records).unwrap_or_else(|_| "[]".to_owned())
                        },
                    );
                    self.base_mut().emit_signal(
                        "memory_recent_received",
                        &[
                            request_id.to_variant(),
                            companion_id.to_variant(),
                            records_json.to_variant(),
                        ],
                    );
                } else {
                    let error = env
                        .data
                        .get("error")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("Memory recall failed");
                    let (clean_error, _) = sanitize_display_text(error);
                    self.base_mut().emit_signal(
                        "memory_recent_failed",
                        &[
                            request_id.to_variant(),
                            companion_id.to_variant(),
                            clean_error.to_variant(),
                        ],
                    );
                }
            }
            "ocp.runtime.memory-relevant" => {
                let request_id = env
                    .data
                    .get("requestId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let companion_id = env
                    .data
                    .get("companionId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("default");
                if env.data.get("ok").and_then(serde_json::Value::as_bool) == Some(true) {
                    let excerpts_json = env.data.get("excerpts").map_or_else(
                        || "[]".to_owned(),
                        |excerpts| {
                            serde_json::to_string(excerpts).unwrap_or_else(|_| "[]".to_owned())
                        },
                    );
                    self.base_mut().emit_signal(
                        "memory_relevant_received",
                        &[
                            request_id.to_variant(),
                            companion_id.to_variant(),
                            excerpts_json.to_variant(),
                        ],
                    );
                } else {
                    let error = env
                        .data
                        .get("error")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("Relevant memory recall failed");
                    let (clean_error, _) = sanitize_display_text(error);
                    self.base_mut().emit_signal(
                        "memory_relevant_failed",
                        &[
                            request_id.to_variant(),
                            companion_id.to_variant(),
                            clean_error.to_variant(),
                        ],
                    );
                }
            }
            "ocp.runtime.memory-turn-written" => {
                let message_id = env
                    .data
                    .get("messageId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let companion_id = env
                    .data
                    .get("companionId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("default");
                if env.data.get("ok").and_then(serde_json::Value::as_bool) == Some(true) {
                    let record_id = env
                        .data
                        .get("recordId")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default();
                    self.base_mut().emit_signal(
                        "memory_turn_written",
                        &[
                            message_id.to_variant(),
                            companion_id.to_variant(),
                            record_id.to_variant(),
                        ],
                    );
                } else {
                    let error = env
                        .data
                        .get("error")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("Memory write failed");
                    let (clean_error, _) = sanitize_display_text(error);
                    self.base_mut().emit_signal(
                        "memory_turn_write_failed",
                        &[
                            message_id.to_variant(),
                            companion_id.to_variant(),
                            clean_error.to_variant(),
                        ],
                    );
                }
            }
            "ocp.runtime.ai-response" => {
                let message_id = env
                    .data
                    .get("messageId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let provider_id = env
                    .data
                    .get("providerId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("openai-compatible");
                if env.data.get("ok").and_then(serde_json::Value::as_bool) == Some(true) {
                    let text = env
                        .data
                        .get("text")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default();
                    let (clean_text, _) = sanitize_display_text(text);
                    let model = env
                        .data
                        .get("model")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default();
                    let semantic_emotion_json = env
                        .data
                        .get("semanticEmotion")
                        .filter(|value| !value.is_null())
                        .map(serde_json::Value::to_string)
                        .unwrap_or_default();
                    if let Some(tool_name) = env
                        .data
                        .get("usedSkillTool")
                        .and_then(serde_json::Value::as_str)
                    {
                        if tool_name.len() <= 100
                            && !tool_name.is_empty()
                            && tool_name
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                        {
                            self.base_mut().emit_signal(
                                "ai_skill_tool_used",
                                &[
                                    message_id.to_variant(),
                                    tool_name.to_variant(),
                                    provider_id.to_variant(),
                                ],
                            );
                        }
                    }
                    self.base_mut().emit_signal(
                        "ai_response_received",
                        &[
                            message_id.to_variant(),
                            clean_text.to_variant(),
                            provider_id.to_variant(),
                            model.to_variant(),
                            semantic_emotion_json.to_variant(),
                        ],
                    );
                } else {
                    let error = env
                        .data
                        .get("error")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("Cloud AI request failed");
                    let (clean_error, _) = sanitize_display_text(error);
                    self.base_mut().emit_signal(
                        "ai_response_failed",
                        &[
                            message_id.to_variant(),
                            clean_error.to_variant(),
                            provider_id.to_variant(),
                        ],
                    );
                }
            }
            "ocp.voice.asr-ready" => {
                let session_id = env
                    .data
                    .get("sessionId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let provider_id = env
                    .data
                    .get("providerId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("gemini-live");
                let model_id = env
                    .data
                    .get("modelId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let sample_rate = env
                    .data
                    .get("sampleRate")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(16_000);
                self.base_mut().emit_signal(
                    "asr_ready",
                    &[
                        session_id.to_variant(),
                        provider_id.to_variant(),
                        model_id.to_variant(),
                        sample_rate.to_variant(),
                    ],
                );
            }
            "ocp.voice.asr-interim" => {
                let session_id = env
                    .data
                    .get("sessionId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let text = env
                    .data
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let (clean, _) = sanitize_display_text(text);
                self.base_mut().emit_signal(
                    "asr_interim",
                    &[session_id.to_variant(), clean.to_variant()],
                );
            }
            "ocp.voice.asr-final" => {
                let session_id = env
                    .data
                    .get("sessionId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let text = env
                    .data
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let (clean, _) = sanitize_display_text(text);
                self.base_mut()
                    .emit_signal("asr_final", &[session_id.to_variant(), clean.to_variant()]);
            }
            "ocp.voice.asr-turn-complete" => {
                let session_id = env
                    .data
                    .get("sessionId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                self.base_mut()
                    .emit_signal("asr_turn_complete", &[session_id.to_variant()]);
            }
            "ocp.voice.asr-interrupted" => {
                let session_id = env
                    .data
                    .get("sessionId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                self.base_mut()
                    .emit_signal("asr_interrupted", &[session_id.to_variant()]);
            }
            "ocp.voice.asr-error" => {
                let session_id = env
                    .data
                    .get("sessionId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let reason = env
                    .data
                    .get("reasonCode")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("asr-unavailable");
                self.base_mut()
                    .emit_signal("asr_error", &[session_id.to_variant(), reason.to_variant()]);
            }
            "ocp.voice.asr-closed" => {
                let session_id = env
                    .data
                    .get("sessionId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                self.base_mut()
                    .emit_signal("asr_closed", &[session_id.to_variant()]);
            }
            "ocp.voice.live-ready" => {
                let session_id = env
                    .data
                    .get("sessionId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let model_id = env
                    .data
                    .get("modelId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("gemini-3.8-live");
                let input_rate = env
                    .data
                    .get("inputSampleRate")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(16_000);
                let output_rate = env
                    .data
                    .get("outputSampleRate")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(24_000);
                self.base_mut().emit_signal(
                    "live_voice_ready",
                    &[
                        session_id.to_variant(),
                        model_id.to_variant(),
                        input_rate.to_variant(),
                        output_rate.to_variant(),
                    ],
                );
            }
            "ocp.voice.live-input-transcript" | "ocp.voice.live-output-transcript" => {
                let session_id = env
                    .data
                    .get("sessionId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let text = env
                    .data
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let (clean, _) = sanitize_display_text(text);
                let signal_name = if env.event_type == "ocp.voice.live-input-transcript" {
                    "live_voice_input_transcript"
                } else {
                    "live_voice_output_transcript"
                };
                self.base_mut()
                    .emit_signal(signal_name, &[session_id.to_variant(), clean.to_variant()]);
            }
            "ocp.voice.live-audio-chunk" => {
                let session_id = env
                    .data
                    .get("sessionId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let encoded = env
                    .data
                    .get("audioBase64")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let sample_rate = env
                    .data
                    .get("sampleRate")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(24_000);
                if session_id.is_empty() || encoded.is_empty() || sample_rate != 24_000 {
                    return;
                }
                let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(encoded) else {
                    return;
                };
                if bytes.is_empty() || bytes.len() > 32 * 1024 || !bytes.len().is_multiple_of(2) {
                    return;
                }
                self.base_mut().emit_signal(
                    "live_voice_audio_chunk",
                    &[
                        session_id.to_variant(),
                        PackedByteArray::from(bytes.as_slice()).to_variant(),
                        sample_rate.to_variant(),
                    ],
                );
            }
            "ocp.voice.live-turn-complete"
            | "ocp.voice.live-interrupted"
            | "ocp.voice.live-closed" => {
                let session_id = env
                    .data
                    .get("sessionId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let signal_name = match env.event_type.as_str() {
                    "ocp.voice.live-turn-complete" => "live_voice_turn_complete",
                    "ocp.voice.live-interrupted" => "live_voice_interrupted",
                    _ => "live_voice_closed",
                };
                self.base_mut()
                    .emit_signal(signal_name, &[session_id.to_variant()]);
            }
            "ocp.voice.live-error" => {
                let session_id = env
                    .data
                    .get("sessionId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let reason = env
                    .data
                    .get("reasonCode")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("live-voice-unavailable");
                self.base_mut().emit_signal(
                    "live_voice_error",
                    &[session_id.to_variant(), reason.to_variant()],
                );
            }
            "ocp.companion.proactive-suggested" => {
                if env.source != "ocp-kernel-proactive" {
                    return;
                }
                let Ok(req) = serde_json::from_value::<ProactiveSuggestionWire>(env.data.clone())
                else {
                    return;
                };
                if req.schema != "ocp.proactive-suggestion/1"
                    || req.privacy_projection != "metadata-only"
                    || !req.requires_user_choice
                    || uuid::Uuid::parse_str(&req.suggestion_id).is_err()
                    || uuid::Uuid::parse_str(&req.observed_event_id).is_err()
                    || !valid_proactive_skill_id(&req.skill_id)
                    || !valid_proactive_skill_id(&req.action_id)
                    || req.observed_event_type.len() > 160
                {
                    return;
                }
                self.base_mut().emit_signal(
                    "proactive_suggestion_received",
                    &[
                        req.suggestion_id.to_variant(),
                        req.skill_id.to_variant(),
                        req.action_id.to_variant(),
                    ],
                );
            }
            "ocp.behavior.bubble-requested" => {
                let Ok(req) = serde_json::from_value::<BubbleRequested>(env.data.clone()) else {
                    return; // malformed payload: drop (SEC-041 already gated at ocp-ipc)
                };
                let (text, truncated) = sanitize_display_text(&req.text);
                let duration_ms = req.duration_ms.map_or(-1, |d| d as i64); // -1 = until dismissed
                self.base_mut().emit_signal(
                    "bubble_requested",
                    &[
                        req.companion_id.to_variant(),
                        req.bubble_id.to_string().to_variant(),
                        text.to_variant(),
                        req.tone.to_variant(),
                        duration_ms.to_variant(),
                        truncated.to_variant(),
                    ],
                );
                self.emit_outcome(
                    "ocp.runtime.bubble-shown",
                    serde_json::json!({
                        "bubbleId": req.bubble_id,
                        "companionId": req.companion_id,
                        "shownAt": chrono::Utc::now().to_rfc3339(),
                        "truncated": truncated,
                    }),
                    env,
                );
            }
            "ocp.behavior.speech-requested" => {
                let Ok(req) = serde_json::from_value::<SpeechRequested>(env.data.clone()) else {
                    return;
                };
                let (text, _) = sanitize_display_text(&req.text);
                let streaming = env
                    .data
                    .get("streaming")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let message_id = env
                    .data
                    .get("messageId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let chunk_index = env
                    .data
                    .get("chunkIndex")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0);
                let final_chunk = env
                    .data
                    .get("final")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                self.pending_speech.insert(req.speech_id, env.id);
                if streaming {
                    self.base_mut().emit_signal(
                        "speech_stream_started",
                        &[
                            req.companion_id.to_variant(),
                            req.speech_id.to_string().to_variant(),
                            text.to_variant(),
                            24_000_i64.to_variant(),
                            1_i64.to_variant(),
                            2_i64.to_variant(),
                        ],
                    );
                    self.base_mut().emit_signal(
                        "speech_stream_started_v2",
                        &[
                            req.companion_id.to_variant(),
                            req.speech_id.to_string().to_variant(),
                            message_id.to_variant(),
                            chunk_index.to_variant(),
                            final_chunk.to_variant(),
                            text.to_variant(),
                            24_000_i64.to_variant(),
                            1_i64.to_variant(),
                            2_i64.to_variant(),
                        ],
                    );
                } else {
                    let audio_path = req
                        .audio_ref
                        .as_ref()
                        .map(|a| audio_clip_path(a.id).to_string_lossy().into_owned())
                        .unwrap_or_default();
                    self.base_mut().emit_signal(
                        "speech_started",
                        &[
                            req.companion_id.to_variant(),
                            req.speech_id.to_string().to_variant(),
                            text.to_variant(),
                        ],
                    );
                    self.base_mut().emit_signal(
                        "speech_started_v2",
                        &[
                            req.companion_id.to_variant(),
                            req.speech_id.to_string().to_variant(),
                            message_id.to_variant(),
                            chunk_index.to_variant(),
                            final_chunk.to_variant(),
                            text.to_variant(),
                        ],
                    );
                    if !req.route_reason.is_empty() {
                        self.base_mut().emit_signal(
                            "speech_route_diagnostic",
                            &[
                                req.speech_id.to_string().to_variant(),
                                req.route_reason.to_variant(),
                            ],
                        );
                    }
                    self.base_mut().emit_signal(
                        "speech_requested",
                        &[
                            req.companion_id.to_variant(),
                            req.speech_id.to_string().to_variant(),
                            text.to_variant(),
                            req.subtitle.to_variant(),
                            audio_path.to_variant(),
                        ],
                    );
                }
                self.emit_outcome(
                    "ocp.runtime.speech-started",
                    serde_json::json!({ "speechId": req.speech_id, "companionId": req.companion_id }),
                    env,
                );
            }
            "ocp.behavior.speech-audio-chunk" => {
                let speech_id = env
                    .data
                    .get("speechId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let encoded = env
                    .data
                    .get("audioBase64")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                if speech_id.is_empty() || encoded.is_empty() {
                    return;
                }
                let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(encoded) else {
                    return;
                };
                self.base_mut().emit_signal(
                    "speech_audio_chunk",
                    &[
                        speech_id.to_variant(),
                        PackedByteArray::from(bytes.as_slice()).to_variant(),
                    ],
                );
            }
            "ocp.behavior.speech-audio-finished" => {
                let speech_id = env
                    .data
                    .get("speechId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let companion_id = env
                    .data
                    .get("companionId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("default");
                let outcome = env
                    .data
                    .get("outcome")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("stream-error");
                self.base_mut().emit_signal(
                    "speech_stream_finished",
                    &[
                        speech_id.to_variant(),
                        companion_id.to_variant(),
                        outcome.to_variant(),
                    ],
                );
            }
            "ocp.behavior.emotion-changed" => {
                let Ok(req) = serde_json::from_value::<EmotionChanged>(env.data.clone()) else {
                    return;
                };
                // I8A slice 2b: mint a token so GDScript's Expression module can
                // report the real expressionSet/fallback back for a correlated
                // emotion-presented — no more hardcoded "default"/true here.
                let instance = uuid::Uuid::now_v7();
                self.base_mut().emit_signal(
                    "emotion_changed",
                    &[
                        req.companion_id.to_variant(),
                        req.to.to_variant(),
                        instance.to_string().to_variant(),
                    ],
                );
                self.pending_emotion.insert(instance, env.id);
            }
            "ocp.behavior.animation-requested" => {
                let Ok(req) = serde_json::from_value::<AnimationRequested>(env.data.clone()) else {
                    return;
                };
                // I8A slice 1: mint an instance token so the deferred
                // animation-completed (reported by GDScript when playback ends)
                // stays correlated to this request's envelope.
                let instance = uuid::Uuid::now_v7();
                self.base_mut().emit_signal(
                    "animation_requested",
                    &[
                        req.companion_id.to_variant(),
                        req.animation_id.clone().to_variant(),
                        req.looped.to_variant(),
                        req.priority.clone().to_variant(),
                        (req.blend_ms as i64).to_variant(),
                        instance.to_string().to_variant(),
                    ],
                );
                self.emit_outcome(
                    "ocp.runtime.animation-started",
                    serde_json::json!({ "animationId": req.animation_id, "companionId": req.companion_id }),
                    env,
                );
                // No more fake-immediate completion (I2's simplification, the
                // same one I7 retired for speech): remember the cause and wait
                // for GDScript's `report_animation_finished` when the animation
                // actually ends (real §7 timing).
                self.pending_animation.insert(instance, env.id);
            }
            "ocp.companion.window-policy-changed" => {
                let Ok(policy) = serde_json::from_value::<WindowPolicy>(env.data.clone()) else {
                    return;
                };
                let degraded = self.apply_window_policy(&policy);
                self.base_mut().emit_signal(
                    "window_policy_changed",
                    &[
                        policy.transparent.to_variant(),
                        policy.always_on_top.to_variant(),
                        policy.click_through.to_variant(),
                    ],
                );
                self.emit_outcome(
                    "ocp.runtime.window-state-changed",
                    serde_json::json!({ "applied": policy, "degraded": degraded }),
                    env,
                );
            }
            "ocp.companion.state-changed" => {
                // Mirror only (RUNTIME.md) — no outbound fact.
                let from = env.data.get("from").and_then(|v| v.as_str()).unwrap_or("");
                let to = env.data.get("to").and_then(|v| v.as_str()).unwrap_or("");
                self.base_mut()
                    .emit_signal("state_changed", &[from.to_variant(), to.to_variant()]);
            }

            // --- §8.2 companion lifecycle (ADR-0013, I6.5 slice 4). Outcome
            // facts fire immediately after the signal — the same immediate-
            // completion simplification as speech/animation above (GDScript
            // node creation is same-frame, so this is close to truthful; a
            // real async asset-loading pipeline should move these to fire on
            // actual completion — flagged, not hidden). Semantics mirror
            // `ocp_runtime_stub::StubRuntime` so the Godot side can pass the
            // identical `certify_multi_companion` harness later.
            "ocp.behavior.companion-spawn-requested" => {
                let Ok(req) = serde_json::from_value::<CompanionSpawnRequested>(env.data.clone())
                else {
                    return;
                };
                let position = req.initial_position.clone().unwrap_or(Position {
                    x: 0,
                    y: 0,
                    monitor_id: None,
                });
                self.base_mut().emit_signal(
                    "companion_spawn_requested",
                    &[
                        req.companion_id.to_variant(),
                        req.character_package_id.to_variant(),
                        position.x.to_variant(),
                        position.y.to_variant(),
                    ],
                );
                self.emit_outcome(
                    "ocp.runtime.companion-spawned",
                    serde_json::json!({ "companionId": req.companion_id, "position": &position }),
                    env,
                );
            }
            "ocp.behavior.companion-despawn-requested" => {
                let Ok(req) = serde_json::from_value::<CompanionRef>(env.data.clone()) else {
                    return;
                };
                self.base_mut().emit_signal(
                    "companion_despawn_requested",
                    &[req.companion_id.to_variant()],
                );
                self.emit_outcome(
                    "ocp.runtime.companion-despawned",
                    serde_json::json!({ "companionId": req.companion_id }),
                    env,
                );
            }
            "ocp.behavior.companion-sleep-requested" => {
                let Ok(req) = serde_json::from_value::<CompanionSleepRequested>(env.data.clone())
                else {
                    return;
                };
                self.base_mut().emit_signal(
                    "companion_sleep_requested",
                    &[req.companion_id.to_variant(), req.active.to_variant()],
                );
                let outcome_type = if req.active {
                    "ocp.runtime.companion-slept"
                } else {
                    "ocp.runtime.companion-woken"
                };
                self.emit_outcome(
                    outcome_type,
                    serde_json::json!({ "companionId": req.companion_id }),
                    env,
                );
            }
            "ocp.behavior.companion-show-requested" => {
                let Ok(req) = serde_json::from_value::<CompanionRef>(env.data.clone()) else {
                    return;
                };
                self.base_mut().emit_signal(
                    "companion_visibility_requested",
                    &[req.companion_id.to_variant(), true.to_variant()],
                );
                self.emit_outcome(
                    "ocp.runtime.companion-shown",
                    serde_json::json!({ "companionId": req.companion_id }),
                    env,
                );
            }
            "ocp.behavior.companion-hide-requested" => {
                let Ok(req) = serde_json::from_value::<CompanionRef>(env.data.clone()) else {
                    return;
                };
                self.base_mut().emit_signal(
                    "companion_visibility_requested",
                    &[req.companion_id.to_variant(), false.to_variant()],
                );
                self.emit_outcome(
                    "ocp.runtime.companion-hidden",
                    serde_json::json!({ "companionId": req.companion_id }),
                    env,
                );
            }
            "ocp.behavior.companion-focus-requested" => {
                let Ok(req) = serde_json::from_value::<CompanionRef>(env.data.clone()) else {
                    return;
                };
                self.base_mut().emit_signal(
                    "companion_focus_requested",
                    &[req.companion_id.to_variant()],
                );
                self.emit_outcome(
                    "ocp.runtime.companion-focused",
                    serde_json::json!({ "companionId": req.companion_id }),
                    env,
                );
            }
            "ocp.behavior.companion-follow-requested" => {
                let Ok(req) = serde_json::from_value::<CompanionFollowRequested>(env.data.clone())
                else {
                    return;
                };
                let distance_px = req.distance_px.map_or(64, |d| d as i64);
                self.base_mut().emit_signal(
                    "companion_follow_requested",
                    &[
                        req.companion_id.to_variant(),
                        req.leader_companion_id.to_variant(),
                        req.active.to_variant(),
                        distance_px.to_variant(),
                    ],
                );
                if req.active {
                    self.emit_outcome(
                        "ocp.runtime.companion-follow-started",
                        serde_json::json!({
                            "companionId": req.companion_id,
                            "leaderCompanionId": req.leader_companion_id,
                        }),
                        env,
                    );
                } else {
                    self.emit_outcome(
                        "ocp.runtime.companion-follow-stopped",
                        serde_json::json!({ "companionId": req.companion_id }),
                        env,
                    );
                }
            }
            "ocp.behavior.look-at-cursor-requested" => {
                let Ok(req) = serde_json::from_value::<LookAtCursorRequested>(env.data.clone())
                else {
                    return;
                };
                let duration_ms = req.duration_ms.map_or(800, |d| d as i64);
                self.base_mut().emit_signal(
                    "look_at_cursor_requested",
                    &[req.companion_id.to_variant(), duration_ms.to_variant()],
                );
                self.emit_outcome(
                    "ocp.runtime.look-at-cursor-completed",
                    serde_json::json!({ "companionId": req.companion_id }),
                    env,
                );
            }

            _ => {} // not part of the minimal set: ignored, never errors
        }
    }
}

/// Read side: connect, stream envelopes to the main thread, retry with
/// backoff on disconnect (RUNTIME_API §4.4). Malformed/invalid envelopes are
/// dropped and the loop continues (SEC-041) — only an I/O failure ends the
/// session.
fn read_loop(socket_name: String, token: String, in_tx: Sender<Inbound>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Acquire) {
        match connect_authenticated_with_intent(&socket_name, &token, INTENT_SUBSCRIBE) {
            Ok(mut conn) => {
                // Never let this worker remain blocked forever during Godot
                // teardown. A short timeout gives exit_tree() a deterministic
                // point to observe the stop flag before the DLL unloads.
                let _ = set_receive_timeout(&conn, Some(Duration::from_millis(250)));
                if in_tx.send(Inbound::Reconnected).is_err() {
                    return;
                }
                loop {
                    if stop.load(Ordering::Acquire) {
                        return;
                    }
                    match recv_envelope(&mut conn) {
                        Ok(env) => {
                            if in_tx.send(Inbound::Envelope(env)).is_err() {
                                return; // main thread gone
                            }
                        }
                        Err(IpcError::Io(error))
                            if matches!(
                                error.kind(),
                                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                            ) =>
                        {
                            continue;
                        }
                        Err(IpcError::Io(_)) => break, // connection dead: reconnect unless stopping
                        Err(_) => continue,            // malformed: drop + continue (SEC-041)
                    }
                }
                if stop.load(Ordering::Acquire) {
                    return;
                }
                if in_tx.send(Inbound::Disconnected).is_err() {
                    return;
                }
            }
            Err(_) => { /* handshake/connect failed; fall through to backoff */ }
        }

        // Interruptible reconnect backoff so shutdown is bounded to roughly
        // one socket receive timeout rather than the old two-second sleep.
        let mut slept = Duration::ZERO;
        while slept < RECONNECT_BACKOFF && !stop.load(Ordering::Acquire) {
            let slice = Duration::from_millis(100);
            thread::sleep(slice);
            slept += slice;
        }
    }
}

/// Write side: one persistent authenticated publish connection. Keeping all
/// outbound facts on one stream preserves queue order at Kernel; opening one
/// connection per fact lets independently spawned server readers race.
fn write_loop(
    socket_name: String,
    token: String,
    out_rx: Receiver<Envelope>,
    stop: Arc<AtomicBool>,
) {
    let mut connection = None;
    while let Ok(env) = out_rx.recv() {
        loop {
            if stop.load(Ordering::Acquire) {
                return;
            }
            if connection.is_none() {
                connection =
                    connect_authenticated_with_intent(&socket_name, &token, INTENT_PUBLISH).ok();
            }
            if connection
                .as_mut()
                .is_some_and(|conn| send_envelope(conn, &env).is_ok())
            {
                break;
            }

            connection = None;
            // EVENT_API and RUNTIME_API require at-least-once delivery within
            // a session. Keep the current envelope (and therefore source
            // ordering) across a late Kernel listener or a broken publish
            // connection. Shutdown remains bounded through the shared stop
            // flag, matching the read worker's interruptible backoff.
            let mut slept = Duration::ZERO;
            while slept < RECONNECT_BACKOFF && !stop.load(Ordering::Acquire) {
                let slice = Duration::from_millis(100);
                thread::sleep(slice);
                slept += slice;
            }
        }
    }
}

#[cfg(test)]
mod proactive_preferences_tests {
    use super::*;

    fn valid_json() -> String {
        serde_json::json!({
            "schema":"ocp.proactive-preferences/1",
            "enabled":true,
            "allowedSkillIds":["meeting-notes"],
            "quietHoursEnabled":true,
            "quietStartMinute":1320,
            "quietEndMinute":420,
            "cooldownMinutes":30,
            "suppressWhenDoNotDisturb":true,
            "suppressWhenSessionLocked":true
        })
        .to_string()
    }

    #[test]
    fn proactive_preferences_are_bounded_and_projected_without_execution_fields() {
        let envelope = proactive_preferences_envelope(&valid_json()).expect("valid preferences");
        assert_eq!(
            envelope.event_type,
            "ocp.runtime.proactive-preferences-changed"
        );
        assert_eq!(envelope.source, "runtime");
        assert_eq!(envelope.data["enabled"], true);
        assert_eq!(envelope.data["allowedSkillIds"][0], "meeting-notes");
        assert!(envelope.data.get("execute").is_none());
        assert!(envelope.data.get("prompt").is_none());
        assert!(envelope.data.get("arguments").is_none());
    }

    #[test]
    fn proactive_preferences_reject_unknown_schema_duplicate_or_invalid_skill() {
        let mut value: serde_json::Value = serde_json::from_str(&valid_json()).unwrap();
        value["schema"] = "ocp.proactive-preferences/999".into();
        assert!(proactive_preferences_envelope(&value.to_string()).is_none());

        let mut value: serde_json::Value = serde_json::from_str(&valid_json()).unwrap();
        value["allowedSkillIds"] = serde_json::json!(["meeting-notes", "meeting-notes"]);
        assert!(proactive_preferences_envelope(&value.to_string()).is_none());

        let mut value: serde_json::Value = serde_json::from_str(&valid_json()).unwrap();
        value["allowedSkillIds"] = serde_json::json!(["../escape"]);
        assert!(proactive_preferences_envelope(&value.to_string()).is_none());
    }

    #[test]
    fn proactive_preferences_reject_invalid_quiet_or_cooldown_bounds() {
        let mut value: serde_json::Value = serde_json::from_str(&valid_json()).unwrap();
        value["quietEndMinute"] = value["quietStartMinute"].clone();
        assert!(proactive_preferences_envelope(&value.to_string()).is_none());

        let mut value: serde_json::Value = serde_json::from_str(&valid_json()).unwrap();
        value["cooldownMinutes"] = 0.into();
        assert!(proactive_preferences_envelope(&value.to_string()).is_none());
    }
}

#[cfg(test)]
mod outbound_transport_tests {
    use super::*;
    use ocp_ipc::transport::Listener;
    use serde_json::json;

    fn unique_socket_name() -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        format!("ocp-runtime-outbound-order-{nanos}")
    }

    fn ordered_envelope(sequence: u64) -> Envelope {
        Envelope::new(
            "ocp.runtime.companion-position-requested",
            "runtime-test",
            json!({
                "companionId": "default",
                "sequence": sequence,
                "position": {
                    "space": "desktop-logical",
                    "anchor": "character-feet",
                    "x": sequence as f64,
                    "y": 100.0,
                },
                "mode": "authoritative-snap",
            }),
        )
        .expect("valid ordered envelope")
    }

    #[test]
    fn outbound_facts_share_one_connection_and_arrive_in_queue_order() {
        let socket_name = unique_socket_name();
        let token = "runtime-outbound-order-token";
        let listener = Listener::bind(&socket_name).expect("bind test socket");
        let server = thread::spawn(move || {
            let (mut conn, hello) = listener
                .accept_authenticated_hello(token)
                .expect("accept publish connection");
            assert_eq!(hello.intent.as_deref(), Some(INTENT_PUBLISH));
            (0..3)
                .map(|_| recv_envelope(&mut conn).expect("receive ordered fact"))
                .map(|env| env.data["sequence"].as_u64().expect("sequence"))
                .collect::<Vec<_>>()
        });

        let (out_tx, out_rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let writer_socket = socket_name.clone();
        let writer_stop = Arc::clone(&stop);
        let writer = thread::spawn(move || {
            write_loop(writer_socket, token.to_owned(), out_rx, writer_stop);
        });
        for sequence in 1..=3 {
            out_tx
                .send(ordered_envelope(sequence))
                .expect("queue outbound fact");
        }
        drop(out_tx);

        writer.join().expect("writer shutdown");
        stop.store(true, Ordering::Release);
        assert_eq!(server.join().expect("server shutdown"), vec![1, 2, 3]);
    }

    #[test]
    fn outbound_fact_waits_for_late_kernel_listener_instead_of_being_dropped() {
        let socket_name = unique_socket_name();
        let token = "runtime-outbound-late-listener-token";
        let (out_tx, out_rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let writer_socket = socket_name.clone();
        let writer_stop = Arc::clone(&stop);
        let writer = thread::spawn(move || {
            write_loop(writer_socket, token.to_owned(), out_rx, writer_stop);
        });

        out_tx
            .send(ordered_envelope(7))
            .expect("queue fact before Kernel listener exists");
        thread::sleep(Duration::from_millis(150));

        let listener = Listener::bind(&socket_name).expect("bind late test socket");
        let (received_tx, received_rx) = channel();
        let server = thread::spawn(move || {
            let (mut conn, hello) = listener
                .accept_authenticated_hello(token)
                .expect("accept retried publish connection");
            assert_eq!(hello.intent.as_deref(), Some(INTENT_PUBLISH));
            let env = recv_envelope(&mut conn).expect("receive retained fact");
            received_tx
                .send(env.data["sequence"].as_u64())
                .expect("report retained fact");
        });

        assert_eq!(
            received_rx.recv_timeout(Duration::from_secs(5)),
            Ok(Some(7)),
            "Runtime must retain the current envelope until Kernel accepts it"
        );
        stop.store(true, Ordering::Release);
        drop(out_tx);
        writer.join().expect("writer shutdown");
        server.join().expect("server shutdown");
    }

    #[test]
    fn outbound_retry_stops_promptly_during_runtime_shutdown() {
        let socket_name = unique_socket_name();
        let (out_tx, out_rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let writer_stop = Arc::clone(&stop);
        let writer = thread::spawn(move || {
            write_loop(
                socket_name,
                "runtime-outbound-shutdown-token".to_owned(),
                out_rx,
                writer_stop,
            );
        });
        out_tx
            .send(ordered_envelope(8))
            .expect("queue fact without Kernel listener");
        thread::sleep(Duration::from_millis(150));

        let started = std::time::Instant::now();
        stop.store(true, Ordering::Release);
        drop(out_tx);
        writer.join().expect("retrying writer shutdown");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "retry backoff must remain interruptible"
        );
    }
}

#[cfg(test)]
mod installer_tests {
    use super::*;

    fn local_bible_fixture() -> Option<Vec<u8>> {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../poc-assets/bible/bible.ocp");
        std::fs::read(path).ok()
    }

    #[test]
    fn drag_commit_envelope_matches_kernel_contract() {
        let env = companion_position_request_envelope("default", 849.6, 492.8)
            .expect("valid drag commit envelope");
        assert_eq!(env.event_type, "ocp.runtime.companion-position-requested");
        assert_eq!(env.data["companionId"], "default");
        assert_eq!(env.data["position"]["space"], "desktop-logical");
        assert_eq!(env.data["position"]["anchor"], "character-feet");
        assert_eq!(env.data["mode"], "authoritative-snap");
    }

    #[test]
    fn drag_commit_envelope_rejects_invalid_values() {
        assert!(companion_position_request_envelope("", 1.0, 2.0).is_none());
        assert!(companion_position_request_envelope("default", f64::NAN, 2.0,).is_none());
    }

    #[test]
    fn autonomous_movement_envelope_is_allowlisted() {
        let env = companion_movement_request_envelope("default", "walk-left")
            .expect("valid autonomous walk request");
        assert_eq!(env.event_type, "ocp.runtime.companion-movement-requested");
        assert_eq!(env.data["schemaVersion"], 1);
        assert_eq!(env.data["action"], "walk-left");
        assert_eq!(env.data["edgeBehavior"], "stop-at-edge");
        assert_eq!(env.data["source"], "offline-presence");
        assert!(companion_movement_request_envelope("", "walk-left").is_none());
        assert!(companion_movement_request_envelope("default", "climb-up").is_some());
        assert!(companion_movement_request_envelope("default", "hang-right").is_some());
        assert!(companion_movement_request_envelope("default", "hang-to-center").is_some());
        assert!(companion_movement_request_envelope("default", "hang-to-far-edge").is_some());
        assert!(
            companion_movement_request_envelope("default", "hang-to-climb-down-edge").is_some()
        );
        assert!(companion_movement_request_envelope("default", "climb-down").is_some());
        assert!(companion_movement_request_envelope("default", "detach").is_some());
        assert!(
            companion_movement_request_envelope("default", "teleport-current-monitor").is_some()
        );
        assert!(companion_movement_request_envelope("default", "transfer-ledge").is_none());
    }

    #[test]
    fn companion_movement_contract_accepts_valid_payload() {
        let parsed = parse_companion_moved(&serde_json::json!({
            "companionId": "default",
            "position": {
                "space": "desktop-logical",
                "anchor": "character-feet",
                "x": -120.0,
                "y": 720.0
            },
            "velocity": { "x": -80.0, "y": 0.0 },
            "grounded": true,
            "movementState": "walking",
            "motion": "continuous",
            "sequence": 42
        }))
        .expect("valid movement");

        assert_eq!(parsed.companion_id, "default");
        assert_eq!(parsed.sequence, 42);
        assert_eq!(parsed.x, -120.0);
    }

    #[test]
    fn companion_movement_contract_rejects_invalid_boundary_values() {
        let wrong_space = serde_json::json!({
            "companionId": "default",
            "position": {
                "space": "node-local",
                "anchor": "character-feet",
                "x": 0.0,
                "y": 0.0
            },
            "velocity": { "x": 0.0, "y": 0.0 },
            "grounded": true,
            "movementState": "stationary",
            "motion": "continuous",
            "sequence": 1
        });
        assert!(parse_companion_moved(&wrong_space).is_none());
    }

    #[test]
    fn canonical_presentation_contract_requires_body_identity() {
        let payload = serde_json::json!({
            "schemaVersion": 1,
            "companionId": "default",
            "desktopFeet": {
                "space": "desktop-logical",
                "anchor": "character-feet",
                "x": 320.0,
                "y": 640.0
            },
            "velocity": { "x": 0.0, "y": 0.0 },
            "grounded": true,
            "movementState": "stationary",
            "attachmentState": "grounded",
            "surfaceKind": "desktop_floor",
            "facing": "unchanged",
            "updateKind": "continuous",
            "sequence": 1,
            "revision": 1
        });
        assert!(parse_companion_presentation_state(&payload).is_none());
    }

    #[test]
    fn canonical_presentation_contract_accepts_revisioned_payload() {
        let parsed = parse_companion_presentation_state(&serde_json::json!({
            "schemaVersion": 1,
            "companionId": "default",
            "bodyId": 1,
            "desktopFeet": {
                "space": "desktop-logical",
                "anchor": "character-feet",
                "x": 320.0,
                "y": 640.0
            },
            "velocity": { "x": 0.0, "y": 0.0 },
            "grounded": true,
            "movementState": "stationary",
            "attachmentState": "grounded",
            "surfaceKind": "window_top",
            "facing": "unchanged",
            "updateKind": "drag-commit",
            "sequence": 8,
            "revision": 3
        }))
        .expect("valid presentation state");

        assert_eq!(parsed.companion_id, "default");
        assert_eq!(parsed.body_id, 1);
        assert_eq!(parsed.sequence, 8);
        assert_eq!(parsed.revision, 3);
        assert_eq!(parsed.update_kind, "drag-commit");
        assert_eq!(parsed.surface_kind.as_deref(), Some("window_top"));
    }

    #[test]
    fn canonical_presentation_contract_accepts_stationary_landing_correction() {
        let parsed = parse_companion_presentation_state(&serde_json::json!({
            "schemaVersion": 1,
            "companionId": "default",
            "bodyId": 1,
            "desktopFeet": {
                "space": "desktop-logical",
                "anchor": "character-feet",
                "x": 320.0,
                "y": 640.0
            },
            "velocity": { "x": 0.0, "y": 0.0 },
            "grounded": true,
            "movementState": "stationary",
            "attachmentState": "grounded",
            "surfaceKind": "desktop_floor",
            "facing": "unchanged",
            "updateKind": "correction",
            "sequence": 9,
            "revision": 4
        }))
        .expect("valid autonomous landing correction");

        assert_eq!(parsed.movement_state, "stationary");
        assert_eq!(parsed.update_kind, "correction");
        assert_eq!(parsed.surface_kind.as_deref(), Some("desktop_floor"));
    }

    #[test]
    fn progression_queue_is_idempotent_and_acknowledges_only_confirmed_ids() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let database = temp.path().join("ocp-local.db");
        let first_id = uuid::Uuid::now_v7();
        let second_id = uuid::Uuid::now_v7();
        let first = serde_json::json!({
            "id": first_id,
            "type": "ocp.companion.created",
            "version": "1.0",
            "source": "runtime",
            "time": "2026-08-26T10:00:00Z",
            "correlationId": uuid::Uuid::now_v7(),
            "contentType": "application/json",
            "data": {"companionId": "default", "characterId": "character.sabai"}
        })
        .to_string();
        let second = serde_json::json!({
            "id": second_id,
            "type": "ocp.runtime.ai-response",
            "version": "1.0",
            "source": "runtime",
            "time": "2026-08-26T10:01:00Z",
            "correlationId": uuid::Uuid::now_v7(),
            "contentType": "application/json",
            "data": {"messageId": "m1"}
        })
        .to_string();

        assert!(progression_queue_enqueue_db(&database, &first).expect("first enqueue"));
        assert!(!progression_queue_enqueue_db(&database, &first).expect("duplicate enqueue"));
        assert!(progression_queue_enqueue_db(&database, &second).expect("second enqueue"));
        let pending = progression_queue_list_db(&database, 100).expect("list pending");
        assert_eq!(pending.len(), 2);
        let removed = progression_queue_ack_db(
            &database,
            &serde_json::json!([first_id.to_string()]).to_string(),
        )
        .expect("ack first");
        assert_eq!(removed, 1);
        let remaining = progression_queue_list_db(&database, 100).expect("list remaining");
        assert_eq!(remaining, vec![second]);
    }

    #[test]
    fn progression_queue_rejects_non_uuid_event_ids_and_invalid_ack_batches() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let database = temp.path().join("ocp-local.db");
        assert!(progression_queue_enqueue_db(&database, r#"{"id":"forged"}"#).is_err());
        assert!(progression_queue_ack_db(&database, "[]").is_err());
        assert!(progression_queue_ack_db(&database, r#"["forged"]"#).is_err());
    }

    #[test]
    fn progression_projection_cache_is_account_scoped_and_replaces_revision() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let database = temp.path().join("ocp-local.db");
        let first_user = uuid::Uuid::now_v7();
        let second_user = uuid::Uuid::now_v7();
        let first = serde_json::json!({"revision": 1, "companions": []}).to_string();
        let updated = serde_json::json!({"revision": 2, "companions": []}).to_string();
        let second = serde_json::json!({"revision": 7, "companions": []}).to_string();

        progression_projection_store_db(&database, &first_user.to_string(), &first)
            .expect("first projection store");
        progression_projection_store_db(&database, &first_user.to_string(), &updated)
            .expect("projection replacement");
        progression_projection_store_db(&database, &second_user.to_string(), &second)
            .expect("second account projection store");

        assert_eq!(
            progression_projection_load_db(&database, &first_user.to_string())
                .expect("first projection load"),
            Some(updated)
        );
        assert_eq!(
            progression_projection_load_db(&database, &second_user.to_string())
                .expect("second projection load"),
            Some(second)
        );
        assert!(
            progression_projection_load_db(&database, &uuid::Uuid::now_v7().to_string())
                .expect("missing projection load")
                .is_none()
        );
    }

    #[test]
    fn progression_projection_cache_rejects_invalid_identity_and_shape() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let database = temp.path().join("ocp-local.db");
        let user = uuid::Uuid::now_v7();
        assert!(progression_projection_store_db(
            &database,
            "not-a-user",
            r#"{"revision":1,"companions":[]}"#,
        )
        .is_err());
        assert!(progression_projection_store_db(
            &database,
            &user.to_string(),
            r#"{"revision":-1,"companions":[]}"#,
        )
        .is_err());
        assert!(progression_projection_store_db(
            &database,
            &user.to_string(),
            r#"{"revision":1,"companions":{}}"#,
        )
        .is_err());
    }

    #[test]
    fn cloud_install_requires_matching_object_hash_and_signature_metadata() {
        let Some(bytes) = local_bible_fixture() else {
            eprintln!(
                "skipping local Bible fixture test: poc-assets are intentionally not tracked"
            );
            return;
        };
        let temp = tempfile::tempdir().expect("temporary directory");
        let source = temp.path().join("bible-cloud.ocp");
        let destination = temp.path().join("characters");
        fs::write(&source, &bytes).expect("cloud package fixture writes");
        let actual_sha = format!("{:x}", Sha256::digest(&bytes));

        assert!(install_verified_character_archive_with_expectations(
            &source,
            &destination,
            poc_character_trust_store().expect("poc trust"),
            Some(&"0".repeat(64)),
            Some(POC_BIBLE_KEY_ID),
            None,
        )
        .is_err());
        assert!(install_verified_character_archive_with_expectations(
            &source,
            &destination,
            poc_character_trust_store().expect("poc trust"),
            Some(&actual_sha),
            Some("ed25519:forged"),
            None,
        )
        .is_err());
        assert!(install_verified_character_archive_with_expectations(
            &source,
            &destination,
            poc_character_trust_store().expect("poc trust"),
            Some(&actual_sha),
            Some(POC_BIBLE_KEY_ID),
            Some("base64:forged"),
        )
        .is_err());
        assert!(
            !destination.exists(),
            "failed cloud trust checks must not extract files"
        );
    }

    #[test]
    fn tampered_bible_package_is_rejected_before_projection() {
        let Some(mut bytes) = local_bible_fixture() else {
            eprintln!(
                "skipping local Bible fixture test: poc-assets are intentionally not tracked"
            );
            return;
        };
        let temp = tempfile::tempdir().expect("temporary directory");
        let source = temp.path().join("bible-tampered.ocp");
        let destination = temp.path().join("characters");
        let last = bytes.len().checked_sub(1).expect("non-empty package");
        bytes[last] ^= 0x01;
        fs::write(&source, bytes).expect("tampered fixture writes");

        assert!(install_verified_character_archive(&source, &destination).is_err());
        assert!(
            !destination.exists(),
            "rejected bytes must not be extracted"
        );
    }
}
