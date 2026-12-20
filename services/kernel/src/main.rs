//! ocp-kernel — minimal Native Core Service (I2 walking skeleton).
//!
//! This is deliberately tiny: it exists so the Desktop Runtime has a real
//! process to talk to (ADR-0005 tier 2). It binds the local socket
//! (`ocp_ipc::transport::Listener`), authenticates peers (SEC-040), routes
//! connections on their declared handshake `intent`, and lets you drive the
//! RUNTIME_API request-facts from stdin while logging the outcome facts the
//! runtime sends back (NFR-004 correlation visible on the console).
//!
//! Kernel-integration slice (post-I6.5): this binary now composes the
//! library-proven components into one running process —
//! - **Companion Manager** (ADR-0013): every inbound fact routes through
//!   targeted-never-broadcast addressing to per-companion Actors; the
//!   staggered `tick()` drives one Behavior Engine **per companion**
//!   (`EngineHandler`), replacing I3's single shared engine.
//! - **Activity Context Engine** (RFC-0005/I11): consumes the OS-telemetry
//!   signal family and emits `ocp.activity.state-changed`, which reaches
//!   companions via their family subscriptions like any other trigger.
//! - **OS sampling** (`ocp-os-sensors`): a kernel-side loop samples
//!   foreground process + mouse idle every few seconds and publishes the
//!   cataloged `ocp.plugin.os-telemetry-*-changed` facts. Interpretive,
//!   flagged: the sampler stamps `pluginId: "ocp-kernel-sampler"` (the
//!   catalog's mandatory field normally names a granted plugin; here the
//!   kernel itself is the sampling principal) and deliberately omits
//!   `windowTitle` (optional in the schema; `default_interpreters()` only
//!   matches `processName`, and the title is higher-sensitivity payload).
//! - Reactions coming out of a companion's engine are **stamped with that
//!   `companionId`** when their payload lacks one — interpretive, flagged:
//!   Behavior `Action` data carries no companion field yet (a contract
//!   question for the UX-Graph/I8 era), and without the stamp every
//!   reaction would render on the default sprite.
//!
//! I7 Voice V1 kernel AI slice: the kernel now **hosts the AI Router** — the
//! "kernel doesn't host the router" gap flagged since I4 — for the `tts` route.
//! `/speech <text>` routes through a local OS-voice `tts` provider, mirrors the
//! synthesized WAV into the shared audio dir, and emits
//! `ocp.behavior.speech-requested{audioRef}` so the runtime plays real audio.
//! No cloud, no credential: the demo's voice is the OS voice.
//!
//! Still NOT here, named honestly: the Plugin Host (needs install/manifest
//! infrastructure and signed packages — its own slice), and the AI
//! TurnScheduler / **chat** routing (needs real cloud credentials + the
//! turn-taking front layer — the router is hosted, but only the `tts` chain is
//! wired; `chat` arrives with the first kernel chat slice).
//!
//! Usage:
//!   cargo run -p ocp-kernel
//! Environment:
//!   OCP_IPC_SOCKET  socket name (default "ocp-runtime")
//!   OCP_IPC_TOKEN   session token (default: freshly generated and printed)

#![forbid(unsafe_code)] // SEC-042

#[cfg(all(windows, feature = "agent-scheduler-experimental"))]
mod agent_scheduler_worker;

#[cfg(all(windows, feature = "agent-task-preview"))]
mod agent_action_review_bridge;
#[cfg(all(windows, feature = "agent-task-preview"))]
mod agent_desktop_pin;
#[cfg(all(windows, feature = "agent-host-bootstrap"))]
mod agent_live_gate;
#[cfg(all(windows, feature = "agent-host-bootstrap"))]
mod agent_task_dispatch;
#[cfg(all(windows, feature = "agent-host-bootstrap"))]
mod agent_task_lease;
#[cfg(all(windows, feature = "agent-task-preview"))]
mod agent_task_preview;
#[cfg(all(windows, test))]
mod s7_chat_authorized;
// Fail-closed history denial is platform-independent; the owner-bound
// chat-store and authorized RPC implementation remain Windows-only.
mod s7_chat_rpc_contract;
#[cfg(all(windows, test))]
mod s7_chat_store;

use std::collections::{HashMap, HashSet};
use std::io::BufRead;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use chrono::Utc;
use ocp_activity_context::{default_interpreters, ActivityContextEngine};
use ocp_audio_store::AudioStore;
use ocp_behavior_api::RulesEngine;
use ocp_behavior_engine::DeterministicEngine;
use ocp_character_package::{parse_and_resolve, ResolvedCharacter};
use ocp_companion_manager::{ActorHandler, CompanionManager, RouteOutcome};
use ocp_desktop_physics::WalkEdgeBehavior;
use ocp_event_bus::InProcessBus;
use ocp_ipc::transport::{Connection, Listener};
use ocp_ipc::{generate_token, recv_envelope, send_envelope, IpcError, INTENT_SUBSCRIBE};
use ocp_kernel::companion_physics_binding::{
    CompanionMovementCommand, CompanionPhysicsBindings, CompanionPhysicsBodyConfig,
};
#[cfg(feature = "proactive-companion-v1")]
use ocp_kernel::proactive_companion::{KernelProactiveCompanion, PREFERENCES_EVENT_TYPE};
use ocp_llm_router::adapter::{
    ProviderAdapter, StreamingSynthesizer, Synthesizer, TtsAdapter, WindowsSynthesizer,
};
use ocp_llm_router::providers::chatgpt_plan::ChatGptPlanAdapter;
use ocp_llm_router::providers::gemini_asr::{
    start_live_asr, GeminiAsrEvent, GeminiLiveAsrControl, LIVE_TRANSCRIBE_MODEL,
    LIVE_TRANSCRIBE_SAMPLE_RATE,
};
use ocp_llm_router::providers::gemini_live_voice::{
    start_live_voice, GeminiLiveVoiceControl, GeminiLiveVoiceEvent, LIVE_VOICE_INPUT_RATE,
    LIVE_VOICE_MODEL, LIVE_VOICE_OUTPUT_RATE,
};
use ocp_llm_router::providers::gemini_tts::{self, GeminiSynthesizer, VoiceGender};
use ocp_llm_router::providers::openai_realtime_voice::{
    start_openai_realtime_voice, OpenAiRealtimeVoiceControl, OpenAiRealtimeVoiceEvent,
    OPENAI_REALTIME_INPUT_RATE, OPENAI_REALTIME_MODEL, OPENAI_REALTIME_OUTPUT_RATE,
};
use ocp_llm_router::providers::openrouter::OpenRouterAdapter;
use ocp_llm_router::types::{
    CallerContext, Capability, ContentPart, CostClass, LatencyClass, Limits, Locality, Message,
    ModelInfo, ProviderCapabilities, Role, RoutePolicy, RouterRequest,
};
use ocp_llm_router::{
    CredentialStore, InMemoryConsentStore, InMemoryCredentialStore, OsKeystoreCredentialStore,
    Router,
};
use ocp_memory::{
    Caller as MemoryCaller, ContentType as MemoryContentType, ListRequest as MemoryListRequest,
    MemoryScope, MemoryStore, OsKeystoreKeyStore, RecallBudget as MemoryRecallBudget,
    RecallRequest as MemoryRecallRequest, SqliteStore, WriteRequest as MemoryWriteRequest,
};
use ocp_package_loader::{load as load_package, TrustStore};
use ocp_shared_types::{Envelope, Point2};
#[cfg(feature = "skill-mcp-host")]
use ocp_skill_host_executor::HostSkillExecutor;
use ocp_skill_runtime::{
    run_provider_turn, ProcessSkillExecutor, SkillExecutor, SkillRuntime, TurnError, TurnOutcome,
};
use ocp_voice::{synthesize_speech_request, SpeakRequest};
use serde_json::json;
use uuid::Uuid;

/// The shared audio directory the kernel mirrors synthesized clips into, byte-
/// identical to the runtime bridge's `audio_clip_path` (`OCP_AUDIO_DIR`, else
/// `<temp>/ocp-audio`) so a co-located runtime reads exactly the file the
/// kernel wrote — the file-backed `audioRef` transport (I7 V1, no binary IPC
/// path for V1). Both processes must agree on this dir; keeping the derivation
/// literally the same in both crates is that agreement.
fn audio_dir() -> std::path::PathBuf {
    std::env::var_os("OCP_AUDIO_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("ocp-audio"))
}

/// Capability descriptor for the local OS-voice `tts` provider (Free, Local —
/// no cloud, no credential). The offline / fallback tail of the chain.
fn os_tts_caps() -> ProviderCapabilities {
    ProviderCapabilities {
        provider_id: "os-tts".to_owned(),
        locality: Locality::Local,
        capabilities: vec![Capability::Tts],
        streaming: false,
        context_window: 0,
        latency_class: LatencyClass::Interactive,
        cost_class: CostClass::Free,
        models: vec![ModelInfo {
            model_id: "os-tts-system-voice".to_owned(),
            capabilities: vec![Capability::Tts],
            streaming: false,
        }],
    }
}

/// Capability descriptor for the Gemini cloud `tts` provider (Metered, Cloud —
/// needs a credential). The *preferred* head of the chain: it speaks Thai,
/// which the local OS voice can't.
fn gemini_tts_caps() -> ProviderCapabilities {
    gemini_tts_caps_for("gemini-tts", gemini_tts::DEFAULT_MODEL)
}

fn gemini_tts_caps_for(provider_id: &str, model: &str) -> ProviderCapabilities {
    ProviderCapabilities {
        provider_id: provider_id.to_owned(),
        locality: Locality::Cloud,
        capabilities: vec![Capability::Tts],
        streaming: gemini_tts::is_streaming_model(model),
        context_window: 0,
        latency_class: LatencyClass::Interactive,
        cost_class: CostClass::Metered,
        models: vec![ModelInfo {
            model_id: gemini_tts::supported_model(model).to_owned(),
            capabilities: vec![Capability::Tts],
            streaming: gemini_tts::is_streaming_model(model),
        }],
    }
}

/// Build the kernel's AI Router hosting the `tts` chain on `Tts`/`Metered`.
/// When `gemini_key` is present, the Gemini cloud voice is the preferred head
/// of the chain (it speaks Thai) and the local OS voice (`local_synth`) is the
/// offline fallback tail; without a key it's OS-voice-only. `local_synth` is
/// injected so `main` uses the real [`WindowsSynthesizer`] while tests use the
/// deterministic reference one.
fn build_voice_router(
    store: Arc<AudioStore>,
    local_synth: Box<dyn Synthesizer>,
    gemini_key: Option<String>,
    gender: VoiceGender,
) -> Router {
    build_voice_router_for_model(
        store,
        local_synth,
        gemini_key,
        gender,
        gemini_tts::DEFAULT_MODEL,
    )
}

fn build_voice_router_for_model(
    store: Arc<AudioStore>,
    local_synth: Box<dyn Synthesizer>,
    gemini_key: Option<String>,
    gender: VoiceGender,
    model: &str,
) -> Router {
    build_voice_router_for_voice_setting(
        store,
        local_synth,
        gemini_key,
        gemini_tts::voice_for(gender),
        model,
    )
}

fn build_voice_router_for_voice_setting(
    store: Arc<AudioStore>,
    local_synth: Box<dyn Synthesizer>,
    gemini_key: Option<String>,
    voice_setting: &str,
    model: &str,
) -> Router {
    // SEC-030: the router reads the credential for `gemini-tts` at call time.
    // Seed it from the resolved key (env or keystore, see `main`). For the demo
    // an in-memory store is fine; a production kernel would hand the router an
    // `OsKeystoreCredentialStore` directly instead of copying the key here.
    let mut credentials = InMemoryCredentialStore::new();
    if let Some(ref key) = gemini_key {
        credentials.set("gemini-tts", key.clone());
    }

    let mut router = Router::new(
        InProcessBus::new(),
        Box::new(InMemoryConsentStore::new()),
        Box::new(credentials),
    );

    let mut chain: Vec<&str> = Vec::new();
    if gemini_key.is_some() {
        router.register_provider(Box::new(TtsAdapter::new(
            gemini_tts_caps(),
            Arc::clone(&store),
            Box::new(GeminiSynthesizer::new(
                gemini_tts::supported_model(model),
                gemini_tts::voice_from_setting(voice_setting),
                Duration::from_secs(30),
            )),
        )));
        chain.push("gemini-tts");
    }
    router.register_provider(Box::new(TtsAdapter::new(os_tts_caps(), store, local_synth)));
    chain.push("os-tts");

    router.register_chain(Capability::Tts, CostClass::Metered, &chain);
    router
}

/// Runtime voice routing: Auto uses Gemini -> optional Gemini rollback ->
/// Windows TTS, including when no cloud credential is configured. Explicit
/// `gemini` remains cloud-only and `system` is Windows-only. No parallel TTS.
fn build_runtime_voice_router_for_voice_setting(
    store: Arc<AudioStore>,
    local_synth: Box<dyn Synthesizer>,
    gemini_key: Option<String>,
    voice_setting: &str,
    model: &str,
    provider_id: &str,
) -> Router {
    let mut credentials = InMemoryCredentialStore::new();
    if let Some(ref key) = gemini_key {
        credentials.set("gemini-tts-primary", key.clone());
        credentials.set("gemini-tts-fallback", key.clone());
    }
    let mut router = Router::new(
        InProcessBus::new(),
        Box::new(InMemoryConsentStore::new()),
        Box::new(credentials),
    );
    let mut chain: Vec<&str> = Vec::new();
    if provider_id == "system" || (provider_id == "auto" && gemini_key.is_none()) {
        router.register_provider(Box::new(TtsAdapter::new(os_tts_caps(), store, local_synth)));
        chain.push("os-tts");
    } else if gemini_key.is_some() {
        let primary_model = gemini_tts::supported_model(model);
        router.register_provider(Box::new(TtsAdapter::new(
            gemini_tts_caps_for("gemini-tts-primary", primary_model),
            Arc::clone(&store),
            Box::new(GeminiSynthesizer::new(
                primary_model,
                gemini_tts::voice_from_setting(voice_setting),
                Duration::from_secs(30),
            )),
        )));
        chain.push("gemini-tts-primary");
        if gemini_tts::is_streaming_model(primary_model) {
            // Retain the previous 3.1 -> 2.5 rollback chain while new 3.8
            // Flash-Lite falls back to the stable 3.8 Flash quality model.
            let fallback_model = if primary_model == gemini_tts::LEGACY_STREAMING_MODEL {
                gemini_tts::LEGACY_ECONOMY_MODEL
            } else {
                gemini_tts::DEFAULT_MODEL
            };
            router.register_provider(Box::new(TtsAdapter::new(
                gemini_tts_caps_for("gemini-tts-fallback", fallback_model),
                Arc::clone(&store),
                Box::new(GeminiSynthesizer::new(
                    fallback_model,
                    gemini_tts::voice_from_setting(voice_setting),
                    Duration::from_secs(30),
                )),
            )));
            chain.push("gemini-tts-fallback");
        }
        if provider_id == "auto" {
            router.register_provider(Box::new(TtsAdapter::new(os_tts_caps(), store, local_synth)));
            chain.push("os-tts");
        }
    }
    router.register_chain(Capability::Tts, CostClass::Metered, &chain);
    router
}

/// Resolve the vendor-specific streaming voice behind a provider-neutral seam.
/// Today Gemini is the only streaming adapter, but Kernel/Runtime no longer
/// depend on its concrete type. Adding OpenAI later is an adapter/factory change
/// rather than another speech lifecycle implementation.
fn streaming_tts_synthesizer(
    provider_id: &str,
    model: &str,
    voice_setting: &str,
) -> Option<Box<dyn StreamingSynthesizer>> {
    match provider_id {
        "auto" | "cloud" | "gemini" | "gemini-tts" if gemini_tts::is_streaming_model(model) => {
            Some(Box::new(GeminiSynthesizer::new(
                gemini_tts::supported_model(model),
                gemini_tts::voice_from_setting(voice_setting),
                Duration::from_secs(30),
            )))
        }
        _ => None,
    }
}

/// Streaming delivery is opt-in. Quality-first whole-clip synthesis is the
/// default because it lets the provider complete/validate the audio container
/// before Godot playback. The experimental low-latency path can still be
/// requested explicitly with `deliveryMode=streaming`.
fn runtime_tts_streaming_requested(env: &Envelope) -> bool {
    env.data
        .get("deliveryMode")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "streaming" | "realtime" | "low-latency"
            )
        })
}

/// Stream one RuntimeV3 chat TTS request through the selected provider adapter.
/// The first audio delta creates the normal `speech-requested` lifecycle, then
/// each subsequent decoded PCM delta is forwarded using a vendor-neutral audio
/// envelope. If streaming was not explicitly requested or the provider cannot
/// stream, the caller uses the whole-clip quality route instead.
fn runtime_tts_request_streaming(env: &Envelope, presentation: &Presentation) -> bool {
    if env.event_type != "ocp.runtime.tts-requested" || !runtime_tts_streaming_requested(env) {
        return false;
    }
    let text = env
        .data
        .get("text")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim();
    if text.is_empty() {
        return false;
    }
    let provider_id = env
        .data
        .get("providerId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("auto")
        .to_ascii_lowercase();
    if provider_id == "system" {
        return false;
    }
    let model = env
        .data
        .get("modelId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(gemini_tts::DEFAULT_MODEL);
    let voice_setting = env
        .data
        .get("voice")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("auto");
    let Some(synthesizer) = streaming_tts_synthesizer(&provider_id, model, voice_setting) else {
        return false;
    };
    // Gemini is the only streaming provider in this slice. Credential lookup
    // remains provider-side in Kernel so the Runtime never receives a secret.
    let Some(key) = gemini_key() else {
        eprintln!("[kernel] [voice-stream] provider credential unavailable; fallback=router");
        return false;
    };
    let format = synthesizer.stream_format();
    let companion_id = env
        .data
        .get("companionId")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("default");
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
    let speech_id = uuid::Uuid::now_v7();
    println!(
        "[kernel] [voice-stream] start provider={} model={} voice={} text_chars={} message={} chunk={}",
        provider_id,
        model,
        voice_setting,
        text.chars().count(),
        message_id,
        chunk_index,
    );
    let mut started = false;
    let mut sequence = 0_i64;
    let mut on_audio = |audio: &[u8]| {
        if !started {
            let speech = Envelope::new(
                "ocp.behavior.speech-requested",
                "kernel",
                serde_json::json!({
                    "speechId": speech_id,
                    "companionId": companion_id,
                    "text": text,
                    "subtitle": true,
                    "streaming": true,
                    "messageId": message_id,
                    "chunkIndex": chunk_index,
                    "final": final_chunk,
                }),
            )
            .map_err(|_| ocp_llm_router::adapter::ProviderError::ElevatedErrorRate)?;
            push(presentation, &speech);
            started = true;
        }
        let encoded = base64::engine::general_purpose::STANDARD.encode(audio);
        let event = Envelope::new(
            "ocp.behavior.speech-audio-chunk",
            "kernel",
            serde_json::json!({
                "speechId": speech_id,
                "companionId": companion_id,
                "messageId": message_id,
                "chunkIndex": chunk_index,
                "sequence": sequence,
                "audioBase64": encoded,
                "sampleRate": format.sample_rate,
                "channels": format.channels,
                "sampleWidth": format.sample_width,
            }),
        )
        .map_err(|_| ocp_llm_router::adapter::ProviderError::ElevatedErrorRate)?;
        push(presentation, &event);
        sequence += 1;
        Ok(())
    };
    let result = synthesizer.stream_synthesize(text, Some(key.as_str()), &mut on_audio);

    if !started {
        eprintln!(
            "[kernel] [voice-stream] no audio delta; fallback=router message={} chunk={}",
            message_id, chunk_index
        );
        return false;
    }

    let outcome = if result.is_ok() {
        "finished"
    } else {
        "stream-error"
    };
    if outcome != "finished" {
        eprintln!(
            "[kernel] [voice-stream] stream-error speech={} message={} chunk={}",
            speech_id, message_id, chunk_index
        );
    }
    if let Ok(event) = Envelope::new(
        "ocp.behavior.speech-audio-finished",
        "kernel",
        serde_json::json!({
            "speechId": speech_id,
            "companionId": companion_id,
            "messageId": message_id,
            "chunkIndex": chunk_index,
            "final": final_chunk,
            "outcome": outcome,
        }),
    ) {
        push(presentation, &event);
    }
    true
}

/// Convert one RuntimeV3 chat TTS chunk into the existing behavior speech
/// envelope. The runtime never receives provider credentials; it sends only
/// text + voice/provider preference. A fresh router per serialized chunk keeps
/// the accept-loop thread ownership simple while reusing the production cloud
/// chain (Gemini primary -> Gemini fallback -> emergency Windows voice) or the
/// explicitly selected Windows voice, plus the same file-backed AudioStore.
fn runtime_tts_request_to_speech(
    env: &Envelope,
    audio_store: &Arc<AudioStore>,
) -> Option<Envelope> {
    // Resolve on every RuntimeV3 request so a key saved/replaced from the
    // Control Center becomes effective immediately without restarting Kernel.
    // The secret remains kernel-side and never crosses IPC back to Godot.
    let gemini = gemini_key();
    let voice_setting = env
        .data
        .get("voice")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("profile:neutral:adult");
    let provider_id = env
        .data
        .get("providerId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("auto")
        .to_ascii_lowercase();
    let local_synth: Box<dyn Synthesizer> = if provider_id == "system" {
        Box::new(WindowsSynthesizer::from_voice_setting(voice_setting))
    } else {
        Box::new(WindowsSynthesizer::fallback_default())
    };
    runtime_tts_request_to_speech_with_synth(env, audio_store, &gemini, local_synth)
}

fn runtime_voice_route_reason(
    text: &str,
    voice: &str,
    provider_id: &str,
    cloud_voice_configured: bool,
    route_audit: &[String],
) -> &'static str {
    if provider_id == "auto" && !cloud_voice_configured {
        return WindowsSynthesizer::failure_reason(text, voice);
    }
    if provider_id != "system" && !cloud_voice_configured {
        return "provider-credential-required";
    }
    let cloud_unreachable = cloud_voice_configured
        && route_audit
            .iter()
            .any(|entry| entry.contains("PROVIDER gemini-tts") && entry.contains("(Unreachable)"));
    if cloud_unreachable {
        "dns-unreachable"
    } else if cloud_voice_configured
        && route_audit
            .iter()
            .any(|entry| entry.contains("PROVIDER gemini-tts") && entry.contains("(AuthFailed)"))
    {
        "provider-auth-failed"
    } else if cloud_voice_configured
        && route_audit
            .iter()
            .any(|entry| entry.contains("PROVIDER gemini-tts") && entry.contains("(QuotaExceeded)"))
    {
        "provider-quota-exceeded"
    } else if cloud_voice_configured
        && route_audit
            .iter()
            .any(|entry| entry.contains("PROVIDER gemini-tts") && entry.contains("(RateLimited)"))
    {
        "provider-rate-limited"
    } else if cloud_voice_configured
        && route_audit.iter().any(|entry| {
            entry.contains("PROVIDER gemini-tts") && entry.contains("(InvalidRequest)")
        })
    {
        "provider-invalid-request"
    } else if cloud_voice_configured
        && route_audit.iter().any(|entry| {
            entry.contains("PROVIDER gemini-tts") && entry.contains("(InvalidResponse)")
        })
    {
        "provider-invalid-response"
    } else if cloud_voice_configured
        && route_audit.iter().any(|entry| {
            entry.contains("PROVIDER gemini-tts")
                && (entry.contains("(ElevatedErrorRate)") || entry.contains("(Timeout)"))
        })
    {
        "provider-service-error"
    } else if provider_id == "system" {
        WindowsSynthesizer::failure_reason(text, voice)
    } else {
        "tts-unavailable"
    }
}

fn runtime_tts_request_to_speech_with_synth(
    env: &Envelope,
    audio_store: &Arc<AudioStore>,
    gemini: &Option<String>,
    local_synth: Box<dyn Synthesizer>,
) -> Option<Envelope> {
    if env.event_type != "ocp.runtime.tts-requested" {
        return None;
    }
    let text = env
        .data
        .get("text")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim();
    if text.is_empty() {
        eprintln!("[kernel] [voice] rejected empty runtime TTS request");
        return None;
    }
    let companion_id = env
        .data
        .get("companionId")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("default");
    let voice = env
        .data
        .get("voice")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("neutral");
    let provider_id = env
        .data
        .get("providerId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("auto")
        .to_ascii_lowercase();
    let selected_gemini = if provider_id == "system" {
        None
    } else {
        gemini.clone()
    };
    if provider_id == "gemini" && selected_gemini.is_none() {
        eprintln!(
            "[kernel] [voice] Gemini-only TTS requires a credential; local fallback disabled"
        );
    }

    let model = gemini_tts::supported_model(
        env.data
            .get("modelId")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(gemini_tts::DEFAULT_MODEL),
    );
    let cloud_voice_configured = selected_gemini.is_some();
    let mut router = build_runtime_voice_router_for_voice_setting(
        Arc::clone(audio_store),
        local_synth,
        selected_gemini,
        voice,
        model,
        &provider_id,
    );
    let audit_before = router.audit_log().len();
    let mut speech = synthesize_speech_request(
        &mut router,
        audio_store,
        &SpeakRequest {
            companion_id: companion_id.to_owned(),
            correlation_id: env.id,
            text: text.to_owned(),
            subtitle: true,
            interruptible: true,
            voice_id: None,
        },
    );
    let route_audit = &router.audit_log()[audit_before..];
    if speech.data["audioRef"].is_null() {
        let reason = runtime_voice_route_reason(
            text,
            voice,
            &provider_id,
            cloud_voice_configured,
            route_audit,
        );
        if let Some(data) = speech.data.as_object_mut() {
            data.insert(
                "routeReason".to_owned(),
                serde_json::Value::String(reason.to_owned()),
            );
        }
    }
    for entry in route_audit {
        println!("[kernel] [route] {entry}");
    }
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
    if let Some(data) = speech.data.as_object_mut() {
        data.insert(
            "messageId".to_owned(),
            serde_json::Value::String(message_id.to_owned()),
        );
        data.insert("chunkIndex".to_owned(), serde_json::json!(chunk_index));
        data.insert("final".to_owned(), serde_json::json!(final_chunk));
    }
    println!(
        "[kernel] [voice] runtime TTS message={message_id} chunk={chunk_index} audio={} voice={}",
        !speech.data["audioRef"].is_null(),
        gemini_tts::voice_from_setting(voice),
    );
    Some(speech)
}

type SharedSkillRuntime = Arc<Mutex<Option<SkillRuntime>>>;

fn configured_skill_roots() -> Vec<std::path::PathBuf> {
    let mut roots = Vec::new();
    if let Some(value) = std::env::var_os("OCP_SKILL_ROOTS") {
        roots.extend(std::env::split_paths(&value));
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let store_runtime_root = std::path::PathBuf::from(appdata)
            .join("Godot")
            .join("app_userdata")
            .join("OCP Desktop Runtime")
            .join("packages")
            .join("skills")
            .join(".runtime");
        if store_runtime_root.is_dir() {
            roots.push(store_runtime_root);
        }
    }
    let default_root = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .map(|path| path.join("OCP").join("skills"))
        .or_else(|| {
            std::env::var_os("HOME")
                .map(std::path::PathBuf::from)
                .map(|path| path.join(".ocp").join("skills"))
        });
    if let Some(root) = default_root.filter(|path| path.is_dir()) {
        roots.push(root);
    }
    roots.sort();
    roots.dedup();
    roots
}

#[cfg(feature = "skill-mcp-host")]
fn configured_skill_mcp_data_root() -> std::path::PathBuf {
    if let Some(path) = std::env::var_os("OCP_SKILL_MCP_DATA_ROOT") {
        return std::path::PathBuf::from(path);
    }
    std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .map(|path| path.join("OCP").join("skill-mcp-data"))
        .or_else(|| {
            std::env::var_os("HOME")
                .map(std::path::PathBuf::from)
                .map(|path| path.join(".ocp").join("skill-mcp-data"))
        })
        .unwrap_or_else(|| std::env::temp_dir().join("ocp-skill-mcp-data"))
}

fn load_production_skill_runtime() -> Option<SkillRuntime> {
    let roots = configured_skill_roots();
    if roots.is_empty() {
        println!("[kernel] Skills catalog: no configured roots; execution backends remain off");
        return None;
    }
    let process_executor = match ProcessSkillExecutor::auto() {
        Ok(executor) => executor,
        Err(error) => {
            eprintln!("[kernel] Skills executor setup unavailable: {error}");
            return None;
        }
    };
    #[cfg(feature = "skill-mcp-host")]
    let executor: Box<dyn SkillExecutor> = Box::new(HostSkillExecutor::production(
        process_executor,
        configured_skill_mcp_data_root(),
        Duration::from_secs(15),
    ));
    #[cfg(not(feature = "skill-mcp-host"))]
    let executor: Box<dyn SkillExecutor> = Box::new(process_executor);

    match SkillRuntime::discover(&roots, executor) {
        Ok((runtime, rejected)) => {
            let tools = runtime.tool_info();
            println!(
                "[kernel] Skills catalog: roots={} reviewed_tools={} (metadata only; workers off)",
                roots.len(),
                tools.len()
            );
            for item in rejected {
                eprintln!(
                    "[kernel] Skill ignored at {}: {}",
                    item.path.display(),
                    item.reason
                );
            }
            if tools.is_empty() {
                None
            } else {
                Some(runtime)
            }
        }
        Err(error) => {
            eprintln!("[kernel] Skills catalog unavailable: {error}");
            None
        }
    }
}

fn skill_catalog_change_action(env: &Envelope) -> Option<&str> {
    if env.event_type != "ocp.runtime.skill-catalog-changed"
        || env
            .data
            .get("schemaVersion")
            .and_then(serde_json::Value::as_u64)
            != Some(1)
    {
        return None;
    }
    let package_id = env.data.get("packageId")?.as_str()?.trim();
    let version = env.data.get("version")?.as_str()?.trim();
    let action = env.data.get("action")?.as_str()?.trim();
    if !package_id.starts_with("skill.")
        || package_id.len() > 160
        || package_id.contains('/')
        || package_id.contains('\\')
        || package_id.contains("..")
        || version.is_empty()
        || version.len() > 64
        || !matches!(action, "installed" | "invalidating" | "uninstalled")
    {
        return None;
    }
    Some(action)
}

fn apply_skill_catalog_change(env: &Envelope, skill_runtime: &SharedSkillRuntime) -> bool {
    let Some(action) = skill_catalog_change_action(env) else {
        return false;
    };
    let mut runtime = skill_runtime.lock().expect("skill runtime lock");
    if action == "invalidating" {
        *runtime = None;
        println!("[kernel] Skills catalog invalidated before Store uninstall");
    } else {
        *runtime = load_production_skill_runtime();
        let tools = runtime
            .as_ref()
            .map_or(0, |catalog| catalog.tool_info().len());
        println!("[kernel] Skills catalog refreshed action={action} reviewed_tools={tools}");
    }
    true
}

/// Run one secure OpenAI-compatible chat turn for RuntimeV3. The API key is
/// resolved in Kernel from the OS keystore and never crosses IPC into Godot.
/// The wire contract intentionally uses the widely-supported Chat Completions
/// shape through `OpenRouterAdapter::with_base_url`, so OpenAI-compatible
/// gateways can be selected by base URL + model without adding vendor code to
/// the presentation layer.
fn runtime_cloud_ai_request_to_response(
    env: &Envelope,
    skill_runtime: Option<&mut SkillRuntime>,
) -> Option<Envelope> {
    if env.event_type != "ocp.runtime.ai-requested" {
        return None;
    }
    let provider_id = env
        .data
        .get("providerId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("openai-compatible")
        .trim()
        .to_ascii_lowercase();
    let credential = if provider_id == "chatgpt-plan" {
        // ChatGPT-plan OAuth must never fall back to an API-key environment
        // variable. The selected profile's short-lived access token is kept
        // in the OS keystore under its distinct provider id.
        OsKeystoreCredentialStore::new("ocp-ai-provider").get("chatgpt-plan")
    } else {
        std::env::var("OPENAI_COMPATIBLE_API_KEY")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| OsKeystoreCredentialStore::new("ocp-ai-provider").get(&provider_id))
    };
    runtime_cloud_ai_request_to_response_with_credential_and_skills(
        env,
        credential.as_deref(),
        skill_runtime,
    )
}

fn parse_semantic_emotion_response(raw: &str) -> (String, Option<serde_json::Value>) {
    let trimmed = raw.trim();
    let candidate = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```JSON"))
        .unwrap_or(trimmed)
        .strip_suffix("```")
        .unwrap_or(trimmed)
        .trim();
    let Ok(value) = serde_json::from_str::<serde_json::Value>(candidate) else {
        return (trimmed.to_owned(), None);
    };
    let Some(object) = value.as_object() else {
        return (trimmed.to_owned(), None);
    };
    let text = object
        .get("text")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim();
    if text.is_empty() {
        return (trimmed.to_owned(), None);
    }
    let emotion = object
        .get("emotion")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("neutral")
        .trim()
        .to_ascii_lowercase();
    let allowed_emotion = ["neutral", "happy", "sad", "angry", "surprised", "excited"];
    let emotion = if allowed_emotion.contains(&emotion.as_str()) {
        emotion
    } else {
        "neutral".to_owned()
    };
    let intensity = object
        .get("intensity")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.5)
        .clamp(0.0, 1.0);
    let gesture_raw = object
        .get("gesture")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let allowed_gesture = ["wave", "nod", "shake", "think"];
    let gesture = allowed_gesture
        .contains(&gesture_raw.as_str())
        .then_some(gesture_raw);
    (
        text.to_owned(),
        Some(json!({
            "schema": "semantic-emotion/1",
            "emotion": emotion,
            "intensity": intensity,
            "gesture": gesture,
            "source": "provider-structured-output",
        })),
    )
}

#[cfg(test)]
fn runtime_cloud_ai_request_to_response_with_credential(
    env: &Envelope,
    credential: Option<&str>,
) -> Option<Envelope> {
    runtime_cloud_ai_request_to_response_with_credential_and_skills(env, credential, None)
}

/// Deterministic, intentionally narrow fast path: routine greetings should
/// not advertise every installed Skill to cloud providers. This prevents
/// unnecessary tool-schema negotiation for plain conversation while keeping
/// reviewed Skill invocation available for all substantive requests.
fn is_plain_greeting_without_skill_intent(prompt: &str) -> bool {
    let normalized = prompt
        .trim()
        .trim_end_matches(|c: char| c.is_ascii_punctuation() || matches!(c, '。' | '！' | '？'))
        .trim()
        .to_lowercase();
    matches!(
        normalized.as_str(),
        "สวัสดี"
            | "สวัสดีครับ"
            | "สวัสดีค่ะ"
            | "สวัสดี วันนี้เป็นอย่างไรบ้าง"
            | "สวัสดี วันนี้เป็นอย่างไรบ้างครับ"
            | "สวัสดี วันนี้เป็นอย่างไรบ้างค่ะ"
            | "สวัสดี ช่วยแนะนำตัวเองหน่อย"
            | "สวัสดี ช่วยแนะนำตัวเองหน่อยครับ"
            | "สวัสดี ช่วยแนะนำตัวเองหน่อยค่ะ"
            | "ช่วยแนะนำตัวเองหน่อย"
            | "hi"
            | "hello"
            | "hey"
            | "hello there"
            | "hi how are you"
            | "hello how are you"
            | "how are you"
            | "good morning"
            | "good afternoon"
            | "good evening"
    )
}

fn runtime_cloud_ai_request_to_response_with_credential_and_skills(
    env: &Envelope,
    credential: Option<&str>,
    skill_runtime: Option<&mut SkillRuntime>,
) -> Option<Envelope> {
    if env.event_type != "ocp.runtime.ai-requested" {
        return None;
    }
    let message_id = env
        .data
        .get("messageId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim();
    let prompt = env
        .data
        .get("prompt")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim();
    let system_prompt = env
        .data
        .get("systemPrompt")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim();
    let provider_id = env
        .data
        .get("providerId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("openai-compatible")
        .trim()
        .to_ascii_lowercase();
    let base_url = env
        .data
        .get("baseUrl")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim();
    let model = env
        .data
        .get("model")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim();
    let timeout_seconds = env
        .data
        .get("timeoutSeconds")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(45)
        .clamp(5, 300);
    let max_output_tokens = env
        .data
        .get("maxOutputTokens")
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(1024)
        .clamp(16, 16_384);
    let semantic_emotion_enabled = env
        .data
        .get("semanticEmotionEnabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    let failure = |error: String| {
        Envelope::new(
            "ocp.runtime.ai-response",
            "kernel",
            json!({
                "messageId": message_id,
                "providerId": provider_id,
                "model": model,
                "ok": false,
                "error": error,
            }),
        )
        .ok()
        .map(|response| response.with_correlation(env.id))
    };

    if message_id.is_empty() || prompt.is_empty() {
        return failure("Cloud AI request is missing message id or prompt".to_owned());
    }
    if base_url.is_empty() || model.is_empty() {
        return failure(if provider_id == "chatgpt-plan" {
            "ChatGPT-plan model is required".to_owned()
        } else {
            "OpenAI-compatible Base URL and model are required".to_owned()
        });
    }
    if provider_id == "chatgpt-plan" {
        if base_url.trim_end_matches('/') != "https://api.openai.com/v1" {
            return failure("ChatGPT-plan requests must use https://api.openai.com/v1".to_owned());
        }
    } else if !base_url.to_ascii_lowercase().starts_with("https://") {
        return failure("OpenAI-compatible cloud Base URL must use HTTPS".to_owned());
    }
    let Some(token) = credential.filter(|value| !value.trim().is_empty()) else {
        return failure(if provider_id == "chatgpt-plan" {
            "ChatGPT account is not connected or its access token is unavailable".to_owned()
        } else {
            "OpenAI-compatible API key is not configured".to_owned()
        });
    };

    let adapter: Box<dyn ProviderAdapter> = if provider_id == "chatgpt-plan" {
        Box::new(ChatGptPlanAdapter::with_base_url(
            base_url,
            model,
            Duration::from_secs(timeout_seconds),
        ))
    } else {
        Box::new(OpenRouterAdapter::with_base_url(
            provider_id.clone(),
            base_url,
            model,
            Duration::from_secs(timeout_seconds),
        ))
    };
    let request = RouterRequest {
        request_id: uuid::Uuid::now_v7(),
        correlation_id: env.id,
        capability: Capability::Chat,
        messages: {
            let mut messages = Vec::with_capacity(26);
            let mut effective_system_prompt = system_prompt.to_owned();
            if semantic_emotion_enabled {
                if !effective_system_prompt.is_empty() {
                    effective_system_prompt.push_str("\n\n");
                }
                effective_system_prompt.push_str(
                    "Response envelope: return ONLY one valid JSON object with keys text, emotion, intensity, gesture. text contains the complete user-facing reply. emotion must be one of neutral, happy, sad, angry, surprised, excited. intensity is a number 0..1. gesture is null or one of wave, nod, shake, think. Gesture/emotion are descriptive suggestions only and never permissions or tool commands. Do not wrap the JSON in Markdown fences."
                );
            }
            if !effective_system_prompt.is_empty() {
                messages.push(Message {
                    role: Role::System,
                    content: vec![ContentPart::Text {
                        value: effective_system_prompt,
                    }],
                });
            }

            // ChatGPT-plan HTTP requests cannot rely on persistent server-side
            // conversation state. Runtime may therefore attach a bounded full
            // chat projection. Other cloud providers also accept this neutral
            // history without changing their credential or routing policy.
            if let Some(history) = env
                .data
                .get("history")
                .and_then(serde_json::Value::as_array)
            {
                for entry in history
                    .iter()
                    .rev()
                    .take(24)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                {
                    let Some(object) = entry.as_object() else {
                        continue;
                    };
                    let role = match object.get("role").and_then(serde_json::Value::as_str) {
                        Some("assistant") => Role::Assistant,
                        Some("user") => Role::User,
                        _ => continue,
                    };
                    let text = object
                        .get("text")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .trim();
                    if text.is_empty() || text.len() > 8_000 {
                        continue;
                    }
                    messages.push(Message {
                        role,
                        content: vec![ContentPart::Text {
                            value: text.to_owned(),
                        }],
                    });
                }
            }
            let already_has_prompt = messages.last().is_some_and(|message| {
                message.role == Role::User
                    && message
                        .content
                        .iter()
                        .any(|part| matches!(part, ContentPart::Text { value } if value == prompt))
            });
            if !already_has_prompt {
                messages.push(Message {
                    role: Role::User,
                    content: vec![ContentPart::Text {
                        value: prompt.to_owned(),
                    }],
                });
            }
            messages
        },
        memory_excerpts: vec![],
        tools: vec![],
        caller_context: CallerContext {
            context_id: "runtime-v3-chat".to_owned(),
            granted_capabilities: vec![],
        },
        policy: RoutePolicy {
            max_cost_class: CostClass::Metered,
            allow_cloud: true,
        },
        streaming: false,
        foreground: true,
        limits: Limits { max_output_tokens },
    };

    let mut used_skill_tool: Option<String> = None;
    let response_result = if let Some(runtime) = skill_runtime {
        if is_plain_greeting_without_skill_intent(prompt) {
            // No tools, grants or executable Skill path in plain greetings.
            // Provider can answer naturally; used_skill_tool stays None.
            adapter
                .invoke(&request, Some(token))
                .map_err(|error| format!("AI provider request failed: {error:?}"))
        } else {
            match run_provider_turn(runtime, adapter.as_ref(), &request, Some(token)) {
                Ok(TurnOutcome::Completed {
                    response,
                    used_tool,
                }) => {
                    used_skill_tool = used_tool;
                    Ok(response)
                }
                Ok(TurnOutcome::ConsentRequired(prompt)) => {
                    return Envelope::new(
                    "ocp.runtime.ai-response",
                    "kernel",
                    json!({
                        "messageId": message_id,
                        "providerId": provider_id,
                        "model": model,
                        "ok": false,
                        "error": "skill-consent-required",
                        "skillConsent": {
                            "promptId": prompt.id(),
                            "skillId": prompt.skill_id(),
                            "risk": format!("{:?}", prompt.risk()).to_ascii_lowercase(),
                            "requirement": format!("{:?}", prompt.requirement()).to_ascii_lowercase(),
                            "request": format!("{:?}", prompt.request()),
                        }
                    }),
                )
                .ok()
                .map(|reply| reply.with_correlation(env.id));
                }
                Err(TurnError::Provider(message)) => {
                    Err(format!("AI provider request failed: {message}"))
                }
                Err(error) => Err(format!("Skill tool orchestration failed: {error}")),
            }
        }
    } else {
        adapter
            .invoke(&request, Some(token))
            .map_err(|error| format!("{} request failed: {error:?}", provider_id))
    };

    match response_result {
        Ok(response) => {
            let raw_text = response
                .content
                .iter()
                .filter_map(|part| match part {
                    ContentPart::Text { value } => Some(value.as_str()),
                    ContentPart::Image { .. } | ContentPart::Audio { .. } => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
                .trim()
                .to_owned();
            if raw_text.is_empty() {
                return failure("OpenAI-compatible provider returned an empty response".to_owned());
            }
            let (text, semantic_emotion) = if semantic_emotion_enabled {
                parse_semantic_emotion_response(&raw_text)
            } else {
                (raw_text, None)
            };
            Envelope::new(
                "ocp.runtime.ai-response",
                "kernel",
                json!({
                    "messageId": message_id,
                    "providerId": provider_id,
                    "model": response.model_id,
                    "ok": true,
                    "text": text,
                    "semanticEmotion": semantic_emotion,
                    // Filled only after the reviewed Skill Runtime actually
                    // completed the authorized tool invocation. Never infer
                    // provenance from the model response or user prompt.
                    "usedSkillTool": used_skill_tool,
                }),
            )
            .ok()
            .map(|reply| reply.with_correlation(env.id))
        }
        Err(error) => failure(error),
    }
}

fn runtime_memory_db_path() -> std::path::PathBuf {
    if let Some(explicit) = std::env::var_os("OCP_MEMORY_DB") {
        return std::path::PathBuf::from(explicit);
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return std::path::PathBuf::from(local)
            .join("OCP")
            .join("memory")
            .join("companion-memory.db");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return std::path::PathBuf::from(home)
            .join(".ocp")
            .join("memory")
            .join("companion-memory.db");
    }
    std::env::temp_dir()
        .join("ocp")
        .join("memory")
        .join("companion-memory.db")
}

fn open_runtime_memory_store() -> Result<SqliteStore, String> {
    let path = runtime_memory_db_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create memory directory failed: {error}"))?;
    }
    let mut key_store = OsKeystoreKeyStore::new("ocp-memory");
    SqliteStore::open_profile(&path, "default", &mut key_store)
        .map_err(|error| format!("open memory store failed: {error}"))
}

fn runtime_memory_caller() -> MemoryCaller {
    MemoryCaller::Core {
        component: "runtime-v3-chat".to_owned(),
    }
}

fn ensure_runtime_memory_store(
    store: &mut Option<SqliteStore>,
) -> Result<&mut SqliteStore, String> {
    if store.is_none() {
        *store = Some(open_runtime_memory_store()?);
    }
    store
        .as_mut()
        .ok_or_else(|| "memory store is unavailable".to_owned())
}

fn bounded_memory_text(value: &str, max_chars: usize) -> String {
    value.trim().chars().take(max_chars).collect()
}

fn normalized_runtime_memory_companion_id(value: &str) -> Result<String, String> {
    let normalized = if value.trim().is_empty() {
        "default"
    } else {
        value.trim()
    };
    if !valid_companion_id(normalized) {
        return Err("invalid companion id for memory request".to_owned());
    }
    Ok(normalized.to_owned())
}

fn bounded_memory_content_for_transport(content: &str) -> String {
    let trimmed = content.trim();
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if value.get("kind").and_then(serde_json::Value::as_str) == Some("conversation-turn") {
            return json!({
                "kind": "conversation-turn",
                "messageId": bounded_memory_text(
                    value.get("messageId").and_then(serde_json::Value::as_str).unwrap_or_default(),
                    160,
                ),
                "user": bounded_memory_text(
                    value.get("user").and_then(serde_json::Value::as_str).unwrap_or_default(),
                    600,
                ),
                "assistant": bounded_memory_text(
                    value.get("assistant").and_then(serde_json::Value::as_str).unwrap_or_default(),
                    900,
                ),
            })
            .to_string();
        }
    }
    bounded_memory_text(trimmed, 2400)
}

fn explicit_long_term_fact(user_text: &str) -> Option<String> {
    let trimmed = user_text.trim();
    if trimmed.is_empty() {
        return None;
    }

    for prefix in ["ช่วยจำไว้ว่า", "จำไว้ว่า", "ช่วยจำว่า"]
    {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let fact = rest
                .trim_start_matches(|ch: char| ch.is_whitespace() || matches!(ch, ':' | '-' | ','));
            let bounded = bounded_memory_text(fact, 1200);
            return (!bounded.is_empty()).then_some(bounded);
        }
    }

    let lower = trimmed.to_ascii_lowercase();
    for prefix in [
        "please remember that",
        "remember that",
        "please remember:",
        "remember:",
    ] {
        if lower.starts_with(prefix) {
            let rest = &trimmed[prefix.len()..];
            let fact = rest
                .trim_start_matches(|ch: char| ch.is_whitespace() || matches!(ch, ':' | '-' | ','));
            let bounded = bounded_memory_text(fact, 1200);
            return (!bounded.is_empty()).then_some(bounded);
        }
    }
    None
}

fn write_explicit_long_term_memory(
    store: &mut impl MemoryStore,
    message_id: &str,
    user_text: &str,
) -> Result<Option<uuid::Uuid>, String> {
    let Some(fact) = explicit_long_term_fact(user_text) else {
        return Ok(None);
    };
    let content = json!({
        "kind": "explicit-memory",
        "sourceMessageId": bounded_memory_text(message_id, 160),
        "text": fact,
    })
    .to_string();
    store
        .write(
            &runtime_memory_caller(),
            MemoryWriteRequest {
                scope: MemoryScope::UserProfile,
                content,
                content_type: MemoryContentType::ApplicationJson,
                sensitive: true,
                source: "runtime-v3-explicit-memory".to_owned(),
            },
        )
        .map(|outcome| Some(outcome.record_id))
        .map_err(|error| format!("write explicit long-term memory failed: {error}"))
}

fn update_relationship_memory(
    store: &mut impl MemoryStore,
    companion_id: &str,
    message_id: &str,
    user_text: &str,
) -> Result<(uuid::Uuid, u64), String> {
    let scope = MemoryScope::Companion(companion_id.to_owned());
    let listed = store
        .list(
            &runtime_memory_caller(),
            MemoryListRequest {
                scope: scope.clone(),
                after: None,
                limit: 256,
            },
        )
        .map_err(|error| format!("list relationship memory failed: {error}"))?;

    let mut previous_turn_count = 0_u64;
    let mut old_relationship_ids = Vec::new();
    let mut learned_preferences: Vec<serde_json::Value> = Vec::new();
    for record in listed.records {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&record.content) else {
            continue;
        };
        if value.get("kind").and_then(serde_json::Value::as_str) != Some("relationship-state") {
            continue;
        }
        previous_turn_count = previous_turn_count.max(
            value
                .get("completedTurnCount")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
        );
        if let Some(items) = value
            .get("learnedPreferences")
            .and_then(serde_json::Value::as_array)
        {
            for item in items.iter().take(16) {
                if item
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .is_some()
                {
                    learned_preferences.push(item.clone());
                }
            }
        }
        old_relationship_ids.push(record.id);
    }

    let completed_turn_count = previous_turn_count.saturating_add(1);
    if let Some(fact) = explicit_long_term_fact(user_text) {
        let lower = fact.to_lowercase();
        let preference_like = [
            "ชอบ",
            "ไม่ชอบ",
            "โปรด",
            "prefer",
            "preferred",
            "favorite",
            "favourite",
            "like ",
            "dislike",
        ]
        .iter()
        .any(|term| lower.contains(term));
        if preference_like {
            let duplicate = learned_preferences.iter().any(|item| {
                item.get("text").and_then(serde_json::Value::as_str) == Some(fact.as_str())
            });
            if !duplicate {
                learned_preferences.push(json!({
                    "text": bounded_memory_text(&fact, 600),
                    "sourceMessageId": bounded_memory_text(message_id, 160),
                    "provenance": "explicit-user-memory-command",
                }));
                if learned_preferences.len() > 16 {
                    let drain = learned_preferences.len() - 16;
                    learned_preferences.drain(0..drain);
                }
            }
        }
    }

    let familiarity_score =
        ((completed_turn_count.min(50) as f64) / 50.0 * 1000.0).round() / 1000.0;
    let milestone_thresholds = [1_u64, 10, 25, 50, 100, 250, 500];
    let milestones: Vec<_> = milestone_thresholds
        .iter()
        .copied()
        .filter(|threshold| completed_turn_count >= *threshold)
        .map(|threshold| {
            json!({
                "id": format!("completed-turns-{threshold}"),
                "atTurn": threshold,
                "provenance": "completed-turn-count-v1",
            })
        })
        .collect();
    let content = json!({
        "kind": "relationship-state",
        "schemaVersion": 2,
        "completedTurnCount": completed_turn_count,
        "lastInteractionAt": Utc::now().to_rfc3339(),
        "familiarity": {
            "score": familiarity_score,
            "provenance": "completed-turn-count-v1",
            "fullScaleTurns": 50,
        },
        "trust": {
            "score": serde_json::Value::Null,
            "provenance": "not-inferred",
        },
        "sharedHistoryMilestones": milestones,
        "learnedPreferences": learned_preferences,
    })
    .to_string();
    let sensitive = serde_json::from_str::<serde_json::Value>(&content)
        .ok()
        .and_then(|value| {
            value
                .get("learnedPreferences")
                .and_then(serde_json::Value::as_array)
                .map(|items| !items.is_empty())
        })
        .unwrap_or(false);
    let outcome = store
        .write(
            &runtime_memory_caller(),
            MemoryWriteRequest {
                scope,
                content,
                content_type: MemoryContentType::ApplicationJson,
                sensitive,
                source: "runtime-v3-relationship-v2".to_owned(),
            },
        )
        .map_err(|error| format!("write relationship memory failed: {error}"))?;

    if !old_relationship_ids.is_empty() {
        for result in store.delete(&runtime_memory_caller(), &old_relationship_ids) {
            result.map_err(|error| format!("cleanup stale relationship memory failed: {error}"))?;
        }
    }
    Ok((outcome.record_id, completed_turn_count))
}

fn relevant_memory_queries(query: &str) -> Vec<String> {
    let mut cleaned = query.trim().to_owned();
    if cleaned.is_empty() {
        return Vec::new();
    }

    for thai_question in [
        "อะไรบ้าง",
        "อะไร",
        "ที่ไหน",
        "เมื่อไหร่",
        "เมื่อไร",
        "ใคร",
        "ทำไม",
        "ยังไง",
        "อย่างไร",
        "หรือไม่",
        "ไหม",
    ] {
        cleaned = cleaned.replace(thai_question, " ");
    }
    cleaned = cleaned
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || ch.is_whitespace() || matches!(ch, '_' | '-' | '.') {
                ch
            } else {
                ' '
            }
        })
        .collect::<String>();

    let english_stop_words = [
        "what", "which", "where", "when", "who", "why", "how", "is", "are", "was", "were", "do",
        "does", "did", "can", "could", "would", "should", "please", "tell", "me",
    ];
    let normalized_tokens = cleaned
        .split_whitespace()
        .filter(|token| {
            let lower = token.to_ascii_lowercase();
            !english_stop_words.contains(&lower.as_str())
        })
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let normalized = bounded_memory_text(&normalized_tokens.join(" "), 600);
    if normalized.is_empty() {
        return Vec::new();
    }

    let mut queries = vec![normalized.clone()];
    for token in normalized.split_whitespace() {
        if token.chars().count() < 3 {
            continue;
        }
        if !queries
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(token))
        {
            queries.push(token.to_owned());
        }
        if queries.len() >= 5 {
            break;
        }
    }
    queries
}

fn runtime_memory_relevant_response(
    env: &Envelope,
    memory_store: &mut Option<SqliteStore>,
) -> Option<Envelope> {
    if env.event_type != "ocp.runtime.memory-relevant-requested" {
        return None;
    }
    let request_id = env
        .data
        .get("requestId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim();
    let raw_companion_id = env
        .data
        .get("companionId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("default");
    let companion_id = match normalized_runtime_memory_companion_id(raw_companion_id) {
        Ok(value) => value,
        Err(error) => {
            let response_data = json!({
                "requestId": request_id,
                "companionId": raw_companion_id,
                "ok": false,
                "error": error,
                "excerpts": [],
            });
            return Envelope::new("ocp.runtime.memory-relevant", "kernel", response_data)
                .ok()
                .map(|reply| reply.with_correlation(env.id));
        }
    };
    let query = bounded_memory_text(
        env.data
            .get("query")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default(),
        1200,
    );
    let max_excerpts = env
        .data
        .get("maxExcerpts")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(6)
        .clamp(1, 8) as usize;
    let queries = relevant_memory_queries(&query);
    if queries.is_empty() {
        let response_data = json!({
            "requestId": request_id,
            "companionId": companion_id,
            "ok": true,
            "query": "",
            "excerpts": [],
            "truncated": false,
        });
        return Envelope::new("ocp.runtime.memory-relevant", "kernel", response_data)
            .ok()
            .map(|reply| reply.with_correlation(env.id));
    }

    let response_data = match ensure_runtime_memory_store(memory_store) {
        Ok(store) => {
            let mut seen = HashSet::new();
            let mut excerpts = Vec::new();
            let mut truncated = false;
            for recall_query in &queries {
                let recalled = match store.recall(
                    &runtime_memory_caller(),
                    MemoryRecallRequest {
                        query: recall_query.clone(),
                        scopes: vec![
                            MemoryScope::UserProfile,
                            MemoryScope::Companion(companion_id.clone()),
                        ],
                        budget: MemoryRecallBudget {
                            max_excerpts,
                            max_chars: 12_000,
                        },
                    },
                ) {
                    Ok(value) => value,
                    Err(error) => {
                        return Envelope::new(
                            "ocp.runtime.memory-relevant",
                            "kernel",
                            json!({
                                "requestId": request_id,
                                "companionId": companion_id,
                                "ok": false,
                                "error": format!("relevant memory recall failed: {error}"),
                                "excerpts": [],
                            }),
                        )
                        .ok()
                        .map(|reply| reply.with_correlation(env.id));
                    }
                };
                truncated |= recalled.truncated;
                for excerpt in recalled.excerpts {
                    if !seen.insert(excerpt.record_id) {
                        continue;
                    }
                    excerpts.push(json!({
                        "recordId": excerpt.record_id,
                        "scope": excerpt.scope.as_wire_string(),
                        "excerpt": bounded_memory_content_for_transport(&excerpt.excerpt),
                        "sensitive": excerpt.sensitive,
                        "score": excerpt.score,
                    }));
                    if excerpts.len() >= max_excerpts {
                        truncated = true;
                        break;
                    }
                }
                if excerpts.len() >= max_excerpts {
                    break;
                }
            }
            json!({
                "requestId": request_id,
                "companionId": companion_id,
                "ok": true,
                "query": queries[0],
                "excerpts": excerpts,
                "truncated": truncated,
            })
        }
        Err(error) => json!({
            "requestId": request_id,
            "companionId": companion_id,
            "ok": false,
            "error": error,
            "excerpts": [],
        }),
    };

    Envelope::new("ocp.runtime.memory-relevant", "kernel", response_data)
        .ok()
        .map(|reply| reply.with_correlation(env.id))
}

fn runtime_memory_recent_response(
    env: &Envelope,
    memory_store: &mut Option<SqliteStore>,
) -> Option<Envelope> {
    if env.event_type != "ocp.runtime.memory-recent-requested" {
        return None;
    }
    let request_id = env
        .data
        .get("requestId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim();
    let raw_companion_id = env
        .data
        .get("companionId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("default");
    let limit = env
        .data
        .get("limit")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(8)
        .clamp(1, 12) as usize;
    let companion_id = match normalized_runtime_memory_companion_id(raw_companion_id) {
        Ok(value) => value,
        Err(error) => {
            let response_data = json!({
                "requestId": request_id,
                "companionId": raw_companion_id,
                "ok": false,
                "error": error,
                "records": [],
            });
            return Envelope::new("ocp.runtime.memory-recent", "kernel", response_data)
                .ok()
                .map(|reply| reply.with_correlation(env.id));
        }
    };
    let scope = MemoryScope::Companion(companion_id.clone());

    let response_data = match ensure_runtime_memory_store(memory_store).and_then(|store| {
        let companion_records = store
            .list(
                &runtime_memory_caller(),
                MemoryListRequest {
                    scope: scope.clone(),
                    after: None,
                    limit: 256,
                },
            )
            .map_err(|error| format!("list recent companion memory failed: {error}"))?;
        let user_profile_records = store
            .list(
                &runtime_memory_caller(),
                MemoryListRequest {
                    scope: MemoryScope::UserProfile,
                    after: None,
                    limit: 256,
                },
            )
            .map_err(|error| format!("list long-term user memory failed: {error}"))?;
        Ok((companion_records, user_profile_records))
    }) {
        Ok((companion_listed, user_profile_listed)) => {
            let mut recent = companion_listed.records;
            if recent.len() > limit {
                recent.drain(0..recent.len() - limit);
            }
            let long_term_limit = limit.min(8);
            let mut long_term = user_profile_listed.records;
            if long_term.len() > long_term_limit {
                long_term.drain(0..long_term.len() - long_term_limit);
            }
            let records = long_term
                .into_iter()
                .chain(recent)
                .map(|record| {
                    json!({
                        "recordId": record.id,
                        "scope": record.scope.as_wire_string(),
                        "content": bounded_memory_content_for_transport(&record.content),
                        "createdAt": record.created_at,
                    })
                })
                .collect::<Vec<_>>();
            json!({
                "requestId": request_id,
                "companionId": companion_id,
                "ok": true,
                "records": records,
            })
        }
        Err(error) => json!({
            "requestId": request_id,
            "companionId": companion_id,
            "ok": false,
            "error": error,
            "records": [],
        }),
    };

    Envelope::new("ocp.runtime.memory-recent", "kernel", response_data)
        .ok()
        .map(|reply| reply.with_correlation(env.id))
}

fn runtime_memory_turn_write_response(
    env: &Envelope,
    memory_store: &mut Option<SqliteStore>,
) -> Option<Envelope> {
    if env.event_type != "ocp.runtime.memory-turn-write" {
        return None;
    }
    let message_id = env
        .data
        .get("messageId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim();
    let raw_companion_id = env
        .data
        .get("companionId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("default");
    let companion_id = match normalized_runtime_memory_companion_id(raw_companion_id) {
        Ok(value) => value,
        Err(error) => {
            let response_data = json!({
                "messageId": message_id,
                "companionId": raw_companion_id,
                "ok": false,
                "error": error,
            });
            return Envelope::new("ocp.runtime.memory-turn-written", "kernel", response_data)
                .ok()
                .map(|reply| reply.with_correlation(env.id));
        }
    };
    let user_text = bounded_memory_text(
        env.data
            .get("userText")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default(),
        2400,
    );
    let assistant_text = bounded_memory_text(
        env.data
            .get("assistantText")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default(),
        4000,
    );
    let scope = MemoryScope::Companion(companion_id.clone());

    let write_result = if message_id.is_empty() || user_text.is_empty() || assistant_text.is_empty()
    {
        Err("memory turn is missing message id, user text, or assistant text".to_owned())
    } else {
        let content = json!({
            "kind": "conversation-turn",
            "messageId": message_id,
            "user": &user_text,
            "assistant": &assistant_text,
        })
        .to_string();
        ensure_runtime_memory_store(memory_store).and_then(|store| {
            store
                .write(
                    &runtime_memory_caller(),
                    MemoryWriteRequest {
                        scope,
                        content,
                        content_type: MemoryContentType::ApplicationJson,
                        sensitive: false,
                        source: "runtime-v3-chat".to_owned(),
                    },
                )
                .map_err(|error| format!("write memory turn failed: {error}"))
        })
    };

    let response_data = match write_result {
        Ok(outcome) => {
            let mut derived_warnings = Vec::new();
            let mut long_term_record_id = None;
            let mut relationship_record_id = None;
            let mut relationship_turn_count = None;
            match ensure_runtime_memory_store(memory_store) {
                Ok(store) => {
                    match write_explicit_long_term_memory(store, message_id, &user_text) {
                        Ok(record_id) => long_term_record_id = record_id,
                        Err(error) => derived_warnings.push(error),
                    }
                    match update_relationship_memory(store, &companion_id, message_id, &user_text) {
                        Ok((record_id, turn_count)) => {
                            relationship_record_id = Some(record_id);
                            relationship_turn_count = Some(turn_count);
                        }
                        Err(error) => derived_warnings.push(error),
                    }
                }
                Err(error) => derived_warnings.push(error),
            }
            json!({
                "messageId": message_id,
                "companionId": companion_id,
                "ok": true,
                "recordId": outcome.record_id,
                "longTermRecordId": long_term_record_id,
                "relationshipRecordId": relationship_record_id,
                "relationshipTurnCount": relationship_turn_count,
                "derivedWarnings": derived_warnings,
            })
        }
        Err(error) => json!({
            "messageId": message_id,
            "companionId": companion_id,
            "ok": false,
            "error": error,
        }),
    };
    Envelope::new("ocp.runtime.memory-turn-written", "kernel", response_data)
        .ok()
        .map(|reply| reply.with_correlation(env.id))
}

/// The shared character dir the runtime renders from (`OCP_CHARACTER_DIR`, else
/// `<temp>/ocp-character`) — the kernel extracts a package's assets here, the
/// runtime reads them (co-located, same pattern as the audio dir).
fn character_dir() -> std::path::PathBuf {
    std::env::var_os("OCP_CHARACTER_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("ocp-character"))
}

/// DEMO trust anchor: `pack_character` signs the sample `aiko.ocp` with a fixed
/// dev seed. **Real trust comes from the registry/keystore (I8D)**; this lets the
/// demo verify its own signed package end to end.
fn demo_trust() -> TrustStore {
    let mut trust = TrustStore::new();
    trust.add_key(
        "ed25519:demo-1",
        ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]).verifying_key(),
    );
    trust
}

fn read_zip_asset(
    archive: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>,
    name: &str,
) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut f = archive
        .by_name(name)
        .map_err(|e| format!("asset {name}: {e}"))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)
        .map_err(|e| format!("read {name}: {e}"))?;
    Ok(buf)
}

/// Load + verify a signed `.ocp` (package-loader: archive/digest/Ed25519),
/// validate its `character/1` or `character/2` interior, and
/// extract its assets into `char_dir` so the runtime renders it. The entry lands
/// at `<char_dir>/character.json` (the runtime's fixed entry name); every other
/// asset keeps its in-package path (`<char_dir>/assets/...`, matching the entry's
/// asset references). Returns the resolved character contract.
fn extract_character_package(
    ocp_bytes: &[u8],
    char_dir: &std::path::Path,
) -> Result<ResolvedCharacter, String> {
    let pkg = load_package(ocp_bytes, &demo_trust()).map_err(|e| format!("load: {e}"))?;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(ocp_bytes))
        .map_err(|e| format!("archive: {e}"))?;

    let entry_bytes = read_zip_asset(&mut archive, &pkg.manifest.entry)?;
    let declared: Vec<&str> = pkg
        .manifest
        .assets
        .iter()
        .map(|a| a.path.as_str())
        .collect();
    let resolved = parse_and_resolve(&entry_bytes, &declared).map_err(|e| format!("entry: {e}"))?;

    std::fs::create_dir_all(char_dir.join("assets")).map_err(|e| format!("mkdir: {e}"))?;
    std::fs::write(char_dir.join("character.json"), &entry_bytes)
        .map_err(|e| format!("write entry: {e}"))?;
    for asset in &pkg.manifest.assets {
        if asset.path == pkg.manifest.entry {
            continue;
        }
        let data = read_zip_asset(&mut archive, &asset.path)?;
        let output_path = char_dir.join(&asset.path);
        if let Some(parent) = output_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        }
        std::fs::write(&output_path, data).map_err(|e| format!("write {}: {e}", asset.path))?;
    }
    Ok(resolved)
}

/// Startup wrapper: if `OCP_CHARACTER_PACKAGE` points at a `.ocp`, extract it so
/// the runtime renders it. Any failure is logged and non-fatal — the runtime
/// falls back to its placeholder character.
fn load_character_package() -> Option<ResolvedCharacter> {
    let path = std::env::var_os("OCP_CHARACTER_PACKAGE")?;
    match std::fs::read(&path) {
        Ok(bytes) => match extract_character_package(&bytes, &character_dir()) {
            Ok(character) => {
                println!(
                    "[kernel] character package `{}` ({}) verified + extracted to {}",
                    character.name,
                    character.source_schema,
                    character_dir().display()
                );
                Some(character)
            }
            Err(e) => {
                eprintln!("[kernel] character package rejected: {e} (runtime uses placeholder)");
                None
            }
        },
        Err(e) => {
            eprintln!("[kernel] cannot read OCP_CHARACTER_PACKAGE: {e}");
            None
        }
    }
}

/// Resolve the Gemini API key (SEC-030): the `GEMINI_API_KEY` env var wins (the
/// spike path), else the OS keystore entry `gemini-cloud`. `None` = no cloud
/// voice, OS voice only.
fn gemini_key() -> Option<String> {
    match std::env::var("GEMINI_API_KEY") {
        Ok(k) if !k.is_empty() => Some(k),
        _ => OsKeystoreCredentialStore::new("ocp-ai-provider").get("gemini-cloud"),
    }
}

/// The one live subscribe connection (kernel → runtime). A new subscribe
/// handshake replaces the previous one — deterministic across runtime
/// restarts, no guessing from connect order.
type Presentation = Arc<Mutex<Option<Connection>>>;

const RUNTIME_ASR_MAX_PCM_BYTES: usize = 64 * 1024;

fn runtime_asr_session_id(env: &Envelope) -> Option<String> {
    let value = env
        .data
        .get("sessionId")
        .and_then(serde_json::Value::as_str)?
        .trim();
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return None;
    }
    Some(value.to_owned())
}

fn runtime_asr_language_codes(env: &Envelope) -> Vec<String> {
    env.data
        .get("languageCodes")
        .and_then(serde_json::Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty() && value.len() <= 32)
                .take(4)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn runtime_asr_event_envelope(
    session_id: &str,
    correlation_id: Uuid,
    event: &GeminiAsrEvent,
) -> Option<Envelope> {
    let (event_type, data) = match event {
        GeminiAsrEvent::Ready => (
            "ocp.voice.asr-ready",
            json!({
                "sessionId": session_id,
                "providerId": "gemini-live",
                "modelId": LIVE_TRANSCRIBE_MODEL,
                "sampleRate": LIVE_TRANSCRIBE_SAMPLE_RATE,
            }),
        ),
        GeminiAsrEvent::Interim(text) => (
            "ocp.voice.asr-interim",
            json!({"sessionId": session_id, "text": text}),
        ),
        GeminiAsrEvent::Final(text) => (
            "ocp.voice.asr-final",
            json!({"sessionId": session_id, "text": text}),
        ),
        GeminiAsrEvent::TurnComplete => (
            "ocp.voice.asr-turn-complete",
            json!({"sessionId": session_id}),
        ),
        GeminiAsrEvent::Interrupted => (
            "ocp.voice.asr-interrupted",
            json!({"sessionId": session_id}),
        ),
        GeminiAsrEvent::Error(reason) => (
            "ocp.voice.asr-error",
            json!({"sessionId": session_id, "reasonCode": reason}),
        ),
        GeminiAsrEvent::Closed => ("ocp.voice.asr-closed", json!({"sessionId": session_id})),
    };
    Envelope::new(event_type, "kernel", data)
        .ok()
        .map(|envelope| envelope.with_correlation(correlation_id))
}

fn push_runtime_asr_error(
    presentation: &Presentation,
    session_id: &str,
    correlation_id: Uuid,
    reason_code: &'static str,
) {
    if let Ok(envelope) = Envelope::new(
        "ocp.voice.asr-error",
        "kernel",
        json!({"sessionId": session_id, "reasonCode": reason_code}),
    ) {
        push(presentation, &envelope.with_correlation(correlation_id));
    }
}

fn start_runtime_asr(
    env: &Envelope,
    presentation: &Presentation,
) -> Option<(String, GeminiLiveAsrControl)> {
    const READY_TIMEOUT: Duration = Duration::from_secs(6);

    let Some(session_id) = runtime_asr_session_id(env) else {
        push_runtime_asr_error(presentation, "invalid", env.id, "invalid-session-id");
        return None;
    };
    let Some(api_key) = gemini_key() else {
        push_runtime_asr_error(
            presentation,
            &session_id,
            env.id,
            "provider-credential-required",
        );
        return None;
    };
    let language_codes = runtime_asr_language_codes(env);
    println!(
        "[kernel][asr] start session={} languages={:?}",
        session_id, language_codes
    );
    let Ok((control, events)) = start_live_asr(api_key, language_codes) else {
        push_runtime_asr_error(presentation, &session_id, env.id, "asr-start-failed");
        return None;
    };

    // Do not let Runtime stream microphone audio into a provider session whose
    // websocket setup is still unresolved. In physical ARM64 testing the async
    // pump could accept an ASR start, let Runtime finish the whole utterance,
    // and never surface Ready/Final before the UI timeout. Hold this command
    // handler until setupComplete (normally ~0.6 s), while subsequent PCM
    // envelopes remain buffered on the local IPC connection.
    let ready_started = Instant::now();
    let mut ready = false;
    while ready_started.elapsed() < READY_TIMEOUT {
        match events.try_recv() {
            Some(GeminiAsrEvent::Ready) => {
                if let Some(envelope) =
                    runtime_asr_event_envelope(&session_id, env.id, &GeminiAsrEvent::Ready)
                {
                    push(presentation, &envelope);
                }
                println!(
                    "[kernel][asr] ready session={} wait_ms={}",
                    session_id,
                    ready_started.elapsed().as_millis()
                );
                ready = true;
                break;
            }
            Some(GeminiAsrEvent::Error(reason)) => {
                println!(
                    "[kernel][asr] setup-error session={} reason={}",
                    session_id, reason
                );
                if let Some(envelope) =
                    runtime_asr_event_envelope(&session_id, env.id, &GeminiAsrEvent::Error(reason))
                {
                    push(presentation, &envelope);
                }
                let _ = control.close();
                return None;
            }
            Some(GeminiAsrEvent::Closed) => {
                println!("[kernel][asr] setup-closed session={}", session_id);
                push_runtime_asr_error(
                    presentation,
                    &session_id,
                    env.id,
                    "asr-closed-before-ready",
                );
                let _ = control.close();
                return None;
            }
            Some(other) => {
                // Setup should only emit Ready/Error/Closed. Preserve any
                // unexpected event for diagnostics rather than silently hiding it.
                if let Some(envelope) = runtime_asr_event_envelope(&session_id, env.id, &other) {
                    push(presentation, &envelope);
                }
            }
            None => thread::sleep(Duration::from_millis(10)),
        }
    }
    if !ready {
        println!(
            "[kernel][asr] ready-timeout session={} timeout_ms={}",
            session_id,
            READY_TIMEOUT.as_millis()
        );
        let _ = control.close();
        push_runtime_asr_error(presentation, &session_id, env.id, "asr-ready-timeout");
        return None;
    }

    if !control.activity_start() {
        let _ = control.close();
        push_runtime_asr_error(
            presentation,
            &session_id,
            env.id,
            "asr-activity-start-failed",
        );
        return None;
    }

    let pump_control = control.clone();
    let pump_presentation = Arc::clone(presentation);
    let pump_session_id = session_id.clone();
    let correlation_id = env.id;
    let spawn = thread::Builder::new()
        .name("ocp-runtime-asr-events".to_owned())
        .spawn(move || {
            while let Some(event) = events.recv() {
                let terminal = matches!(
                    event,
                    GeminiAsrEvent::Final(_)
                        | GeminiAsrEvent::TurnComplete
                        | GeminiAsrEvent::Error(_)
                        | GeminiAsrEvent::Closed
                );
                let event_name = match &event {
                    GeminiAsrEvent::Ready => "ready",
                    GeminiAsrEvent::Interim(_) => "interim",
                    GeminiAsrEvent::Final(_) => "final",
                    GeminiAsrEvent::TurnComplete => "turn-complete",
                    GeminiAsrEvent::Interrupted => "interrupted",
                    GeminiAsrEvent::Error(_) => "error",
                    GeminiAsrEvent::Closed => "closed",
                };
                println!(
                    "[kernel][asr] event session={} kind={}",
                    pump_session_id, event_name
                );
                if let Some(envelope) =
                    runtime_asr_event_envelope(&pump_session_id, correlation_id, &event)
                {
                    push(&pump_presentation, &envelope);
                }
                if terminal {
                    let _ = pump_control.close();
                    break;
                }
            }
            events.join();
        });
    if spawn.is_err() {
        let _ = control.close();
        push_runtime_asr_error(presentation, &session_id, env.id, "asr-pump-start-failed");
        return None;
    }

    Some((session_id, control))
}

/// A failed ASR start has already produced its authoritative error. Audio/end
/// events from that same session must not emit misleading invalid-frame errors.
fn is_failed_asr_followup(env: &Envelope, failed_session: Option<&str>) -> bool {
    failed_session.is_some_and(|id| runtime_asr_session_id(env).as_deref() == Some(id))
}

fn runtime_asr_audio(env: &Envelope, active: &Option<(String, GeminiLiveAsrControl)>) -> bool {
    let Some(session_id) = runtime_asr_session_id(env) else {
        return false;
    };
    let Some((active_id, control)) = active else {
        return false;
    };
    if active_id != &session_id
        || env
            .data
            .get("sampleRate")
            .and_then(serde_json::Value::as_u64)
            != Some(u64::from(LIVE_TRANSCRIBE_SAMPLE_RATE))
    {
        return false;
    }
    let Some(encoded) = env
        .data
        .get("pcmBase64")
        .and_then(serde_json::Value::as_str)
    else {
        return false;
    };
    let Ok(pcm) = base64::engine::general_purpose::STANDARD.decode(encoded) else {
        return false;
    };
    if pcm.is_empty() || pcm.len() > RUNTIME_ASR_MAX_PCM_BYTES || pcm.len() % 2 != 0 {
        return false;
    }
    control.send_pcm16(pcm)
}

fn runtime_asr_end(env: &Envelope, active: &Option<(String, GeminiLiveAsrControl)>) -> bool {
    let Some(session_id) = runtime_asr_session_id(env) else {
        return false;
    };
    let Some((active_id, control)) = active else {
        return false;
    };
    active_id == &session_id && control.activity_end()
}

const RUNTIME_LIVE_VOICE_MAX_PCM_BYTES: usize = 64 * 1024;
const RUNTIME_LIVE_VOICE_AUDIO_EVENT_BYTES: usize = 32 * 1024;

#[derive(Clone)]
enum RuntimeLiveVoiceControl {
    Gemini(GeminiLiveVoiceControl),
    OpenAi(OpenAiRealtimeVoiceControl),
}

impl RuntimeLiveVoiceControl {
    fn activity_start(&self) -> bool {
        match self {
            Self::Gemini(control) => control.activity_start(),
            Self::OpenAi(control) => control.activity_start(),
        }
    }

    fn send_pcm16(&self, pcm: Vec<u8>) -> bool {
        match self {
            Self::Gemini(control) => control.send_pcm16(pcm),
            Self::OpenAi(control) => control.send_pcm16(pcm),
        }
    }

    fn activity_end(&self) -> bool {
        match self {
            Self::Gemini(control) => control.activity_end(),
            Self::OpenAi(control) => control.activity_end(),
        }
    }

    fn close(&self) -> bool {
        match self {
            Self::Gemini(control) => control.close(),
            Self::OpenAi(control) => control.close(),
        }
    }
}

fn runtime_live_voice_provider_id(env: &Envelope) -> &str {
    match env
        .data
        .get("providerId")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
    {
        Some("openai-realtime") => "openai-realtime",
        _ => "gemini-live",
    }
}

fn runtime_live_voice_instruction(env: &Envelope) -> String {
    env.data
        .get("systemInstruction")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .chars()
        .take(2400)
        .collect()
}

fn runtime_live_voice_event_envelopes(
    session_id: &str,
    correlation_id: Uuid,
    event: &GeminiLiveVoiceEvent,
) -> Vec<Envelope> {
    let mut out = Vec::new();
    let mut push_one = |event_type: &str, data: serde_json::Value| {
        if let Ok(envelope) = Envelope::new(event_type, "kernel", data) {
            out.push(envelope.with_correlation(correlation_id));
        }
    };
    match event {
        GeminiLiveVoiceEvent::Ready => push_one(
            "ocp.voice.live-ready",
            json!({
                "sessionId": session_id,
                "modelId": LIVE_VOICE_MODEL,
                "inputSampleRate": LIVE_VOICE_INPUT_RATE,
                "outputSampleRate": LIVE_VOICE_OUTPUT_RATE,
            }),
        ),
        GeminiLiveVoiceEvent::InputTranscript(text) => push_one(
            "ocp.voice.live-input-transcript",
            json!({"sessionId": session_id, "text": text}),
        ),
        GeminiLiveVoiceEvent::OutputTranscript(text) => push_one(
            "ocp.voice.live-output-transcript",
            json!({"sessionId": session_id, "text": text}),
        ),
        GeminiLiveVoiceEvent::Audio(audio) => {
            for chunk in audio.chunks(RUNTIME_LIVE_VOICE_AUDIO_EVENT_BYTES) {
                push_one(
                    "ocp.voice.live-audio-chunk",
                    json!({
                        "sessionId": session_id,
                        "audioBase64": base64::engine::general_purpose::STANDARD.encode(chunk),
                        "sampleRate": LIVE_VOICE_OUTPUT_RATE,
                    }),
                );
            }
        }
        GeminiLiveVoiceEvent::TurnComplete => push_one(
            "ocp.voice.live-turn-complete",
            json!({"sessionId": session_id}),
        ),
        GeminiLiveVoiceEvent::Interrupted => push_one(
            "ocp.voice.live-interrupted",
            json!({"sessionId": session_id}),
        ),
        GeminiLiveVoiceEvent::Error(reason) => push_one(
            "ocp.voice.live-error",
            json!({"sessionId": session_id, "reasonCode": reason}),
        ),
        GeminiLiveVoiceEvent::Closed => {
            push_one("ocp.voice.live-closed", json!({"sessionId": session_id}))
        }
    }
    out
}

fn runtime_openai_live_voice_event_envelopes(
    session_id: &str,
    correlation_id: Uuid,
    event: &OpenAiRealtimeVoiceEvent,
) -> Vec<Envelope> {
    let mut out = Vec::new();
    let mut push_one = |event_type: &str, data: serde_json::Value| {
        if let Ok(envelope) = Envelope::new(event_type, "kernel", data) {
            out.push(envelope.with_correlation(correlation_id));
        }
    };
    match event {
        OpenAiRealtimeVoiceEvent::Ready => push_one(
            "ocp.voice.live-ready",
            json!({
                "sessionId": session_id,
                "modelId": OPENAI_REALTIME_MODEL,
                "inputSampleRate": OPENAI_REALTIME_INPUT_RATE,
                "outputSampleRate": OPENAI_REALTIME_OUTPUT_RATE,
            }),
        ),
        OpenAiRealtimeVoiceEvent::InputTranscript(text) => push_one(
            "ocp.voice.live-input-transcript",
            json!({"sessionId": session_id, "text": text}),
        ),
        OpenAiRealtimeVoiceEvent::OutputTranscript(text) => push_one(
            "ocp.voice.live-output-transcript",
            json!({"sessionId": session_id, "text": text}),
        ),
        OpenAiRealtimeVoiceEvent::Audio(audio) => {
            for chunk in audio.chunks(RUNTIME_LIVE_VOICE_AUDIO_EVENT_BYTES) {
                push_one(
                    "ocp.voice.live-audio-chunk",
                    json!({
                        "sessionId": session_id,
                        "audioBase64": base64::engine::general_purpose::STANDARD.encode(chunk),
                        "sampleRate": OPENAI_REALTIME_OUTPUT_RATE,
                    }),
                );
            }
        }
        OpenAiRealtimeVoiceEvent::TurnComplete => push_one(
            "ocp.voice.live-turn-complete",
            json!({"sessionId": session_id}),
        ),
        OpenAiRealtimeVoiceEvent::Interrupted => push_one(
            "ocp.voice.live-interrupted",
            json!({"sessionId": session_id}),
        ),
        OpenAiRealtimeVoiceEvent::Error(reason) => push_one(
            "ocp.voice.live-error",
            json!({"sessionId": session_id, "reasonCode": reason}),
        ),
        OpenAiRealtimeVoiceEvent::Closed => {
            push_one("ocp.voice.live-closed", json!({"sessionId": session_id}))
        }
    }
    out
}

fn push_runtime_live_voice_error(
    presentation: &Presentation,
    session_id: &str,
    correlation_id: Uuid,
    reason_code: &'static str,
) {
    if let Ok(envelope) = Envelope::new(
        "ocp.voice.live-error",
        "kernel",
        json!({"sessionId": session_id, "reasonCode": reason_code}),
    ) {
        push(presentation, &envelope.with_correlation(correlation_id));
    }
}

fn start_runtime_live_voice(
    env: &Envelope,
    presentation: &Presentation,
) -> Option<(String, RuntimeLiveVoiceControl)> {
    let Some(session_id) = runtime_asr_session_id(env) else {
        push_runtime_live_voice_error(presentation, "invalid", env.id, "invalid-live-session-id");
        return None;
    };
    let instruction = runtime_live_voice_instruction(env);
    let provider_id = runtime_live_voice_provider_id(env);
    // Only documented, bounded locale hints are passed to the Gemini session.
    // An absent hint preserves the provider's original auto-detect behavior.
    let input_language_code = env
        .data
        .get("inputLanguageCode")
        .and_then(serde_json::Value::as_str)
        .filter(|locale| matches!(*locale, "th-TH" | "en-US"))
        .unwrap_or("");
    let correlation_id = env.id;

    if provider_id == "openai-realtime" {
        let credential = std::env::var("OPENAI_REALTIME_API_KEY")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| OsKeystoreCredentialStore::new("ocp-ai-provider").get("openai-realtime"));
        let Some(api_key) = credential else {
            push_runtime_live_voice_error(
                presentation,
                &session_id,
                env.id,
                "provider-credential-required",
            );
            return None;
        };
        let Ok((control, events)) = start_openai_realtime_voice(api_key, instruction) else {
            push_runtime_live_voice_error(
                presentation,
                &session_id,
                env.id,
                "live-voice-start-failed",
            );
            return None;
        };
        let pump_presentation = Arc::clone(presentation);
        let pump_session_id = session_id.clone();
        let spawn = thread::Builder::new()
            .name("ocp-runtime-openai-realtime-events".to_owned())
            .spawn(move || {
                while let Some(event) = events.recv() {
                    let terminal = matches!(
                        event,
                        OpenAiRealtimeVoiceEvent::Error(_) | OpenAiRealtimeVoiceEvent::Closed
                    );
                    for envelope in runtime_openai_live_voice_event_envelopes(
                        &pump_session_id,
                        correlation_id,
                        &event,
                    ) {
                        push(&pump_presentation, &envelope);
                    }
                    if terminal {
                        break;
                    }
                }
                events.join();
            });
        if spawn.is_err() {
            let _ = control.close();
            push_runtime_live_voice_error(
                presentation,
                &session_id,
                env.id,
                "live-voice-pump-start-failed",
            );
            return None;
        }
        return Some((session_id, RuntimeLiveVoiceControl::OpenAi(control)));
    }

    let Some(api_key) = gemini_key() else {
        push_runtime_live_voice_error(
            presentation,
            &session_id,
            env.id,
            "provider-credential-required",
        );
        return None;
    };
    let Ok((control, events)) = start_live_voice(api_key, instruction, input_language_code) else {
        push_runtime_live_voice_error(presentation, &session_id, env.id, "live-voice-start-failed");
        return None;
    };
    let pump_presentation = Arc::clone(presentation);
    let pump_session_id = session_id.clone();
    let spawn = thread::Builder::new()
        .name("ocp-runtime-live-voice-events".to_owned())
        .spawn(move || {
            while let Some(event) = events.recv() {
                let terminal = matches!(
                    event,
                    GeminiLiveVoiceEvent::Error(_) | GeminiLiveVoiceEvent::Closed
                );
                for envelope in
                    runtime_live_voice_event_envelopes(&pump_session_id, correlation_id, &event)
                {
                    push(&pump_presentation, &envelope);
                }
                if terminal {
                    break;
                }
            }
            events.join();
        });
    if spawn.is_err() {
        let _ = control.close();
        push_runtime_live_voice_error(
            presentation,
            &session_id,
            env.id,
            "live-voice-pump-start-failed",
        );
        return None;
    }
    Some((session_id, RuntimeLiveVoiceControl::Gemini(control)))
}

fn runtime_live_voice_audio(
    env: &Envelope,
    active: &Option<(String, RuntimeLiveVoiceControl)>,
) -> bool {
    let Some(session_id) = runtime_asr_session_id(env) else {
        return false;
    };
    let Some((active_id, control)) = active else {
        return false;
    };
    if active_id != &session_id
        || env
            .data
            .get("sampleRate")
            .and_then(serde_json::Value::as_u64)
            != Some(u64::from(LIVE_VOICE_INPUT_RATE))
    {
        return false;
    }
    let Some(encoded) = env
        .data
        .get("pcmBase64")
        .and_then(serde_json::Value::as_str)
    else {
        return false;
    };
    let Ok(pcm) = base64::engine::general_purpose::STANDARD.decode(encoded) else {
        return false;
    };
    if pcm.is_empty() || pcm.len() > RUNTIME_LIVE_VOICE_MAX_PCM_BYTES || pcm.len() % 2 != 0 {
        return false;
    }
    control.send_pcm16(pcm)
}

fn runtime_live_voice_activity(
    env: &Envelope,
    active: &Option<(String, RuntimeLiveVoiceControl)>,
    start: bool,
) -> bool {
    let Some(session_id) = runtime_asr_session_id(env) else {
        return false;
    };
    let Some((active_id, control)) = active else {
        return false;
    };
    if active_id != &session_id {
        return false;
    }
    if start {
        control.activity_start()
    } else {
        control.activity_end()
    }
}

/// One Behavior Engine per companion, created lazily on first delivery —
/// ADR-0013 §2's "many logical state machines multiplexed through one
/// engine loop", realized as one `DeterministicEngine` instance per actor.
struct EngineHandler {
    engines: HashMap<String, DeterministicEngine>,
}

impl EngineHandler {
    fn new() -> Self {
        Self {
            engines: HashMap::new(),
        }
    }
}

impl ActorHandler for EngineHandler {
    fn on_event(&mut self, companion_id: &str, event: &Envelope) -> Vec<Envelope> {
        self.engines
            .entry(companion_id.to_owned())
            .or_insert_with(|| DeterministicEngine::new(ocp_behavior_engine::demo_rules()))
            .handle(event)
            .into_iter()
            // The handler is the one place that knows which actor produced a
            // reaction — stamp it here so aiko's engine visibly animates
            // aiko, not the default sprite (see module doc, interpretive).
            .map(|reaction| stamp_companion(reaction, companion_id))
            .collect()
    }
}

/// Everything the event pipeline needs, shared across the accept/drain/
/// sampler/stdin threads. One mutex over the whole pipeline state keeps
/// ordering deterministic (single-threaded event model, ADR-0005/ADR-0013 §2
/// — the threads only exist for I/O, never for concurrent event processing).
struct Pipeline {
    manager: CompanionManager,
    handler: EngineHandler,
    activity: ActivityContextEngine,
    #[cfg(feature = "proactive-companion-v1")]
    proactive: KernelProactiveCompanion,
}

type SharedPipeline = Arc<Mutex<Pipeline>>;

/// Stamp a companion's reactions with its id when the payload lacks one
/// (interpretive, flagged in the module doc): without this, every engine
/// reaction renders on the default sprite regardless of which companion's
/// actor produced it.
fn stamp_companion(mut env: Envelope, companion_id: &str) -> Envelope {
    if let Some(obj) = env.data.as_object_mut() {
        obj.entry("companionId")
            .or_insert_with(|| json!(companion_id));
    }
    env
}

fn qa_foreground_diagnostic(value: &str) {
    if std::env::var_os("OCP_QA_FOREGROUND_DIAGNOSTIC").is_none() {
        return;
    }
    let Some(path) = std::env::var_os("OCP_QA_FOREGROUND_DIAGNOSTIC_PATH") else {
        return;
    };
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{value}");
    }
}

/// The integrated event pipeline: mirror lifecycle outcomes, interpret
/// telemetry into activity state, route targeted/subscribed deliveries, and
/// drive the staggered scheduler until quiet — pushing every emitted fact to
/// the runtime.
fn process_fact(env: &Envelope, presentation: &Presentation, pipeline: &SharedPipeline) {
    let mut p = pipeline.lock().expect("pipeline lock");

    #[cfg(feature = "proactive-companion-v1")]
    if env.event_type == PREFERENCES_EVENT_TYPE {
        match p.proactive.apply_runtime_preferences(env) {
            Ok(()) => println!("[kernel] proactive preferences updated from authenticated Runtime"),
            Err(error) => eprintln!("[kernel] proactive preferences rejected: {error}"),
        }
        // Policy/control-plane only. Never route into Companion behavior.
        return;
    }

    // 1. Lifecycle outcome mirroring (spawned/slept/woken/... — ADR-0013).
    p.manager.ingest_outcome(env);

    // 2. Raw telemetry → semantic activity (RFC-0005). The emitted
    //    state-changed fact is routed like any other event AND pushed to the
    //    runtime log for visibility.
    if env.event_type.starts_with("ocp.plugin.os-telemetry-") {
        if let Some(state_ev) = p.activity.handle_signal(env, Utc::now()) {
            qa_foreground_diagnostic(&format!(
                "activity_transition={}",
                state_ev
                    .data
                    .get("newState")
                    .and_then(|value| value.as_str())
                    .unwrap_or("unknown")
            ));
            println!(
                "[kernel] [activity] -> {} data={}",
                state_ev.event_type, state_ev.data
            );
            #[cfg(feature = "proactive-companion-v1")]
            match p.proactive.evaluate_now(&state_ev) {
                Ok(offers) => {
                    qa_foreground_diagnostic(&format!("proactive_offers={}", offers.len()));
                    for offer in offers {
                        println!(
                            "[kernel] [proactive] -> {} correlation={:?}",
                            offer.event_type, offer.correlation_id
                        );
                        // Presentation-only: do not route proactive offers back
                        // through Companion Manager / Behavior Engine.
                        push(presentation, &offer);
                    }
                }
                Err(error) => {
                    qa_foreground_diagnostic("proactive_evaluation=error");
                    eprintln!("[kernel] proactive evaluation suppressed: {error}");
                }
            }
            route_one(&mut p, presentation, &state_ev);
        }
    }

    // 3. Route the fact itself.
    route_one(&mut p, presentation, env);

    // 4. Drive the staggered scheduler until quiet (bounded — each tick
    //    processes at most one event of one actor, ADR-0013 §4). An empty
    //    reaction list does NOT mean the queues are drained (an event may
    //    legitimately produce no reaction), so progress is measured by the
    //    pending-mail count; mail held by sleeping actors is not progress
    //    and ends the loop.
    for _ in 0..64 {
        let before = p.manager.pending_mail();
        if before == 0 {
            break;
        }
        let reactions = {
            let Pipeline {
                manager, handler, ..
            } = &mut *p;
            manager.tick(handler)
        };
        for reaction in &reactions {
            println!(
                "[kernel] [behavior-engine] -> {} ({})",
                reaction.event_type, reaction.id
            );
            push(presentation, reaction);
        }
        if p.manager.pending_mail() == before && reactions.is_empty() {
            break; // no progress: remaining mail is held by sleeping actors
        }
    }
}

/// Route one event through the Companion Manager, honoring wake-on-request.
fn route_one(p: &mut Pipeline, presentation: &Presentation, env: &Envelope) {
    match p.manager.route(env) {
        RouteOutcome::Delivered(_) => {}
        RouteOutcome::WakeRequested { wake_request, .. } => {
            println!(
                "[kernel] [manager] wake-on-request -> {}",
                wake_request.event_type
            );
            push(presentation, &wake_request);
        }
        RouteOutcome::Unroutable { companion_id } => {
            println!("[kernel] [manager] unroutable: no companion `{companion_id}` (audited)");
        }
    }
}

/// Optional, independent Host Bootstrap. Standard Input remains an interactive
/// command channel and must NEVER receive this privileged secret.
#[cfg(all(windows, feature = "agent-host-bootstrap"))]
fn read_agent_host_bootstrap(
) -> Result<Option<ocp_ipc::host_bootstrap::HostBootstrapPayload>, String> {
    use ocp_ipc::host_bootstrap::{receive_once, BootstrapAudience, TrustedBootstrapProcess};
    use std::time::Duration;

    let pipe = match std::env::var("OCP_AGENT_BOOTSTRAP_PIPE") {
        Ok(name) if !name.is_empty() => name,
        Ok(_) => return Err("empty Agent bootstrap pipe".into()),
        Err(std::env::VarError::NotPresent) => return Ok(None),
        Err(_) => return Err("Agent bootstrap pipe is invalid".into()),
    };
    let host = TrustedBootstrapProcess::parent_of_current()
        .map_err(|_| "Host process identity unavailable")?;
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "Agent bootstrap executor unavailable")?;
    let payload = executor
        .block_on(receive_once(
            &pipe,
            &host,
            BootstrapAudience::Kernel,
            // Match the Launcher's bounded 30s cold-start window. Keep
            // OS-parent and process-identity authentication unchanged.
            Duration::from_secs(30),
        ))
        .map_err(|_| "Host Agent bootstrap rejected")?;
    let me = TrustedBootstrapProcess::from_os_process(std::process::id())
        .map_err(|_| "Kernel OS identity unavailable")?;
    if !payload.agent_server().is_some_and(|server| {
        server.process_id() == me.process_id()
            && server.process_start_time() == me.process_start_time()
            && server.owner_sid() == me.owner_sid()
    }) {
        return Err("Agent bootstrap kernel identity mismatch".into());
    }
    Ok(Some(payload))
}

/// S1.1N: second Host-authenticated, secret-free Runtime process identity.
#[cfg(all(windows, feature = "agent-host-bootstrap"))]
fn read_agent_runtime_pin(
    initial: &ocp_ipc::host_bootstrap::HostBootstrapPayload,
) -> Result<ocp_ipc::host_bootstrap::TrustedBootstrapProcess, String> {
    use ocp_ipc::host_bootstrap::TrustedBootstrapProcess;
    use ocp_ipc::runtime_pin::receive_once;
    use std::time::Duration;

    let pipe = std::env::var("OCP_AGENT_RUNTIME_PIN_PIPE")
        .map_err(|_| "missing private Runtime process pin pipe")?;
    if pipe.is_empty() {
        return Err("empty private Runtime process pin pipe".into());
    }
    let host = TrustedBootstrapProcess::parent_of_current()
        .map_err(|_| "Launcher OS identity unavailable for Runtime process pin")?;
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "Runtime process pin executor unavailable")?;
    let pinned = executor
        .block_on(receive_once(&pipe, &host, Duration::from_secs(10)))
        .map_err(|_| "Private Runtime process identity rejected")?;
    let kernel = initial
        .agent_server()
        .ok_or("Kernel Host bootstrap identity missing")?;
    if pinned.owner_sid() != kernel.owner_sid()
        || pinned.process_id() == kernel.process_id()
        || pinned.process_id() == host.process_id()
    {
        return Err("Host Runtime identity violated process isolation".into());
    }
    Ok(pinned)
}

fn main() {
    #[cfg(all(windows, feature = "agent-host-bootstrap"))]
    let _agent_host_bootstrap = match read_agent_host_bootstrap() {
        Ok(result) => result,
        Err(message) => {
            eprintln!("[kernel] {message}; Agent disabled");
            std::process::exit(1);
        }
    };
    // This is OS peer proof only. The live Agent listener and Task principal
    // remain disabled until verified /v1/me + revocable lease gates are wired.
    #[cfg(all(windows, feature = "agent-host-bootstrap"))]
    let _trusted_agent_runtime_process = match _agent_host_bootstrap.as_ref() {
        Some(bootstrap) => match read_agent_runtime_pin(bootstrap) {
            Ok(pin) => Some(pin),
            Err(message) => {
                eprintln!("[kernel] {message}; Agent disabled");
                std::process::exit(1);
            }
        },
        None => None,
    };
    // Optional Desktop OS process pin is received on a separate Launcher-only
    // one-use pipe in its own worker; Kernel startup never waits for Electron.
    #[cfg(all(windows, feature = "agent-task-preview"))]
    if std::env::var_os("OCP_AGENT_DESKTOP_PIN_PIPE").is_some() {
        if let Some(runtime) = _trusted_agent_runtime_process.as_ref() {
            if let Err(reason) = agent_desktop_pin::start(runtime.clone()) {
                eprintln!("[kernel] {reason}; Native Review disabled");
            }
        }
    }
    // The separate Agent-only listener is present only in an explicitly
    // feature-enabled build with both Launcher-issued OS process proofs.
    // It verifies Cloud /v1/me and handles scoped revocation, but deliberately
    // exposes ZERO Task commands while the production action gate is HOLD.
    #[cfg(all(windows, feature = "agent-host-bootstrap"))]
    if let (Some(bootstrap), Some(runtime)) = (
        _agent_host_bootstrap.as_ref(),
        _trusted_agent_runtime_process.as_ref(),
    ) {
        if let Err(reason) = agent_live_gate::start(bootstrap, runtime) {
            eprintln!("[kernel] {reason}; Agent disabled");
            std::process::exit(1);
        }
    }
    // S7: only a Launcher-authenticated Kernel with both OS process proofs
    // may initialize the opt-in delegation host. No grants are minted here,
    // and no new IPC commands or task execution paths are exposed.
    #[cfg(all(
        windows,
        feature = "agent-host-bootstrap",
        feature = "agent-delegation-experimental"
    ))]
    let _s7_delegation_host =
        if _agent_host_bootstrap.is_some() && _trusted_agent_runtime_process.is_some() {
            Some(ocp_kernel::agent_delegation_host::DelegationHost::new())
        } else {
            None
        };

    let socket = std::env::var("OCP_IPC_SOCKET").unwrap_or_else(|_| "ocp-runtime".to_owned());
    let (token, generated) = match std::env::var("OCP_IPC_TOKEN") {
        Ok(t) if !t.is_empty() => (t, false),
        _ => (generate_token(), true),
    };

    let listener = match Listener::bind(&socket) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[kernel] cannot bind socket '{socket}': {e}");
            eprintln!("[kernel] another kernel already running, or a stale socket holds the name");
            std::process::exit(1);
        }
    };

    println!("[kernel] listening on local socket '{socket}'");
    if generated {
        println!(
            "[kernel] session token (set this in the runtime's environment BEFORE launching it):"
        );
        println!();
        println!("  $env:OCP_IPC_SOCKET = \"{socket}\"");
        println!("  $env:OCP_IPC_TOKEN  = \"{token}\"");
        println!();
    } else {
        println!("[kernel] using OCP_IPC_TOKEN from environment");
    }
    println!("[kernel] waiting for the runtime to subscribe...");

    let presentation: Presentation = Arc::new(Mutex::new(None));
    let pipeline: SharedPipeline = Arc::new(Mutex::new(Pipeline {
        manager: CompanionManager::new(),
        handler: EngineHandler::new(),
        activity: ActivityContextEngine::new(default_interpreters()),
        #[cfg(feature = "proactive-companion-v1")]
        proactive: KernelProactiveCompanion::disabled_with_default_triggers()
            .expect("static proactive defaults must be valid"),
    }));
    println!(
        "[kernel] integrated pipeline online: Companion Manager (ADR-0013) + per-companion Behavior Engines (I3) + Activity Context (I11) + OS sampler"
    );
    // Phase 6.14: only metadata/reviewed tool descriptors load here. The
    // process executor resolves its worker path but does not spawn anything.
    let skill_runtime: SharedSkillRuntime = Arc::new(Mutex::new(load_production_skill_runtime()));
    // PHASE-6.5.2C: DESKTOP-WORLD-BOOT
    // Kernel owns exactly one Desktop World Runtime lifecycle.
    let desktop_world_bus = InProcessBus::new();
    let world_event_rx = desktop_world_bus.subscribe("ocp.world.");
    let surface_event_rx = desktop_world_bus.subscribe("ocp.surface.");
    let world_lifecycle_rx = desktop_world_bus.subscribe("ocp.runtime.desktop-world-");
    let physics_event_rx = desktop_world_bus.subscribe("ocp.physics.");
    let character_motion_rx = desktop_world_bus.subscribe("ocp.character.");
    let physics_lifecycle_rx = desktop_world_bus.subscribe("ocp.runtime.desktop-physics-");
    let companion_physics_rx = desktop_world_bus.subscribe("ocp.runtime.companion-physics-");
    let companion_moved_rx = desktop_world_bus.subscribe("ocp.runtime.companion-moved");
    let companion_presentation_rx =
        desktop_world_bus.subscribe("ocp.runtime.companion-presentation-state");
    let mut desktop_world_host = match ocp_kernel::desktop_world_boot::boot_platform(
        desktop_world_bus.clone(),
        ocp_kernel::desktop_world_boot::KernelDesktopWorldConfig::from_env(),
    ) {
        Ok(host) => {
            println!(
                "[kernel] Desktop World lifecycle: {}",
                host.state().as_str()
            );
            Some(host)
        }
        Err(error) => {
            eprintln!("[kernel] Desktop World degraded: {error}");
            None
        }
    };

    let desktop_world_snapshot_store = desktop_world_host
        .as_ref()
        .map(ocp_kernel::desktop_world_boot::KernelDesktopWorldHost::snapshot_store);
    let desktop_world_lifecycle_replay = desktop_world_host
        .as_ref()
        .map(|host| (host.world_id(), host.state()));

    // PHASE-6.5.3I: PRODUCTION-DESKTOP-PHYSICS-BOOT
    // Physics shares the canonical Kernel event bus and consumes the latest
    // immutable Desktop World snapshot through the snapshot store.
    let mut desktop_physics_loop =
        desktop_world_snapshot_store
            .as_ref()
            .and_then(|snapshot_store| {
                match ocp_kernel::desktop_physics_boot::KernelDesktopPhysicsLoop::start(
                    desktop_world_bus.clone(),
                    ocp_kernel::desktop_physics_host::KernelDesktopPhysicsConfig::from_env(),
                    ocp_kernel::desktop_physics_boot::KernelDesktopPhysicsLoopConfig::from_env(),
                    Arc::clone(snapshot_store),
                ) {
                    Ok(runtime) => {
                        println!(
                            "[kernel] Desktop Physics lifecycle: {}",
                            runtime.state().as_str()
                        );
                        Some(runtime)
                    }
                    Err(error) => {
                        eprintln!("[kernel] Desktop Physics degraded: {error}");
                        None
                    }
                }
            });
    let desktop_physics_lifecycle_replay =
        desktop_physics_loop.as_ref().map(|runtime| runtime.state());
    let desktop_physics_handle = desktop_physics_loop
        .as_ref()
        .map(|runtime| runtime.handle());
    let resolved_character = load_character_package();
    let mut companion_body_config = CompanionPhysicsBodyConfig::from_env();
    if let Some(character) = resolved_character.as_ref() {
        companion_body_config = companion_body_config
            .with_collision_half_extents(character.body_profile.collision_half_extents);
        println!(
            "[kernel] character body profile: half_extents=({:.1},{:.1}) source={}",
            companion_body_config.half_width,
            companion_body_config.half_height,
            character.source_schema,
        );
    }
    let companion_physics_bindings =
        CompanionPhysicsBindings::new(desktop_world_bus.clone(), companion_body_config);
    // Presentation must retain the concrete surface kind for every Physics
    // movement. Without the live handle the bridge cannot distinguish a
    // WindowTop landing from the desktop floor, so do not start a lossy
    // bridge in the degraded/no-physics configuration.
    let _companion_motion_bridge = desktop_physics_handle
        .clone()
        .map(|handle| companion_physics_bindings.start_motion_bridge(handle));

    for receiver in [
        world_event_rx,
        surface_event_rx,
        world_lifecycle_rx,
        physics_event_rx,
        character_motion_rx,
        physics_lifecycle_rx,
        companion_physics_rx,
        companion_moved_rx,
        companion_presentation_rx,
    ] {
        let presentation = Arc::clone(&presentation);
        thread::spawn(move || {
            while let Ok(event) = receiver.recv() {
                push(&presentation, &event);
            }
        });
    }

    // Developer `/speech` keeps the legacy Gemini -> OS fallback route for
    // terminal diagnostics. Runtime Chat/Read Aloud uses the stricter router
    // above: cloud models may fall back only to another cloud model, while
    // Windows TTS is registered only when the user explicitly selects System.
    // Both routes share the file-backed audio store below.
    let audio_store: Arc<AudioStore> = match AudioStore::with_dir(audio_dir()) {
        Ok(store) => Arc::new(store),
        Err(e) => {
            eprintln!(
                "[kernel] cannot open audio dir {}: {e} — voice degrades to subtitle (no clip on disk)",
                audio_dir().display()
            );
            Arc::new(AudioStore::new())
        }
    };
    let gemini = gemini_key();
    // The companion's voice preference (gender toggle). `/voice <male|female|
    // neutral>` changes it and rebuilds the router; slice B's settings menu
    // sends the same intent. Single-companion for now — a per-companion voice
    // map arrives with the request-threaded multi-companion voice slice.
    let mut voice_gender = VoiceGender::default();
    let mut voice_router = build_voice_router(
        Arc::clone(&audio_store),
        Box::new(WindowsSynthesizer::new()),
        gemini.clone(),
        voice_gender,
    );
    let developer_voice_chain = if gemini.is_some() {
        "Gemini cloud -> OS voice fallback"
    } else {
        "OS voice only (developer route)"
    };
    println!(
        "[kernel] developer voice: `/speech <text>` -> [{developer_voice_chain}] voice={voice_gender:?}({}) -> {}\\\\<id>.wav -> speech-requested{{audioRef}}",
        gemini_tts::voice_for(voice_gender),
        audio_dir().display()
    );
    println!(
        "[kernel] runtime Chat voice policy: cloud={} -> {}; Windows=explicit System only; voice=resolved per request from character profile; cloud_configured={}",
        gemini_tts::STREAMING_MODEL,
        gemini_tts::DEFAULT_MODEL,
        gemini.is_some()
    );
    println!("[kernel]   /voice <male|female|neutral>   change the companion's voice");

    // Kernel-side OS telemetry sampler (module doc: interpretive pluginId,
    // windowTitle deliberately omitted). Publishes every 5s so Activity
    // Context's dwell logic sees a sustained signal stream, matching the I4
    // host sampling-loop pattern.
    {
        let presentation = Arc::clone(&presentation);
        let pipeline = Arc::clone(&pipeline);
        thread::spawn(move || loop {
            thread::sleep(Duration::from_secs(5));
            let foreground = ocp_os_sensors::foreground_window();
            if std::env::var_os("OCP_QA_FOREGROUND_DIAGNOSTIC").is_some() {
                if let Some(path) = std::env::var_os("OCP_QA_FOREGROUND_DIAGNOSTIC_PATH") {
                    use std::io::Write;
                    if let Ok(mut file) = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path)
                    {
                        let value = foreground
                            .as_ref()
                            .map(|(_, process_name)| process_name.as_str())
                            .unwrap_or("none");
                        let _ = writeln!(file, "foreground_process={value}");
                    }
                }
            }
            if let Some((_title, process_name)) = foreground {
                if let Ok(env) = Envelope::new(
                    "ocp.plugin.os-telemetry-foreground-changed",
                    "kernel-os-sampler",
                    json!({ "pluginId": "ocp-kernel-sampler", "processName": process_name }),
                ) {
                    process_fact(&env, &presentation, &pipeline);
                }
            }
            if let Some(idle_ms) = ocp_os_sensors::mouse_idle_ms() {
                let state = if idle_ms >= 60_000 { "idle" } else { "active" };
                if let Ok(env) = Envelope::new(
                    "ocp.plugin.os-telemetry-mouse-changed",
                    "kernel-os-sampler",
                    json!({ "pluginId": "ocp-kernel-sampler", "state": state, "idleMs": idle_ms }),
                ) {
                    process_fact(&env, &presentation, &pipeline);
                }
            }
        });
    }

    // Accept loop: subscribe connections become THE presentation channel;
    // everything else (publish / no intent) is drained for outcome facts,
    // each routed through the Behavior Engine.
    {
        let presentation = Arc::clone(&presentation);
        let pipeline = Arc::clone(&pipeline);
        let token = token.clone();
        let subscribe_physics_handle = desktop_physics_handle.clone();
        let subscribe_physics_bindings = companion_physics_bindings.clone();
        let runtime_tts_audio_store = Arc::clone(&audio_store);
        let runtime_skill_runtime = Arc::clone(&skill_runtime);
        thread::spawn(move || loop {
            match listener.accept_authenticated_hello(&token) {
                Ok((conn, hello)) => {
                    if hello.intent.as_deref() == Some(INTENT_SUBSCRIBE) {
                        println!("[kernel] runtime subscribed — type text to show a bubble,");
                        println!(
                            "[kernel]   /speech <text>   /emotion <name> [companionId]   /anim <name> [companionId]   /quit"
                        );
                        println!("[kernel]   /window <transparent|opaque> <ontop|normal> <never|outside-sprite|always>");
                        println!("[kernel]   /spawn <id> [x y]   /despawn <id>   /sleep <id> <on|off>   (I6.5 §8.2)");
                        println!("[kernel]   /show <id>   /hide <id>   /focus <id>   /follow <id> <leader> <on|off>   /look <id>   /say <id> <text>");
                        println!("[kernel]   /walk <id> <left|right> [stop|off]   /jump <id> <up|left|right>");
                        println!("[kernel]   /climb <id> <up|down>   /hang <id> <left|right>");
                        println!("[kernel]   /stop <id>   /detach <id>   /ledge <id>");
                        println!("[kernel]   (click in the running game -> that companion's own Behavior Engine reacts)");
                        let replaced = presentation.lock().expect("lock").replace(conn);
                        if replaced.is_some() {
                            println!("[kernel] (previous subscribe connection replaced)");
                        }
                        greet(&presentation, &pipeline);
                        // Phase 6.5.3K RC19: Runtime subscription establishes
                        // Physics ownership immediately. Binding publishes an
                        // authoritative-snap movement snapshot, so the active
                        // character is visible before the first user command.
                        if let Some(handle) = subscribe_physics_handle.as_ref() {
                            if subscribe_physics_bindings.binding("default").is_none() {
                                match subscribe_physics_bindings.bind("default", None, handle) {
                                    Ok(_) => println!(
                                        "[kernel] [physics] bound `default` on runtime subscribe"
                                    ),
                                    Err(error) => eprintln!(
                                        "[kernel] [physics] subscribe bind failed: {error}"
                                    ),
                                }
                            }
                        }
                        if let Some((world_id, state)) = desktop_world_lifecycle_replay {
                            if let Err(error) =
                                ocp_kernel::desktop_world_boot::publish_lifecycle_replay(
                                    world_id,
                                    state,
                                    &desktop_world_bus,
                                )
                            {
                                eprintln!(
                                    "[kernel] Desktop World lifecycle replay failed: {error}"
                                );
                            }
                        }
                        if let Some(snapshot_store) = desktop_world_snapshot_store.as_ref() {
                            if let Err(error) =
                                ocp_kernel::desktop_world_boot::publish_snapshot_replay_from_store(
                                    snapshot_store,
                                    &desktop_world_bus,
                                )
                            {
                                eprintln!("[kernel] Desktop World replay failed: {error}");
                            }
                        }
                        if let Some(state) = desktop_physics_lifecycle_replay {
                            if let Err(error) =
                                ocp_kernel::desktop_physics_host::publish_lifecycle_replay(
                                    state,
                                    &desktop_world_bus,
                                )
                            {
                                eprintln!(
                                    "[kernel] Desktop Physics lifecycle replay failed: {error}"
                                );
                            }
                        }
                    } else {
                        let presentation = Arc::clone(&presentation);
                        let pipeline = Arc::clone(&pipeline);
                        let outcome_physics_handle = subscribe_physics_handle.clone();
                        let outcome_physics_bindings = subscribe_physics_bindings.clone();
                        let outcome_tts_audio_store = Arc::clone(&runtime_tts_audio_store);
                        let outcome_skill_runtime = Arc::clone(&runtime_skill_runtime);
                        thread::spawn(move || {
                            drain_outcomes(
                                conn,
                                presentation,
                                pipeline,
                                outcome_physics_handle,
                                outcome_physics_bindings,
                                outcome_tts_audio_store,
                                outcome_skill_runtime,
                            )
                        });
                    }
                }
                // SEC-040: reject reveals nothing; keep serving other peers.
                Err(e) => eprintln!("[kernel] connection rejected: {e}"),
            }
        });
    }

    // Interactive loop: each line becomes a request-fact.
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('/') && line[1..].contains('/') {
            eprintln!(
                "[kernel] multiple commands detected; enter exactly one slash command per line"
            );
            continue;
        }
        if line == "/quit" {
            break;
        }

        // Lifecycle commands go through the Companion Manager (ADR-0013):
        // the manager registers/tracks the actor and builds the request —
        // hand-built lifecycle envelopes are gone from this binary.
        if let Some(handled) = handle_lifecycle_command(
            line,
            &presentation,
            &pipeline,
            desktop_physics_handle.as_ref(),
            &companion_physics_bindings,
        ) {
            if !handled {
                eprintln!("[kernel] lifecycle command failed (see message above)");
            }
            continue;
        }

        if let Some(handled) = handle_physics_command(
            line,
            desktop_physics_handle.as_ref(),
            &companion_physics_bindings,
        ) {
            if !handled {
                eprintln!("[kernel] Physics command failed (see message above)");
            }
            continue;
        }

        // /voice <male|female|neutral> — the companion's voice preference (the
        // gender toggle a settings menu exposes). Changing it rebuilds the voice
        // router so the next /speech uses the new gender's voice.
        if let Some(arg) = line.strip_prefix("/voice ") {
            match VoiceGender::parse(arg) {
                Some(g) => {
                    voice_gender = g;
                    voice_router = build_voice_router(
                        Arc::clone(&audio_store),
                        Box::new(WindowsSynthesizer::new()),
                        gemini.clone(),
                        voice_gender,
                    );
                    println!(
                        "[kernel] [voice] companion voice -> {voice_gender:?} ({})",
                        gemini_tts::voice_for(voice_gender)
                    );
                }
                None => eprintln!("[kernel] usage: /voice <male|female|neutral>"),
            }
            continue;
        }

        // /speech <text> — route real TTS through the hosted router. Unlike the
        // other stdin verbs (which hand-build an envelope), the speech envelope
        // is produced by the voice orchestration: it routes the text through the
        // `tts` chain, mirrors the WAV to the shared audio dir, and stamps the
        // resulting `audioRef` onto `ocp.behavior.speech-requested`. On any TTS
        // failure the envelope still goes out with no `audioRef` (subtitle-only).
        if let Some(text) = line.strip_prefix("/speech ") {
            let audit_before = voice_router.audit_log().len();
            let env = synthesize_speech_request(
                &mut voice_router,
                &audio_store,
                &SpeakRequest {
                    companion_id: "default".to_owned(),
                    correlation_id: uuid::Uuid::now_v7(),
                    text: text.to_owned(),
                    subtitle: true,
                    interruptible: true,
                    voice_id: None,
                },
            );
            // Surface the routing decisions for this turn so a silent fallback
            // to the OS voice (which can't speak Thai) is visible, not a mystery.
            for entry in &voice_router.audit_log()[audit_before..] {
                println!("[kernel] [route] {entry}");
            }
            if env.data["audioRef"].is_null() {
                println!("[kernel] [voice] tts-unavailable -> subtitle only (no clip on disk)");
            } else {
                println!(
                    "[kernel] [voice] synthesized clip in {}",
                    audio_dir().display()
                );
            }
            push(&presentation, &env);
            continue;
        }

        let env = if let Some(rest) = line.strip_prefix("/window ") {
            // /window <transparent|opaque> <ontop|normal> <never|outside-sprite|always>
            let parts: Vec<&str> = rest.split_whitespace().collect();
            let transparent = parts.first().copied() == Some("transparent");
            let always_on_top = parts.get(1).copied() == Some("ontop");
            let click_through = parts.get(2).copied().unwrap_or("never");
            Envelope::new(
                "ocp.companion.window-policy-changed",
                "companion",
                json!({
                    "transparent": transparent,
                    "alwaysOnTop": always_on_top,
                    "clickThrough": click_through,
                }),
            )
        } else if let Some(rest) = line.strip_prefix("/emotion ") {
            // /emotion <name> [companionId] — id defaults to the single-
            // companion "default" (RUNTIME_API §8.1) instead of the previous
            // throwaway uuid, so the tint lands on an addressable sprite.
            let parts: Vec<&str> = rest.split_whitespace().collect();
            let emotion = parts.first().copied().unwrap_or("neutral");
            let companion_id = parts.get(1).copied().unwrap_or("default");
            Envelope::new(
                "ocp.behavior.emotion-changed",
                "behavior",
                json!({
                    "companionId": companion_id,
                    "from": "neutral",
                    "to": emotion,
                }),
            )
        } else if let Some(rest) = line.strip_prefix("/anim ") {
            // /anim <animationId> [companionId] — request a §7 animation directly;
            // ask for one the character package lacks (e.g. `/anim thinking`) to
            // see the missing-asset fallback.
            let parts: Vec<&str> = rest.split_whitespace().collect();
            let animation_id = parts.first().copied().unwrap_or("wave");
            let companion_id = parts.get(1).copied().unwrap_or("default");
            Envelope::new(
                "ocp.behavior.animation-requested",
                "behavior",
                json!({
                    "companionId": companion_id,
                    "animationId": animation_id,
                    "looped": false,
                    "priority": "reactive",
                    "blendMs": 120,
                }),
            )
        } else if let Some(rest) = line.strip_prefix("/follow ") {
            // /follow <id> <leader> <on|off>
            let parts: Vec<&str> = rest.split_whitespace().collect();
            let id = parts.first().copied().unwrap_or("aiko");
            let leader = parts.get(1).copied().unwrap_or("default");
            let active = parts.get(2).copied() != Some("off");
            Envelope::new(
                "ocp.behavior.companion-follow-requested",
                "behavior",
                json!({
                    "companionId": id,
                    "leaderCompanionId": leader,
                    "active": active,
                    "distancePx": 140,
                }),
            )
        } else if let Some(id) = line.strip_prefix("/look ") {
            Envelope::new(
                "ocp.behavior.look-at-cursor-requested",
                "behavior",
                json!({ "companionId": id.trim(), "durationMs": 800 }),
            )
        } else if let Some(rest) = line.strip_prefix("/say ") {
            // /say <id> <text> — an addressed bubble (§8.1)
            let (id, text) = rest.split_once(' ').unwrap_or((rest, "..."));
            Envelope::new(
                "ocp.behavior.bubble-requested",
                "behavior",
                json!({
                    "bubbleId": uuid::Uuid::now_v7(),
                    "companionId": id,
                    "text": text,
                    "tone": "neutral",
                    "anchor": "companion",
                }),
            )
        } else {
            Envelope::new(
                "ocp.behavior.bubble-requested",
                "behavior",
                json!({
                    "bubbleId": uuid::Uuid::now_v7(),
                    "text": line,
                    "tone": "neutral",
                    "anchor": "companion",
                }),
            )
        };
        match env {
            Ok(env) => push(&presentation, &env),
            Err(e) => eprintln!("[kernel] refusing to send invalid envelope: {e}"),
        }
    }
    // PHASE-6.5.3I: DESKTOP-PHYSICS-SHUTDOWN
    // Physics must stop before Desktop World so it never reads a World store
    // whose producer has already terminated.
    if let Some(runtime) = desktop_physics_loop.as_mut() {
        match runtime.shutdown() {
            Ok(health) => println!(
                "[kernel] Desktop Physics stopped: ticks={} events={} bodies={}",
                health.host.completed_ticks, health.host.published_events, health.host.body_count
            ),
            Err(error) => {
                eprintln!("[kernel] Desktop Physics shutdown failed: {error}");
            }
        }
    }

    // PHASE-6.5.2C: DESKTOP-WORLD-SHUTDOWN
    if let Some(host) = desktop_world_host.as_mut() {
        match host.shutdown() {
            Ok(Some(summary)) => println!(
                "[kernel] Desktop World stopped: ticks={} revision={}",
                summary.completed_ticks,
                summary.final_revision.value()
            ),
            Ok(None) => {}
            Err(error) => eprintln!("[kernel] Desktop World shutdown failed: {error}"),
        }
    }
    println!("[kernel] bye");
}

/// Handle a §8.2 lifecycle stdin command through the Companion Manager.
/// Returns `None` if the line is not a lifecycle command, `Some(success)`
/// otherwise.
fn handle_lifecycle_command(
    line: &str,
    presentation: &Presentation,
    pipeline: &SharedPipeline,
    physics: Option<&ocp_kernel::desktop_physics_boot::KernelDesktopPhysicsHandle>,
    bindings: &CompanionPhysicsBindings,
) -> Option<bool> {
    use ocp_companion_manager::CompanionPosition;

    #[derive(Clone)]
    enum PhysicsLifecycle {
        Bind {
            companion_id: String,
            position: Option<CompanionPosition>,
        },
        Unbind {
            companion_id: String,
        },
        None,
    }

    let mut p = pipeline.lock().expect("pipeline lock");
    let (result, physics_lifecycle) = if let Some(rest) = line.strip_prefix("/spawn ") {
        let parts: Vec<&str> = rest.split_whitespace().collect();
        let id = parts.first().copied().unwrap_or("aiko");
        let position = match (
            parts.get(1).and_then(|value| value.parse::<i64>().ok()),
            parts.get(2).and_then(|value| value.parse::<i64>().ok()),
        ) {
            (Some(x), Some(y)) => Some(CompanionPosition {
                x,
                y,
                monitor_id: None,
            }),
            _ => None,
        };
        let result = p
            .manager
            .spawn(id, "character.placeholder", position.clone())
            .inspect(|_| {
                let _ = p.manager.subscribe(id, "ocp.activity.");
            });
        (
            result,
            PhysicsLifecycle::Bind {
                companion_id: id.to_owned(),
                position,
            },
        )
    } else if let Some(id) = line.strip_prefix("/despawn ") {
        let companion_id = id.trim().to_owned();
        (
            p.manager.despawn(&companion_id),
            PhysicsLifecycle::Unbind { companion_id },
        )
    } else if let Some(rest) = line.strip_prefix("/sleep ") {
        let parts: Vec<&str> = rest.split_whitespace().collect();
        let id = parts.first().copied().unwrap_or("default");
        let active = parts.get(1).copied() != Some("off");
        (p.manager.request_sleep(id, active), PhysicsLifecycle::None)
    } else if let Some(id) = line.strip_prefix("/show ") {
        (
            p.manager.request_visibility(id.trim(), true),
            PhysicsLifecycle::None,
        )
    } else if let Some(id) = line.strip_prefix("/hide ") {
        (
            p.manager.request_visibility(id.trim(), false),
            PhysicsLifecycle::None,
        )
    } else {
        let id = line.strip_prefix("/focus ")?;
        (p.manager.request_focus(id.trim()), PhysicsLifecycle::None)
    };
    drop(p);

    match result {
        Ok(request) => {
            if let Some(handle) = physics {
                let physics_result = match physics_lifecycle {
                    PhysicsLifecycle::Bind {
                        companion_id,
                        position,
                    } => bindings.bind(&companion_id, position, handle).map(|_| ()),
                    PhysicsLifecycle::Unbind { companion_id } => {
                        bindings.unbind(&companion_id, handle).map(|_| ())
                    }
                    PhysicsLifecycle::None => Ok(()),
                };

                if let Err(error) = physics_result {
                    eprintln!("[kernel] companion Physics lifecycle failed: {error}");
                    return Some(false);
                }
            }

            push(presentation, &request);
            Some(true)
        }
        Err(error) => {
            eprintln!("[kernel] [manager] {error}");
            Some(false)
        }
    }
}

fn handle_physics_command(
    line: &str,
    physics: Option<&ocp_kernel::desktop_physics_boot::KernelDesktopPhysicsHandle>,
    bindings: &CompanionPhysicsBindings,
) -> Option<bool> {
    let (companion_id, command) = if let Some(rest) = line.strip_prefix("/walk ") {
        let parts: Vec<&str> = rest.split_whitespace().collect();
        let companion_id = parts.first().copied().unwrap_or("default");
        let edge_behavior = match parts.get(2).copied() {
            Some("off") | Some("walk-off") => WalkEdgeBehavior::WalkOff,
            _ => WalkEdgeBehavior::StopAtEdge,
        };
        let command = match parts.get(1).copied() {
            Some("left") => CompanionMovementCommand::WalkLeft { edge_behavior },
            Some("right") => CompanionMovementCommand::WalkRight { edge_behavior },
            _ => {
                eprintln!("[kernel] usage: /walk <id> <left|right> [stop|off]");
                return Some(false);
            }
        };
        (companion_id, command)
    } else if let Some(rest) = line.strip_prefix("/jump ") {
        let parts: Vec<&str> = rest.split_whitespace().collect();
        let companion_id = parts.first().copied().unwrap_or("default");
        let command = match parts.get(1).copied() {
            Some("left") => CompanionMovementCommand::JumpLeft,
            Some("right") => CompanionMovementCommand::JumpRight,
            Some("up") | Some("vertical") => CompanionMovementCommand::JumpVertical,
            _ => {
                eprintln!("[kernel] usage: /jump <id> <up|left|right>");
                return Some(false);
            }
        };
        (companion_id, command)
    } else if let Some(rest) = line.strip_prefix("/hang ") {
        let parts: Vec<&str> = rest.split_whitespace().collect();
        let companion_id = parts.first().copied().unwrap_or("default");
        let command = match parts.get(1).copied() {
            Some("left") => CompanionMovementCommand::HangLeft,
            Some("right") => CompanionMovementCommand::HangRight,
            _ => {
                eprintln!("[kernel] usage: /hang <id> <left|right>");
                return Some(false);
            }
        };
        (companion_id, command)
    } else if let Some(rest) = line.strip_prefix("/climb ") {
        let parts: Vec<&str> = rest.split_whitespace().collect();
        let companion_id = parts.first().copied().unwrap_or("default");
        let command = match parts.get(1).copied() {
            Some("up") => CompanionMovementCommand::ClimbUp,
            Some("down") => CompanionMovementCommand::ClimbDown,
            _ => {
                eprintln!("[kernel] usage: /climb <id> <up|down>");
                return Some(false);
            }
        };
        (companion_id, command)
    } else if let Some(id) = line.strip_prefix("/stop ") {
        (id.trim(), CompanionMovementCommand::Stop)
    } else if let Some(id) = line.strip_prefix("/detach ") {
        (id.trim(), CompanionMovementCommand::Detach)
    } else {
        let id = line.strip_prefix("/ledge ")?;
        (id.trim(), CompanionMovementCommand::TransferLedge)
    };

    if !valid_companion_id(companion_id) {
        eprintln!("[kernel] invalid companion id: `{companion_id}`");
        return Some(false);
    }

    let Some(handle) = physics else {
        eprintln!("[kernel] Desktop Physics is unavailable");
        return Some(false);
    };

    if bindings.binding(companion_id).is_none() {
        if let Err(error) = bindings.bind(companion_id, None, handle) {
            eprintln!("[kernel] [physics] lazy bind failed: {error}");
            return Some(false);
        }
        println!("[kernel] [physics] lazy-bound `{companion_id}` at configured initial position");
    }

    match bindings.enqueue(companion_id, command, handle) {
        Ok(()) => {
            println!("[kernel] [physics] queued {command:?} for `{companion_id}`");
            Some(true)
        }
        Err(error) => {
            eprintln!("[kernel] [physics] {error}");
            Some(false)
        }
    }
}

fn parse_autonomous_movement_request(
    data: &serde_json::Value,
) -> Option<(&str, CompanionMovementCommand)> {
    if data
        .get("schemaVersion")
        .and_then(serde_json::Value::as_u64)
        != Some(1)
        || data.get("source").and_then(serde_json::Value::as_str) != Some("offline-presence")
        || data.get("edgeBehavior").and_then(serde_json::Value::as_str) != Some("stop-at-edge")
    {
        return None;
    }
    let companion_id = data.get("companionId")?.as_str()?;
    if !valid_companion_id(companion_id) {
        return None;
    }
    let command = match data.get("action")?.as_str()? {
        "walk-left" => CompanionMovementCommand::WalkLeft {
            edge_behavior: WalkEdgeBehavior::StopAtEdge,
        },
        "walk-right" => CompanionMovementCommand::WalkRight {
            edge_behavior: WalkEdgeBehavior::StopAtEdge,
        },
        "climb-up" => CompanionMovementCommand::ClimbUp,
        "climb-down" => CompanionMovementCommand::ClimbDown,
        "hang-left" => CompanionMovementCommand::HangLeft,
        "hang-right" => CompanionMovementCommand::HangRight,
        "hang-to-center" => CompanionMovementCommand::HangToCenter,
        "hang-to-far-edge" => CompanionMovementCommand::HangToFarEdge,
        "hang-to-climb-down-edge" => CompanionMovementCommand::HangToClimbDownEdge,
        "detach" => CompanionMovementCommand::Detach,
        "teleport-current-monitor" => CompanionMovementCommand::TeleportCurrentMonitor,
        "stop" => CompanionMovementCommand::Stop,
        _ => return None,
    };
    Some((companion_id, command))
}

fn valid_companion_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 96
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// First bubble after a subscribe, so the walking skeleton shows life
/// without any typing. Also (integration slice) registers + spawns the
/// `default` companion through the manager, so legacy single-companion
/// traffic routes to a real actor: the runtime treats a duplicate spawn of
/// `default` as a visual no-op but still emits `companion-spawned`, which is
/// what flips the actor Active on mirror.
fn greet(presentation: &Presentation, pipeline: &SharedPipeline) {
    let spawn_req = {
        let mut p = pipeline.lock().expect("pipeline lock");
        match p.manager.spawn("default", "character.placeholder", None) {
            Ok(req) => {
                let _ = p.manager.subscribe("default", "ocp.activity.");
                Some(req)
            }
            Err(_) => None, // runtime reconnect: default already registered
        }
    };
    if let Some(req) = spawn_req {
        push(presentation, &req);
    }

    if let Ok(env) = Envelope::new(
        "ocp.behavior.bubble-requested",
        "behavior",
        json!({
            "bubbleId": uuid::Uuid::now_v7(),
            "companionId": "default",
            "text": "OCP integrated kernel online",
            "tone": "happy",
            "anchor": "companion",
        }),
    ) {
        push(presentation, &env);
    }
}

/// Send one envelope to the runtime; on failure drop the connection so the
/// runtime's reconnect (RUNTIME_API §4.4) re-subscribes cleanly.
fn push(presentation: &Presentation, env: &Envelope) {
    let mut slot = presentation.lock().expect("lock");
    match slot.as_mut() {
        Some(conn) => match send_envelope(conn, env) {
            Ok(()) => {
                if should_log_forwarded_event(&env.event_type) {
                    println!("[kernel] -> {} ({})", env.event_type, env.id);
                }
            }
            Err(e) => {
                if is_expected_runtime_disconnect(&e) {
                    println!("[kernel] runtime subscriber disconnected; waiting for reconnect");
                } else {
                    eprintln!(
                        "[kernel] send failed ({e}); dropping connection, runtime will reconnect"
                    );
                }
                *slot = None;
            }
        },
        None => {
            if should_log_missing_subscriber(&env.event_type) {
                println!("[kernel] no runtime subscribed yet — event not sent");
            }
        }
    }
}

fn is_expected_runtime_disconnect(error: &IpcError) -> bool {
    match error {
        IpcError::Io(error) => {
            matches!(
                error.kind(),
                std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::NotConnected
                    | std::io::ErrorKind::UnexpectedEof
            ) || matches!(error.raw_os_error(), Some(109 | 232 | 233))
        }
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuntimeEventLogLevel {
    Off,
    Summary,
    Full,
}

fn runtime_event_log_level() -> RuntimeEventLogLevel {
    match std::env::var("OCP_WORLD_EVENT_LOG")
        .unwrap_or_else(|_| "summary".to_owned())
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "off" | "none" | "0" | "false" => RuntimeEventLogLevel::Off,
        "all" | "full" | "debug" => RuntimeEventLogLevel::Full,
        _ => RuntimeEventLogLevel::Summary,
    }
}

fn should_log_forwarded_event(event_type: &str) -> bool {
    match runtime_event_log_level() {
        RuntimeEventLogLevel::Off => false,
        RuntimeEventLogLevel::Full => true,
        RuntimeEventLogLevel::Summary => !is_high_frequency_event(event_type),
    }
}

fn should_log_received_event(event_type: &str) -> bool {
    match runtime_event_log_level() {
        RuntimeEventLogLevel::Off => false,
        RuntimeEventLogLevel::Full => true,
        RuntimeEventLogLevel::Summary => matches!(
            event_type,
            "ocp.runtime.companion-position-requested"
                | "ocp.runtime.companion-spawned"
                | "ocp.runtime.companion-despawned"
                | "ocp.runtime.bubble-shown"
                | "ocp.runtime.error"
        ),
    }
}

fn should_log_missing_subscriber(event_type: &str) -> bool {
    !is_desktop_world_event(event_type)
        && !matches!(
            event_type,
            "ocp.character.moved" | "ocp.runtime.companion-moved"
        )
}

fn is_desktop_world_event(event_type: &str) -> bool {
    event_type.starts_with("ocp.world.")
        || event_type.starts_with("ocp.surface.")
        || event_type.starts_with("ocp.runtime.desktop-world-")
}

fn is_high_frequency_event(event_type: &str) -> bool {
    event_type.starts_with("ocp.surface.")
        || matches!(
            event_type,
            "ocp.world.updated"
                | "ocp.world.changed"
                | "ocp.world.cursor-changed"
                | "ocp.character.moved"
                | "ocp.runtime.companion-moved"
                | "ocp.runtime.companion-presentation-state"
        )
}

/// Publish-side connection: read outcome facts until the peer hangs up.
/// Malformed envelopes are dropped, the connection survives (SEC-041). Every
/// fact runs the full integrated pipeline (`process_fact`): lifecycle
/// mirroring → activity interpretation → targeted routing → staggered
/// per-companion Behavior Engine reactions.
fn drain_outcomes(
    mut conn: Connection,
    presentation: Presentation,
    pipeline: SharedPipeline,
    physics: Option<ocp_kernel::desktop_physics_boot::KernelDesktopPhysicsHandle>,
    bindings: CompanionPhysicsBindings,
    audio_store: Arc<AudioStore>,
    skill_runtime: SharedSkillRuntime,
) {
    let mut runtime_asr: Option<(String, GeminiLiveAsrControl)> = None;
    let mut failed_asr_session: Option<String> = None;
    let mut runtime_live_voice: Option<(String, RuntimeLiveVoiceControl)> = None;
    // Lazy-open once per runtime connection. This avoids re-opening SQLCipher
    // and consulting the OS keystore on every chat turn while still reopening
    // the same encrypted profile after a Runtime reconnect/restart.
    let mut runtime_memory_store: Option<SqliteStore> = None;
    loop {
        match recv_envelope(&mut conn) {
            Ok(env) => {
                let corr = env
                    .correlation_id
                    .map(|c| format!(" corr={c}"))
                    .unwrap_or_default();
                if should_log_received_event(&env.event_type) {
                    println!("[kernel] <- {}{corr} data={}", env.event_type, env.data);
                }

                if env.event_type == "ocp.runtime.companion-position-requested" {
                    let companion_id = env
                        .data
                        .get("companionId")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default();
                    let position = env.data.get("position");
                    let valid_contract = position
                        .and_then(|value| value.get("space"))
                        .and_then(serde_json::Value::as_str)
                        == Some("desktop-logical")
                        && position
                            .and_then(|value| value.get("anchor"))
                            .and_then(serde_json::Value::as_str)
                            == Some("character-feet")
                        && env.data.get("mode").and_then(serde_json::Value::as_str)
                            == Some("authoritative-snap");

                    let x = position
                        .and_then(|value| value.get("x"))
                        .and_then(serde_json::Value::as_f64);
                    let y = position
                        .and_then(|value| value.get("y"))
                        .and_then(serde_json::Value::as_f64);

                    if !valid_contract || companion_id.is_empty() {
                        eprintln!("[kernel] [physics] rejected malformed drag commit");
                        continue;
                    }

                    let (Some(x), Some(y), Some(handle)) = (x, y, physics.as_ref()) else {
                        eprintln!("[kernel] [physics] drag commit unavailable");
                        continue;
                    };
                    if !x.is_finite() || !y.is_finite() {
                        eprintln!("[kernel] [physics] rejected non-finite drag commit");
                        continue;
                    }

                    match bindings.commit_authoritative_position(
                        companion_id,
                        Point2::new(x as f32, y as f32),
                        handle,
                    ) {
                        Ok(feet) => println!(
                            "[kernel] [physics] drag committed `{companion_id}` at ({:.1}, {:.1})",
                            feet.x, feet.y
                        ),
                        Err(error) => eprintln!(
                            "[kernel] [physics] drag commit failed for `{companion_id}`: {error}"
                        ),
                    }
                    continue;
                }

                if env.event_type == "ocp.runtime.companion-movement-requested" {
                    let Some((companion_id, command)) =
                        parse_autonomous_movement_request(&env.data)
                    else {
                        eprintln!(
                            "[kernel] [physics] rejected malformed autonomous movement request"
                        );
                        continue;
                    };
                    let Some(handle) = physics.as_ref() else {
                        eprintln!("[kernel] [physics] autonomous movement unavailable");
                        continue;
                    };
                    if bindings.binding(companion_id).is_none() {
                        if let Err(error) = bindings.bind(companion_id, None, handle) {
                            eprintln!(
                                "[kernel] [physics] autonomous movement bind failed: {error}"
                            );
                            continue;
                        }
                    }
                    match bindings.enqueue_autonomous_surface_action(companion_id, command, handle) {
                        Ok(()) => println!("[kernel] [physics] autonomous movement queued {command:?} for `{companion_id}`"),
                        Err(error) => eprintln!("[kernel] [physics] autonomous movement rejected for `{companion_id}`: {error}"),
                    }
                    continue;
                }

                if env.event_type == "ocp.runtime.live-voice-start" {
                    if let Some((_, previous)) = runtime_live_voice.take() {
                        let _ = previous.close();
                    }
                    if let Some((_, previous_asr)) = runtime_asr.take() {
                        let _ = previous_asr.close();
                    }
                    failed_asr_session = None;
                    runtime_live_voice = start_runtime_live_voice(&env, &presentation);
                    continue;
                }

                if env.event_type == "ocp.runtime.live-voice-activity-start" {
                    if !runtime_live_voice_activity(&env, &runtime_live_voice, true) {
                        let session_id =
                            runtime_asr_session_id(&env).unwrap_or_else(|| "invalid".to_owned());
                        push_runtime_live_voice_error(
                            &presentation,
                            &session_id,
                            env.id,
                            "live-voice-session-unavailable",
                        );
                    }
                    continue;
                }

                if env.event_type == "ocp.runtime.live-voice-audio" {
                    if !runtime_live_voice_audio(&env, &runtime_live_voice) {
                        let session_id =
                            runtime_asr_session_id(&env).unwrap_or_else(|| "invalid".to_owned());
                        push_runtime_live_voice_error(
                            &presentation,
                            &session_id,
                            env.id,
                            "invalid-live-audio-frame",
                        );
                    }
                    continue;
                }

                if env.event_type == "ocp.runtime.live-voice-activity-end" {
                    if !runtime_live_voice_activity(&env, &runtime_live_voice, false) {
                        let session_id =
                            runtime_asr_session_id(&env).unwrap_or_else(|| "invalid".to_owned());
                        push_runtime_live_voice_error(
                            &presentation,
                            &session_id,
                            env.id,
                            "live-voice-session-unavailable",
                        );
                    }
                    continue;
                }

                if env.event_type == "ocp.runtime.live-voice-close" {
                    let session_id =
                        runtime_asr_session_id(&env).unwrap_or_else(|| "invalid".to_owned());
                    if let Some((active_id, control)) = runtime_live_voice.take() {
                        if active_id == session_id {
                            let _ = control.close();
                        } else {
                            runtime_live_voice = Some((active_id, control));
                        }
                    }
                    continue;
                }

                if env.event_type == "ocp.runtime.asr-start" {
                    if let Some((_, previous)) = runtime_asr.take() {
                        let _ = previous.close();
                    }
                    let attempted_session = runtime_asr_session_id(&env);
                    runtime_asr = start_runtime_asr(&env, &presentation);
                    // The start handler already emitted the real cause (e.g.
                    // missing credential). Keep it until ASR end or a new start.
                    failed_asr_session = if runtime_asr.is_none() {
                        attempted_session
                    } else {
                        None
                    };
                    continue;
                }

                if env.event_type == "ocp.runtime.asr-audio" {
                    if is_failed_asr_followup(&env, failed_asr_session.as_deref()) {
                        continue;
                    }
                    if !runtime_asr_audio(&env, &runtime_asr) {
                        let session_id =
                            runtime_asr_session_id(&env).unwrap_or_else(|| "invalid".to_owned());
                        push_runtime_asr_error(
                            &presentation,
                            &session_id,
                            env.id,
                            "invalid-audio-frame",
                        );
                    }
                    continue;
                }

                if env.event_type == "ocp.runtime.asr-end" {
                    if is_failed_asr_followup(&env, failed_asr_session.as_deref()) {
                        failed_asr_session = None;
                        continue;
                    }
                    if !runtime_asr_end(&env, &runtime_asr) {
                        let session_id =
                            runtime_asr_session_id(&env).unwrap_or_else(|| "invalid".to_owned());
                        push_runtime_asr_error(
                            &presentation,
                            &session_id,
                            env.id,
                            "asr-session-unavailable",
                        );
                    } else {
                        // The event-pump thread owns a cloned control handle and
                        // keeps the provider session alive until TurnComplete.
                        // Clear the main-loop slot immediately so a new VAD turn
                        // can start without closing the previous turn before its
                        // final transcript arrives.
                        runtime_asr = None;
                    }
                    continue;
                }

                if env.event_type == "ocp.runtime.tts-requested" {
                    // Gemini 3.1 Flash TTS can stream audio deltas. Use that
                    // path first; only fall back to the existing whole-WAV
                    // router path when streaming could not produce its first
                    // audio delta (missing key, bad request, unavailable API).
                    if !runtime_tts_request_streaming(&env, &presentation) {
                        if let Some(speech) = runtime_tts_request_to_speech(&env, &audio_store) {
                            push(&presentation, &speech);
                        }
                    }
                    continue;
                }

                if env.event_type == "ocp.runtime.memory-relevant-requested" {
                    if let Some(response) =
                        runtime_memory_relevant_response(&env, &mut runtime_memory_store)
                    {
                        push(&presentation, &response);
                    }
                    continue;
                }

                if env.event_type == "ocp.runtime.memory-recent-requested" {
                    if let Some(response) =
                        runtime_memory_recent_response(&env, &mut runtime_memory_store)
                    {
                        push(&presentation, &response);
                    }
                    continue;
                }

                if env.event_type == "ocp.runtime.memory-turn-write" {
                    if let Some(response) =
                        runtime_memory_turn_write_response(&env, &mut runtime_memory_store)
                    {
                        push(&presentation, &response);
                    }
                    continue;
                }

                if env.event_type == "ocp.runtime.skill-catalog-changed" {
                    if !apply_skill_catalog_change(&env, &skill_runtime) {
                        eprintln!("[kernel] rejected invalid Skill catalog change event");
                    }
                    continue;
                }

                if env.event_type == "ocp.runtime.ai-requested" {
                    let mut skills = skill_runtime.lock().expect("skill runtime lock");
                    if let Some(response) =
                        runtime_cloud_ai_request_to_response(&env, skills.as_mut())
                    {
                        push(&presentation, &response);
                    }
                    continue;
                }

                // S7 history is private user data. The general runtime
                // publish channel authenticates the process, NOT the Cloud
                // account owner. Never let History intents fall through to
                // the presentation/Behavior bus before owner-bound RPC is wired.
                if env.event_type.starts_with("ocp.runtime.chat-history-") {
                    // Fail closed with a deterministic, non-sensitive response.
                    // The presentation subscriber is the already-authenticated
                    // Runtime process; never include account or key material.
                    let request_id = env
                        .data
                        .get("requestId")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default();
                    if let Ok(response) = Envelope::new(
                        "ocp.runtime.chat-history-response",
                        "kernel",
                        s7_chat_rpc_contract::denied_response(request_id),
                    ) {
                        push(&presentation, &response);
                    }
                    eprintln!("[kernel] S7 history request denied: owner-bound RPC unavailable");
                    continue;
                }
                process_fact(&env, &presentation, &pipeline);
            }
            Err(IpcError::Io(_)) => break, // peer done
            Err(e) => eprintln!("[kernel] dropped bad frame (SEC-041): {e}"),
        }
    }
    if let Some((_, control)) = runtime_asr.take() {
        let _ = control.close();
    }
}

#[cfg(test)]
mod tests {
    use ocp_llm_router::adapter::ReferenceSynthesizer;

    use super::*;

    #[test]
    fn greeting_chat_omits_tools_but_explicit_translator_turn_keeps_skill_route() {
        for greeting in [
            "สวัสดี วันนี้เป็นอย่างไรบ้าง",
            "สวัสดี วันนี้เป็นอย่างไรบ้าง?",
            "สวัสดี ช่วยแนะนำตัวเองหน่อย",
            "ช่วยแนะนำตัวเองหน่อย",
            "สวัสดี",
            "hello",
            "Hello!",
            "Hi how are you?",
        ] {
            assert!(
                is_plain_greeting_without_skill_intent(greeting),
                "{greeting}"
            );
        }
        for skill_request in [
            "ใช้ Skill Thai-English Translator (translate_text) แปลประโยคนี้",
            "สวัสดี แปลข้อความนี้เป็นภาษาอังกฤษ",
            "ช่วยตรวจสอบ Safety Checklist",
            "What is the weather?",
            "สวัสดี วันนี้เป็นอย่างไรบ้าง แล้วช่วยแปลคำนี้",
        ] {
            assert!(
                !is_plain_greeting_without_skill_intent(skill_request),
                "{skill_request}"
            );
        }
    }

    #[test]
    fn semantic_emotion_response_extracts_clean_text_and_bounded_metadata() {
        let raw = r#"{"text":"Great work!","emotion":"excited","intensity":0.72,"gesture":"wave"}"#;
        let (text, semantic) = parse_semantic_emotion_response(raw);
        assert_eq!(text, "Great work!");
        let semantic = semantic.expect("semantic metadata");
        assert_eq!(semantic["schema"], "semantic-emotion/1");
        assert_eq!(semantic["emotion"], "excited");
        assert_eq!(semantic["gesture"], "wave");
        assert_eq!(semantic["intensity"], 0.72);

        let (fallback_text, fallback_semantic) = parse_semantic_emotion_response("plain response");
        assert_eq!(fallback_text, "plain response");
        assert!(fallback_semantic.is_none());

        let (_, invalid) = parse_semantic_emotion_response(
            r#"{"text":"safe","emotion":"run-shell","intensity":9,"gesture":"delete-files"}"#,
        );
        let invalid = invalid.expect("normalized semantic metadata");
        assert_eq!(invalid["emotion"], "neutral");
        assert_eq!(invalid["intensity"], 1.0);
        assert!(invalid["gesture"].is_null());
    }

    #[test]
    fn skill_catalog_change_event_is_identity_only_and_strict() {
        let valid = Envelope::new(
            "ocp.runtime.skill-catalog-changed",
            "runtime",
            json!({
                "schemaVersion": 1,
                "packageId": "skill.phase7-e2e",
                "version": "1.0.0",
                "action": "installed",
            }),
        )
        .expect("valid envelope");
        assert_eq!(skill_catalog_change_action(&valid), Some("installed"));

        for data in [
            json!({"schemaVersion":1,"packageId":"character.bad","version":"1.0.0","action":"installed"}),
            json!({"schemaVersion":1,"packageId":"skill../escape","version":"1.0.0","action":"installed"}),
            json!({"schemaVersion":1,"packageId":"skill.phase7-e2e","version":"","action":"installed"}),
            json!({"schemaVersion":1,"packageId":"skill.phase7-e2e","version":"1.0.0","action":"execute"}),
            json!({"schemaVersion":2,"packageId":"skill.phase7-e2e","version":"1.0.0","action":"installed"}),
        ] {
            let invalid = Envelope::new("ocp.runtime.skill-catalog-changed", "runtime", data)
                .expect("envelope shape remains valid");
            assert!(skill_catalog_change_action(&invalid).is_none());
        }
    }

    #[test]
    fn runtime_memory_companion_id_is_bounded_to_the_existing_id_contract() {
        assert_eq!(
            normalized_runtime_memory_companion_id("").expect("empty id uses default"),
            "default"
        );
        assert_eq!(
            normalized_runtime_memory_companion_id("character.nene-01").expect("safe companion id"),
            "character.nene-01"
        );
        assert!(normalized_runtime_memory_companion_id("../../escape").is_err());
        assert!(normalized_runtime_memory_companion_id("bad id").is_err());
    }

    #[test]
    fn runtime_memory_transport_keeps_conversation_json_valid_when_bounded() {
        let content = json!({
            "kind": "conversation-turn",
            "messageId": "m-1",
            "user": "u".repeat(2000),
            "assistant": "a".repeat(5000),
        })
        .to_string();
        let bounded = bounded_memory_content_for_transport(&content);
        let parsed: serde_json::Value =
            serde_json::from_str(&bounded).expect("bounded turn must remain valid JSON");
        assert_eq!(parsed["kind"], "conversation-turn");
        assert_eq!(parsed["user"].as_str().expect("user").chars().count(), 600);
        assert_eq!(
            parsed["assistant"]
                .as_str()
                .expect("assistant")
                .chars()
                .count(),
            900
        );
    }

    #[test]
    fn explicit_long_term_memory_requires_an_explicit_remember_command() {
        assert_eq!(
            explicit_long_term_fact("จำไว้ว่าฉันชอบชาเขียว").as_deref(),
            Some("ฉันชอบชาเขียว")
        );
        assert_eq!(
            explicit_long_term_fact("Please remember that my preferred editor is VS Code")
                .as_deref(),
            Some("my preferred editor is VS Code")
        );
        assert!(explicit_long_term_fact("ฉันชอบชาเขียว").is_none());
        assert!(explicit_long_term_fact("I remember that meeting clearly").is_none());
    }

    #[test]
    fn runtime_memory_recall_merges_explicit_profile_episodic_and_relationship_context() {
        let mut store = SqliteStore::open_in_memory().expect("memory store");
        let companion_scope = MemoryScope::Companion("default".to_owned());
        store
            .write(
                &runtime_memory_caller(),
                MemoryWriteRequest {
                    scope: companion_scope,
                    content: json!({
                        "kind": "conversation-turn",
                        "messageId": "m-episode",
                        "user": "วันนี้ทำงานต่อ",
                        "assistant": "ได้เลย",
                    })
                    .to_string(),
                    content_type: MemoryContentType::ApplicationJson,
                    sensitive: false,
                    source: "test".to_owned(),
                },
            )
            .expect("episodic write");
        let explicit_id = write_explicit_long_term_memory(
            &mut store,
            "m-explicit",
            "ช่วยจำไว้ว่า project codename คือ Aurora",
        )
        .expect("explicit memory write")
        .expect("explicit memory id");
        let (_, first_count) =
            update_relationship_memory(&mut store, "default", "msg-test", "hello")
                .expect("first relationship update");
        let (_, second_count) = update_relationship_memory(
            &mut store,
            "default",
            "msg-preference",
            "จำไว้ว่าฉันชอบชาเขียว",
        )
        .expect("second relationship update");
        assert_eq!((first_count, second_count), (1, 2));

        let profile = store
            .list(
                &runtime_memory_caller(),
                MemoryListRequest {
                    scope: MemoryScope::UserProfile,
                    after: None,
                    limit: 16,
                },
            )
            .expect("profile list");
        let explicit_record = profile
            .records
            .iter()
            .find(|record| record.id == explicit_id)
            .expect("explicit profile record");
        assert!(
            explicit_record.sensitive,
            "UserProfile memory must stay sensitive"
        );

        let request = Envelope::new(
            "ocp.runtime.memory-recent-requested",
            "test",
            json!({"requestId": "recall-1", "companionId": "default", "limit": 8}),
        )
        .expect("request envelope");
        let mut memory_store = Some(store);
        let response = runtime_memory_recent_response(&request, &mut memory_store)
            .expect("recent memory response");
        assert_eq!(response.data["ok"], true);
        let records = response.data["records"].as_array().expect("records array");
        let parsed = records
            .iter()
            .filter_map(|record| record.get("content").and_then(serde_json::Value::as_str))
            .filter_map(|content| serde_json::from_str::<serde_json::Value>(content).ok())
            .collect::<Vec<_>>();
        assert!(parsed.iter().any(|value| {
            value["kind"] == "explicit-memory" && value["text"] == "project codename คือ Aurora"
        }));
        assert!(parsed
            .iter()
            .any(|value| value["kind"] == "conversation-turn"));
        let relationship = parsed
            .iter()
            .find(|value| value["kind"] == "relationship-state")
            .expect("relationship state");
        assert_eq!(relationship["schemaVersion"], 2);
        assert_eq!(relationship["completedTurnCount"], 2);
        assert_eq!(
            relationship["familiarity"]["provenance"],
            "completed-turn-count-v1"
        );
        assert!(
            relationship["familiarity"]["score"]
                .as_f64()
                .unwrap_or_default()
                > 0.0
        );
        assert!(relationship["trust"]["score"].is_null());
        assert_eq!(relationship["trust"]["provenance"], "not-inferred");
        assert_eq!(relationship["sharedHistoryMilestones"][0]["atTurn"], 1);
        assert_eq!(relationship["learnedPreferences"][0]["text"], "ฉันชอบชาเขียว");
        assert_eq!(
            relationship["learnedPreferences"][0]["sourceMessageId"],
            "msg-preference"
        );
    }

    #[test]
    fn relevant_memory_query_normalization_keeps_topic_terms_and_drops_question_noise() {
        let thai = relevant_memory_queries("project codename อะไร?");
        assert!(!thai.is_empty());
        assert_eq!(thai[0], "project codename");
        assert!(thai.iter().any(|query| query == "project"));
        assert!(thai.iter().any(|query| query == "codename"));

        let english = relevant_memory_queries("What is the project codename?");
        assert!(!english.is_empty());
        assert!(english[0].contains("project"));
        assert!(english[0].contains("codename"));
        assert!(!english[0]
            .split_whitespace()
            .any(|token| token.eq_ignore_ascii_case("what")));
    }

    #[test]
    fn runtime_memory_relevant_recall_finds_older_matching_memory_and_excludes_unrelated_content() {
        let mut store = SqliteStore::open_in_memory().expect("memory store");
        let caller = runtime_memory_caller();
        store
            .write(
                &caller,
                MemoryWriteRequest {
                    scope: MemoryScope::UserProfile,
                    content: json!({
                        "kind": "explicit-memory",
                        "sourceMessageId": "m-old-profile",
                        "text": "project codename คือ Aurora",
                    })
                    .to_string(),
                    content_type: MemoryContentType::ApplicationJson,
                    sensitive: true,
                    source: "test".to_owned(),
                },
            )
            .expect("profile write");
        store
            .write(
                &caller,
                MemoryWriteRequest {
                    scope: MemoryScope::Companion("default".to_owned()),
                    content: json!({
                        "kind": "conversation-turn",
                        "messageId": "m-old-turn",
                        "user": "เราตกลง project codename ไว้ว่า Aurora",
                        "assistant": "รับทราบ Aurora",
                    })
                    .to_string(),
                    content_type: MemoryContentType::ApplicationJson,
                    sensitive: false,
                    source: "test".to_owned(),
                },
            )
            .expect("episodic write");
        store
            .write(
                &caller,
                MemoryWriteRequest {
                    scope: MemoryScope::Companion("default".to_owned()),
                    content: json!({
                        "kind": "conversation-turn",
                        "messageId": "m-unrelated",
                        "user": "ฉันชอบกาแฟดำ",
                        "assistant": "รับทราบเรื่องกาแฟ",
                    })
                    .to_string(),
                    content_type: MemoryContentType::ApplicationJson,
                    sensitive: false,
                    source: "test".to_owned(),
                },
            )
            .expect("unrelated write");

        let request = Envelope::new(
            "ocp.runtime.memory-relevant-requested",
            "test",
            json!({
                "requestId": "relevant-1",
                "companionId": "default",
                "query": "project codename อะไร?",
                "maxExcerpts": 4,
            }),
        )
        .expect("request envelope");
        let mut memory_store = Some(store);
        let response = runtime_memory_relevant_response(&request, &mut memory_store)
            .expect("relevant response");
        assert_eq!(response.data["ok"], true);
        assert_eq!(response.data["query"], "project codename");
        let excerpts = response.data["excerpts"]
            .as_array()
            .expect("excerpts array");
        assert!(!excerpts.is_empty());
        assert!(excerpts.len() <= 4);
        let contents = excerpts
            .iter()
            .filter_map(|entry| entry.get("excerpt").and_then(serde_json::Value::as_str))
            .collect::<Vec<_>>();
        assert!(contents.iter().any(|content| content.contains("Aurora")));
        assert!(contents.iter().all(|content| !content.contains("กาแฟดำ")));
    }

    #[test]
    fn live_voice_relevant_recall_latency_probe_stays_inside_text_ai_budget() {
        let mut store = SqliteStore::open_in_memory().expect("memory store");
        let caller = runtime_memory_caller();
        for index in 0..64 {
            let content = if index == 7 {
                json!({
                    "kind": "conversation-turn",
                    "messageId": format!("m-{index}"),
                    "user": "project codename คือ Aurora",
                    "assistant": "รับทราบ Aurora",
                })
            } else {
                json!({
                    "kind": "conversation-turn",
                    "messageId": format!("m-{index}"),
                    "user": format!("unrelated bounded memory sample {index}"),
                    "assistant": "ok",
                })
            };
            store
                .write(
                    &caller,
                    MemoryWriteRequest {
                        scope: MemoryScope::Companion("default".to_owned()),
                        content: content.to_string(),
                        content_type: MemoryContentType::ApplicationJson,
                        sensitive: false,
                        source: "live-voice-recall-bench".to_owned(),
                    },
                )
                .expect("benchmark memory write");
        }

        let request = Envelope::new(
            "ocp.runtime.memory-relevant-requested",
            "test",
            json!({
                "requestId": "live-voice-recall-bench",
                "companionId": "default",
                "query": "project codename อะไร",
                "maxExcerpts": 4,
            }),
        )
        .expect("benchmark request");
        let mut memory_store = Some(store);

        for _ in 0..3 {
            let response = runtime_memory_relevant_response(&request, &mut memory_store)
                .expect("warmup response");
            assert_eq!(response.data["ok"], true);
        }

        let mut samples_us = Vec::with_capacity(32);
        for _ in 0..32 {
            let started = Instant::now();
            let response = runtime_memory_relevant_response(&request, &mut memory_store)
                .expect("benchmark response");
            samples_us.push(started.elapsed().as_micros() as u64);
            assert_eq!(response.data["ok"], true);
            assert!(response.data["excerpts"]
                .as_array()
                .is_some_and(|items| !items.is_empty()));
        }
        samples_us.sort_unstable();
        let percentile = |pct: usize| -> u64 {
            let index = ((samples_us.len() - 1) * pct).div_ceil(100);
            samples_us[index.min(samples_us.len() - 1)]
        };
        let p50_us = percentile(50);
        let p95_us = percentile(95);
        let max_us = *samples_us.last().unwrap_or(&0);
        println!(
            "[LIVE-VOICE-RECALL-BENCH] recent_context_extra_lookup_ms=0 relevant_p50_ms={:.3} relevant_p95_ms={:.3} relevant_max_ms={:.3} text_ai_budget_ms=80 decision=keep-recent-context-only",
            p50_us as f64 / 1000.0,
            p95_us as f64 / 1000.0,
            max_us as f64 / 1000.0,
        );
        assert!(
            p95_us < 80_000,
            "local relevant recall exceeded the existing 80ms text-AI fallback budget: p95={p95_us}us"
        );
    }

    #[test]
    fn relevant_memory_query_normalization_removes_question_noise() {
        let thai = relevant_memory_queries("project codename อะไร");
        assert_eq!(thai.first().map(String::as_str), Some("project codename"));

        let english = relevant_memory_queries("What is my preferred editor?");
        assert_eq!(
            english.first().map(String::as_str),
            Some("my preferred editor")
        );
        assert!(english
            .iter()
            .any(|query| query.eq_ignore_ascii_case("preferred")));
        assert!(english
            .iter()
            .any(|query| query.eq_ignore_ascii_case("editor")));
    }

    #[test]
    fn relevant_memory_recall_finds_deep_profile_and_token_fallback_context() {
        let mut store = SqliteStore::open_in_memory().expect("memory store");
        write_explicit_long_term_memory(
            &mut store,
            "m-project",
            "จำไว้ว่า project codename คือ Aurora",
        )
        .expect("project memory write")
        .expect("project memory id");
        store
            .write(
                &runtime_memory_caller(),
                MemoryWriteRequest {
                    scope: MemoryScope::Companion("default".to_owned()),
                    content: json!({
                        "kind": "conversation-turn",
                        "messageId": "m-music",
                        "user": "I like LoFi music while working",
                        "assistant": "Noted",
                    })
                    .to_string(),
                    content_type: MemoryContentType::ApplicationJson,
                    sensitive: false,
                    source: "test".to_owned(),
                },
            )
            .expect("music turn write");

        let project_request = Envelope::new(
            "ocp.runtime.memory-relevant-requested",
            "test",
            json!({
                "requestId": "rel-project",
                "companionId": "default",
                "query": "project codename อะไร",
                "maxExcerpts": 4,
            }),
        )
        .expect("project recall request");
        let mut memory_store = Some(store);
        let project_response =
            runtime_memory_relevant_response(&project_request, &mut memory_store)
                .expect("project recall response");
        let project_excerpts = project_response.data["excerpts"]
            .as_array()
            .expect("project excerpts");
        assert!(project_excerpts.iter().any(|excerpt| {
            excerpt
                .get("excerpt")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|content| content.contains("Aurora"))
        }));

        let music_request = Envelope::new(
            "ocp.runtime.memory-relevant-requested",
            "test",
            json!({
                "requestId": "rel-music",
                "companionId": "default",
                "query": "What music do I like?",
                "maxExcerpts": 4,
            }),
        )
        .expect("music recall request");
        let music_response = runtime_memory_relevant_response(&music_request, &mut memory_store)
            .expect("music recall response");
        let music_excerpts = music_response.data["excerpts"]
            .as_array()
            .expect("music excerpts");
        assert!(music_excerpts.iter().any(|excerpt| {
            excerpt
                .get("excerpt")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|content| content.contains("LoFi music"))
        }));
    }

    #[test]
    fn expected_runtime_disconnect_classifies_normal_pipe_closure() {
        for error in [
            IpcError::Io(std::io::Error::from(std::io::ErrorKind::BrokenPipe)),
            IpcError::Io(std::io::Error::from(std::io::ErrorKind::ConnectionReset)),
            IpcError::Io(std::io::Error::from(std::io::ErrorKind::ConnectionAborted)),
            IpcError::Io(std::io::Error::from(std::io::ErrorKind::NotConnected)),
            IpcError::Io(std::io::Error::from(std::io::ErrorKind::UnexpectedEof)),
            IpcError::Io(std::io::Error::from_raw_os_error(109)),
            IpcError::Io(std::io::Error::from_raw_os_error(232)),
            IpcError::Io(std::io::Error::from_raw_os_error(233)),
        ] {
            assert!(is_expected_runtime_disconnect(&error));
        }

        assert!(!is_expected_runtime_disconnect(&IpcError::Io(
            std::io::Error::from(std::io::ErrorKind::PermissionDenied),
        )));
        assert!(!is_expected_runtime_disconnect(
            &IpcError::HandshakeRejected
        ));
    }

    #[test]
    fn failed_asr_session_drops_followup_audio_and_end_without_masking_other_errors() {
        let audio = Envelope::new(
            "ocp.runtime.asr-audio",
            "runtime",
            json!({"sessionId": "voice-qa-1", "sampleRate": 16000, "pcmBase64": "AQABAA=="}),
        )
        .expect("valid audio envelope");
        let end = Envelope::new(
            "ocp.runtime.asr-end",
            "runtime",
            json!({"sessionId": "voice-qa-1"}),
        )
        .expect("valid end envelope");
        assert!(is_failed_asr_followup(&audio, Some("voice-qa-1")));
        assert!(is_failed_asr_followup(&end, Some("voice-qa-1")));
        assert!(!is_failed_asr_followup(&audio, Some("voice-qa-2")));
        assert!(!is_failed_asr_followup(&audio, None));
        let malformed = Envelope::new(
            "ocp.runtime.asr-audio",
            "runtime",
            json!({"sessionId": "invalid session id"}),
        )
        .expect("envelope with invalid session ID");
        assert!(!is_failed_asr_followup(&malformed, Some("voice-qa-1")));
    }

    #[test]
    fn voice_route_diagnostics_distinguish_cloud_failures_from_explicit_local_voice() {
        let unreachable = vec![
            "PROVIDER gemini-tts-primary: Available -> Failed (Unreachable)".to_owned(),
            "PROVIDER gemini-tts-fallback: Available -> Failed (Unreachable)".to_owned(),
        ];
        assert_eq!(
            runtime_voice_route_reason(
                "สวัสดีค่ะ",
                "profile:female:adult",
                "auto",
                true,
                &unreachable
            ),
            "dns-unreachable"
        );
        assert_eq!(
            runtime_voice_route_reason("สวัสดีค่ะ", "profile:female:adult", "gemini", false, &[]),
            "provider-credential-required"
        );
        let local_reason =
            runtime_voice_route_reason("สวัสดีค่ะ", "profile:female:adult", "system", false, &[]);
        assert!(
            matches!(
                local_reason,
                "local-voice-not-installed" | "tts-unavailable"
            ),
            "explicit system voice must remain a bounded local diagnostic, got {local_reason}"
        );
        assert_eq!(
            runtime_voice_route_reason(
                "สวัสดีค่ะ",
                "profile:female:adult",
                "auto",
                true,
                &["PROVIDER gemini-tts-primary: Available -> Failed (AuthFailed)".to_owned()],
            ),
            "provider-auth-failed"
        );
        assert_eq!(
            runtime_voice_route_reason(
                "สวัสดีค่ะ",
                "profile:female:adult",
                "auto",
                true,
                &["PROVIDER gemini-tts-primary: Available -> Failed (QuotaExceeded)".to_owned()],
            ),
            "provider-quota-exceeded"
        );
        assert_eq!(
            runtime_voice_route_reason(
                "สวัสดีค่ะ",
                "profile:female:adult",
                "auto",
                true,
                &["PROVIDER gemini-tts-primary: Available -> Degraded (RateLimited)".to_owned()],
            ),
            "provider-rate-limited"
        );
        for (provider_error, expected_reason) in [
            ("InvalidRequest", "provider-invalid-request"),
            ("InvalidResponse", "provider-invalid-response"),
            ("ElevatedErrorRate", "provider-service-error"),
            ("Timeout", "provider-service-error"),
        ] {
            assert_eq!(
                runtime_voice_route_reason(
                    "hello",
                    "profile:female:adult",
                    "auto",
                    true,
                    &[format!(
                        "PROVIDER gemini-tts-primary: Available -> Failed ({provider_error})"
                    )],
                ),
                expected_reason,
            );
        }
    }

    #[test]
    fn autonomous_surface_locomotion_contract_is_narrowly_allowlisted() {
        let request = serde_json::json!({
            "schemaVersion": 1,
            "companionId": "default",
            "action": "walk-left",
            "edgeBehavior": "stop-at-edge",
            "source": "offline-presence",
        });
        assert!(matches!(
            parse_autonomous_movement_request(&request),
            Some((
                "default",
                CompanionMovementCommand::WalkLeft {
                    edge_behavior: WalkEdgeBehavior::StopAtEdge
                }
            ))
        ));
        let climb = serde_json::json!({
            "schemaVersion": 1,
            "companionId": "default",
            "action": "climb-up",
            "edgeBehavior": "stop-at-edge",
            "source": "offline-presence",
        });
        assert!(matches!(
            parse_autonomous_movement_request(&climb),
            Some(("default", CompanionMovementCommand::ClimbUp))
        ));
        for (action, expected) in [
            ("hang-left", CompanionMovementCommand::HangLeft),
            ("hang-right", CompanionMovementCommand::HangRight),
            ("hang-to-center", CompanionMovementCommand::HangToCenter),
            ("hang-to-far-edge", CompanionMovementCommand::HangToFarEdge),
            (
                "hang-to-climb-down-edge",
                CompanionMovementCommand::HangToClimbDownEdge,
            ),
            ("climb-down", CompanionMovementCommand::ClimbDown),
            ("detach", CompanionMovementCommand::Detach),
            (
                "teleport-current-monitor",
                CompanionMovementCommand::TeleportCurrentMonitor,
            ),
            ("stop", CompanionMovementCommand::Stop),
        ] {
            let request = serde_json::json!({
                "schemaVersion": 1,
                "companionId": "default",
                "action": action,
                "edgeBehavior": "stop-at-edge",
                "source": "offline-presence",
            });
            assert_eq!(
                parse_autonomous_movement_request(&request),
                Some(("default", expected))
            );
        }
        for action in ["transfer-ledge", "jump-left"] {
            let request = serde_json::json!({
                "schemaVersion": 1,
                "companionId": "default",
                "action": action,
                "edgeBehavior": "stop-at-edge",
                "source": "offline-presence",
            });
            assert!(parse_autonomous_movement_request(&request).is_none());
        }
    }

    #[test]
    fn a_signed_character_package_is_verified_and_extracted_for_the_runtime() {
        use ocp_package_builder::{build, AssetInput, BuildRequest, PackageIdentity, PackageType};

        // Sign with the SAME dev seed `demo_trust()` trusts (and pack_character
        // uses), so the load-time signature check passes.
        let key = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let character_json = br#"{"schema":"character/1","name":"Aiko","renderer":"sprite-sheet-2d","sprites":[{"id":"body","path":"assets/sprite.png","frameSize":[96,96]}],"animations":{"idle":{"frames":[0,1],"fps":2,"loop":true}}}"#.to_vec();
        let request = BuildRequest {
            identity: PackageIdentity {
                id: "character.aiko".to_owned(),
                package_type: PackageType::Character,
                version: "1.0.0".to_owned(),
                publisher_id: "ocp.demo".to_owned(),
                key_id: "ed25519:demo-1".to_owned(),
                license: "CC-BY-4.0".to_owned(),
                entry: "assets/character.json".to_owned(),
            },
            asset_paths: vec![
                "assets/character.json".to_owned(),
                "assets/sprite.png".to_owned(),
            ],
            assets: vec![
                AssetInput {
                    path: "assets/character.json".to_owned(),
                    bytes: character_json,
                },
                AssetInput {
                    path: "assets/sprite.png".to_owned(),
                    bytes: b"\x89PNG\r\n\x1a\n".to_vec(),
                },
            ],
        };
        let ocp = build(&request, &key).expect("the demo package builds");

        let dir = tempfile::tempdir().expect("temp character dir");
        let character =
            extract_character_package(&ocp, dir.path()).expect("a signed package extracts");

        assert_eq!(character.name, "Aiko");
        assert_eq!(character.source_schema, "character/1");
        assert!(
            dir.path().join("character.json").exists(),
            "the entry lands at the runtime's fixed path"
        );
        assert!(
            dir.path().join("assets/sprite.png").exists(),
            "other assets keep their in-package path so the entry's refs resolve"
        );
    }

    #[test]
    fn a_signed_character_v2_package_exposes_its_canonical_body_profile() {
        use ocp_package_builder::{build, AssetInput, BuildRequest, PackageIdentity, PackageType};

        let key = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let character_json = br#"{
          "schema":"character/2",
          "id":"character.aiko-v2",
          "version":"2.0.0",
          "name":"Aiko V2",
          "renderer":"sprite-sheet-2d",
          "runtimeCompatibility":{"minimumRuntimeVersion":"0.1.0"},
          "capabilities":{"basicWalk":true,"jump":true},
          "bodyProfile":{
            "logicalSize":[128,128],
            "collisionHalfExtents":[48,62],
            "feetAnchor":[0.5,1.0]
          },
          "presentationProfile":{
            "baseScale":1.0,
            "minimumUserScale":0.5,
            "maximumUserScale":2.0
          },
          "sprites":[{"id":"body","path":"assets/sprite.png","frameSize":[96,96]}],
          "animations":{"idle":{"sprite":"body","frames":[0,1],"fps":2,"loop":true}}
        }"#
        .to_vec();
        let request = BuildRequest {
            identity: PackageIdentity {
                id: "character.aiko-v2".to_owned(),
                package_type: PackageType::Character,
                version: "2.0.0".to_owned(),
                publisher_id: "ocp.demo".to_owned(),
                key_id: "ed25519:demo-1".to_owned(),
                license: "CC-BY-4.0".to_owned(),
                entry: "assets/character.json".to_owned(),
            },
            asset_paths: vec![
                "assets/character.json".to_owned(),
                "assets/sprite.png".to_owned(),
            ],
            assets: vec![
                AssetInput {
                    path: "assets/character.json".to_owned(),
                    bytes: character_json,
                },
                AssetInput {
                    path: "assets/sprite.png".to_owned(),
                    bytes: b"\x89PNG\r\n\x1a\n".to_vec(),
                },
            ],
        };
        let ocp = build(&request, &key).expect("the signed character/2 package builds");

        let dir = tempfile::tempdir().expect("temp character dir");
        let character = extract_character_package(&ocp, dir.path()).expect("character/2 extracts");

        assert_eq!(character.source_schema, "character/2");
        assert_eq!(character.id.as_deref(), Some("character.aiko-v2"));
        assert_eq!(character.body_profile.collision_half_extents, [48.0, 62.0]);
        assert_eq!(
            character.collision_feet_from_center([640.0, 850.0]),
            [640.0, 912.0]
        );
    }

    #[test]
    fn a_signed_character_v3_package_exposes_preview_audio_and_effect_profiles() {
        use ocp_package_builder::{build, AssetInput, BuildRequest, PackageIdentity, PackageType};

        let key = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let character_json = br#"{
          "schema":"character/3",
          "id":"character.sabai-v3",
          "version":"3.0.0",
          "name":"Sabai V3",
          "renderer":"sprite-sheet-2d",
          "runtimeCompatibility":{"minimumRuntimeVersion":"0.1.0"},
          "bodyProfile":{
            "logicalSize":[128,128],
            "collisionHalfExtents":[42,62],
            "feetAnchor":[0.5,1.0]
          },
          "presentation":{"preview":{"path":"assets/preview.png"}},
          "voiceProfile":{"presentation":"female","age":"adult","thaiSpeechStyle":"feminine"},
          "sprites":[{"id":"idle","path":"assets/idle.png","frameSize":[512,512]}],
          "animations":{"idle":{"sprite":"idle","frames":[0],"fps":8,"loop":true}},
          "audioProfile":{
            "clips":[{"id":"sfx_happy","path":"assets/audio/happy.wav","loop":false,"gainDb":-3}],
            "bindings":{"happy":{"clip":"sfx_happy","start":"animation-start"}}
          },
          "effectsProfile":{
            "effects":[{
              "id":"aura","type":"sprite-sheet","path":"assets/effects/aura.png",
              "frameSize":[512,512],"fps":12,"frames":24,"loop":true,
              "layer":"behind-character","anchor":"body-center","scale":1.0,"offset":[0,0]
            }],
            "bindings":{"aura":{"effect":"aura"}},
            "teleport":{"mode":"runtime-default","effectId":"portal.blue","anchor":"below-feet","scale":1.0,"offset":[0,0]}
          }
        }"#
        .to_vec();
        let asset_paths = vec![
            "assets/character.json".to_owned(),
            "assets/idle.png".to_owned(),
            "assets/preview.png".to_owned(),
            "assets/audio/happy.wav".to_owned(),
            "assets/effects/aura.png".to_owned(),
        ];
        let assets = vec![
            AssetInput {
                path: "assets/character.json".to_owned(),
                bytes: character_json,
            },
            AssetInput {
                path: "assets/idle.png".to_owned(),
                bytes: b"PNG-IDLE".to_vec(),
            },
            AssetInput {
                path: "assets/preview.png".to_owned(),
                bytes: b"PNG-PREVIEW".to_vec(),
            },
            AssetInput {
                path: "assets/audio/happy.wav".to_owned(),
                bytes: b"RIFF-WAV".to_vec(),
            },
            AssetInput {
                path: "assets/effects/aura.png".to_owned(),
                bytes: b"PNG-AURA".to_vec(),
            },
        ];
        let request = BuildRequest {
            identity: PackageIdentity {
                id: "character.sabai-v3".to_owned(),
                package_type: PackageType::Character,
                version: "3.0.0".to_owned(),
                publisher_id: "ocp.demo".to_owned(),
                key_id: "ed25519:demo-1".to_owned(),
                license: "Private-Test".to_owned(),
                entry: "assets/character.json".to_owned(),
            },
            asset_paths,
            assets,
        };
        let ocp = build(&request, &key).expect("the signed character/3 package builds");
        let dir = tempfile::tempdir().expect("temp character dir");
        let character = extract_character_package(&ocp, dir.path()).expect("character/3 extracts");

        assert_eq!(character.source_schema, "character/3");
        assert_eq!(character.id.as_deref(), Some("character.sabai-v3"));
        assert_eq!(
            character
                .presentation
                .as_ref()
                .and_then(|value| value.preview.as_ref())
                .map(|value| value.path.as_str()),
            Some("assets/preview.png")
        );
        assert_eq!(
            character
                .audio_profile
                .as_ref()
                .map(|value| value.clips.len()),
            Some(1)
        );
        assert_eq!(
            character
                .effects_profile
                .as_ref()
                .map(|value| value.effects.len()),
            Some(1)
        );
        assert!(dir.path().join("assets/preview.png").exists());
        assert!(dir.path().join("assets/audio/happy.wav").exists());
        assert!(dir.path().join("assets/effects/aura.png").exists());
    }

    #[test]
    fn a_tampered_or_untrusted_package_is_rejected_not_extracted() {
        // Random bytes are not a valid signed .ocp -> extraction fails, and the
        // runtime is left to its placeholder (load_character_package logs + continues).
        let dir = tempfile::tempdir().expect("temp character dir");
        assert!(extract_character_package(b"not an ocp archive", dir.path()).is_err());
        assert!(!dir.path().join("character.json").exists());
    }

    /// The kernel AI slice's contract with the runtime: `/speech` routes through
    /// the hosted `tts` chain and the synthesized clip is on disk **at the exact
    /// path the runtime bridge derives from `audioRef.id`** before the
    /// `speech-requested` event is even sent. Uses the deterministic reference
    /// synthesizer (no OS voice in unit tests) and a temp audio dir; the real
    /// binary swaps in `WindowsSynthesizer` and the shared `audio_dir()` — the
    /// wiring under test (`build_tts_router` + `synthesize_speech_request` +
    /// the file-backed store) is identical.
    #[test]
    fn speech_routes_through_tts_and_writes_the_clip_to_the_shared_audio_dir() {
        let dir = tempfile::tempdir().expect("temp audio dir");
        let store = Arc::new(AudioStore::with_dir(dir.path()).expect("file-backed audio store"));
        // No gemini key in the unit test -> OS-voice-only chain, with the
        // deterministic reference synth standing in for the OS voice.
        let mut router = build_voice_router(
            Arc::clone(&store),
            Box::new(ReferenceSynthesizer::new()),
            None,
            VoiceGender::default(),
        );

        let env = synthesize_speech_request(
            &mut router,
            &store,
            &SpeakRequest {
                companion_id: "default".to_owned(),
                correlation_id: uuid::Uuid::now_v7(),
                text: "hello from the kernel".to_owned(),
                subtitle: true,
                interruptible: true,
                voice_id: None,
            },
        );

        assert_eq!(env.event_type, "ocp.behavior.speech-requested");
        assert_eq!(
            env.data["companionId"],
            json!("default"),
            "the demo companion is addressed by its §8.1 string id, not a uuid"
        );
        let audio = &env.data["audioRef"];
        assert!(
            !audio.is_null(),
            "the hosted tts chain served the request, so an audioRef rides the event"
        );

        // The runtime bridge's `audio_clip_path` joins the shared dir with
        // `<audioRef.id>.wav`; reproduce that join and require the file to
        // already exist — this is the whole file-backed transport contract.
        let id = uuid::Uuid::parse_str(audio["id"].as_str().unwrap()).unwrap();
        let expected = dir.path().join(format!("{id}.wav"));
        assert!(
            expected.exists(),
            "the clip the runtime will read must already be on disk at {expected:?}"
        );
    }

    #[test]
    fn runtime_cloud_ai_rejects_insecure_base_url_before_using_credential() {
        let request = Envelope::new(
            "ocp.runtime.ai-requested",
            "runtime",
            json!({
                "schemaVersion": 1,
                "messageId": "msg-cloud-http",
                "prompt": "hello",
                "providerId": "openai-compatible",
                "baseUrl": "http://example.invalid/v1",
                "model": "test-model",
                "timeoutSeconds": 5
            }),
        )
        .expect("valid cloud AI request");
        let response = runtime_cloud_ai_request_to_response_with_credential(
            &request,
            Some("credential-that-must-never-be-sent-over-http"),
        )
        .expect("insecure URL still returns a failure response");
        assert_eq!(response.event_type, "ocp.runtime.ai-response");
        assert_eq!(response.correlation_id, Some(request.id));
        assert_eq!(response.data["ok"], json!(false));
        assert_eq!(
            response.data["error"],
            json!("OpenAI-compatible cloud Base URL must use HTTPS")
        );
    }

    #[test]
    fn runtime_cloud_ai_request_without_credential_fails_safely_and_keeps_correlation() {
        let request = Envelope::new(
            "ocp.runtime.ai-requested",
            "runtime",
            json!({
                "schemaVersion": 1,
                "messageId": "msg-cloud",
                "prompt": "hello",
                "providerId": "openai-compatible",
                "baseUrl": "https://example.invalid/v1",
                "model": "test-model",
                "timeoutSeconds": 5
            }),
        )
        .expect("valid cloud AI request");
        let response = runtime_cloud_ai_request_to_response_with_credential(&request, None)
            .expect("missing credential still returns a failure response");
        assert_eq!(response.event_type, "ocp.runtime.ai-response");
        assert_eq!(response.correlation_id, Some(request.id));
        assert_eq!(response.data["ok"], json!(false));
        assert_eq!(
            response.data["error"],
            json!("OpenAI-compatible API key is not configured")
        );
    }

    #[test]
    fn runtime_gemini_voice_without_key_never_silently_falls_back_to_windows() {
        let dir = tempfile::tempdir().expect("temp audio dir");
        let store = Arc::new(AudioStore::with_dir(dir.path()).expect("file-backed audio store"));
        let request = Envelope::new(
            "ocp.runtime.tts-requested",
            "runtime",
            json!({
                "schemaVersion": 1,
                "messageId": "msg-cloud-only",
                "chunkIndex": 0,
                "text": "สวัสดีค่ะ",
                "voice": "profile:female:adult",
                "providerId": "gemini",
                "modelId": "gemini-3.1-flash-tts-preview",
                "final": true,
                "companionId": "default"
            }),
        )
        .expect("valid runtime tts request");

        let speech = runtime_tts_request_to_speech_with_synth(
            &request,
            &store,
            &None,
            Box::new(ReferenceSynthesizer::new()),
        )
        .expect("runtime TTS request should degrade to subtitle envelope");

        assert!(speech.data["audioRef"].is_null());
        assert_eq!(
            speech.data["routeReason"],
            json!("provider-credential-required")
        );
    }

    #[test]
    fn runtime_gemini_voice_never_falls_back_to_windows_without_a_credential() {
        let dir = tempfile::tempdir().expect("temp audio dir");
        let store = Arc::new(AudioStore::with_dir(dir.path()).expect("file-backed audio store"));
        let request = Envelope::new(
            "ocp.runtime.tts-requested",
            "runtime",
            json!({
                "schemaVersion": 1,
                "messageId": "msg-cloud-no-key",
                "chunkIndex": 0,
                "text": "สวัสดีค่ะ",
                "voice": "profile:female:adult",
                "providerId": "gemini",
                "modelId": "gemini-3.1-flash-tts-preview",
                "final": true,
                "companionId": "default"
            }),
        )
        .expect("valid runtime tts request");

        let speech = runtime_tts_request_to_speech_with_synth(
            &request,
            &store,
            &None,
            Box::new(ReferenceSynthesizer::new()),
        )
        .expect("runtime TTS request should still produce a subtitle-only envelope");

        assert!(
            speech.data["audioRef"].is_null(),
            "auto/cloud voice must not silently invoke Windows fallback"
        );
        assert_eq!(
            speech.data["routeReason"],
            json!("provider-credential-required")
        );
        assert!(
            store.is_empty(),
            "no local synth audio should be written for automatic cloud voice"
        );
    }

    #[test]
    fn runtime_gemini_voice_without_credential_does_not_invoke_windows_fallback() {
        let dir = tempfile::tempdir().expect("temp audio dir");
        let store = Arc::new(AudioStore::with_dir(dir.path()).expect("file-backed audio store"));
        let request = Envelope::new(
            "ocp.runtime.tts-requested",
            "runtime",
            json!({
                "schemaVersion": 1,
                "messageId": "msg-cloud-no-key",
                "chunkIndex": 0,
                "text": "สวัสดีค่ะ",
                "voice": "profile:female:adult",
                "providerId": "gemini",
                "modelId": gemini_tts::STREAMING_MODEL,
                "final": true,
                "companionId": "default"
            }),
        )
        .expect("valid runtime tts request");

        let speech = runtime_tts_request_to_speech_with_synth(
            &request,
            &store,
            &None,
            Box::new(ReferenceSynthesizer::new()),
        )
        .expect("runtime TTS request should still produce a subtitle envelope");

        assert!(
            speech.data["audioRef"].is_null(),
            "auto cloud mode must not invoke the injected local/Windows synthesizer without explicit user selection"
        );
        assert_eq!(
            speech.data["routeReason"],
            json!("provider-credential-required")
        );
        assert!(
            store.is_empty(),
            "no local fallback audio may be synthesized"
        );
    }

    #[test]
    fn runtime_auto_without_cloud_credential_uses_system_voice() {
        let dir = tempfile::tempdir().expect("temp audio dir");
        let store = Arc::new(AudioStore::with_dir(dir.path()).expect("file-backed audio store"));
        let request = Envelope::new(
            "ocp.runtime.tts-requested",
            "runtime",
            json!({
                "schemaVersion": 1,
                "messageId": "msg-auto-offline",
                "chunkIndex": 0,
                "text": "สวัสดีค่ะ",
                "voice": "profile:female:adult",
                "providerId": "auto",
                "modelId": gemini_tts::DEFAULT_MODEL,
                "final": true,
                "companionId": "default"
            }),
        )
        .expect("valid runtime TTS request");

        let speech = runtime_tts_request_to_speech_with_synth(
            &request,
            &store,
            &None,
            Box::new(ReferenceSynthesizer::new()),
        )
        .expect("auto should synthesize through the local fallback");
        assert!(
            !speech.data["audioRef"].is_null(),
            "Auto without Gemini credentials should use the injected Windows fallback"
        );
        assert!(
            !store.is_empty(),
            "auto fallback must persist playable audio"
        );
    }

    #[test]
    fn runtime_explicit_gemini_registers_no_system_tail() {
        let dir = tempfile::tempdir().expect("temp audio dir");
        let store = Arc::new(AudioStore::with_dir(dir.path()).expect("file-backed audio store"));
        let router = build_runtime_voice_router_for_voice_setting(
            store,
            Box::new(ReferenceSynthesizer::new()),
            Some("test-gemini-key".to_owned()),
            "profile:female:adult",
            gemini_tts::DEFAULT_MODEL,
            "gemini",
        );
        assert!(router.health("gemini-tts-primary").is_some());
        assert!(
            router.health("os-tts").is_none(),
            "explicit Cloud must not fall back to Windows"
        );
    }

    #[test]
    fn runtime_auto_cloud_voice_registers_windows_fallback_tail() {
        let dir = tempfile::tempdir().expect("temp audio dir");
        let store = Arc::new(AudioStore::with_dir(dir.path()).expect("file-backed audio store"));
        let router = build_runtime_voice_router_for_voice_setting(
            store,
            Box::new(ReferenceSynthesizer::new()),
            Some("test-gemini-key".to_owned()),
            "profile:female:adult",
            gemini_tts::STREAMING_MODEL,
            "auto",
        );

        assert!(router.health("gemini-tts-primary").is_some());
        assert!(router.health("gemini-tts-fallback").is_some());
        assert!(
            router.health("os-tts").is_some(),
            "automatic cloud voice must keep Windows TTS as the deterministic final fallback"
        );
    }

    #[test]
    fn runtime_tts_defaults_to_quality_whole_clip_delivery() {
        let request = Envelope::new(
            "ocp.runtime.tts-requested",
            "runtime",
            json!({
                "schemaVersion": 1,
                "text": "quality first",
                "providerId": "auto",
                "modelId": gemini_tts::STREAMING_MODEL
            }),
        )
        .expect("valid runtime tts request");
        assert!(
            !runtime_tts_streaming_requested(&request),
            "streaming must be opt-in so normal Read aloud/Auto Speak use the stable whole-clip path"
        );
    }

    #[test]
    fn runtime_tts_streaming_remains_available_as_explicit_experimental_delivery() {
        let request = Envelope::new(
            "ocp.runtime.tts-requested",
            "runtime",
            json!({
                "schemaVersion": 1,
                "text": "low latency",
                "providerId": "auto",
                "modelId": gemini_tts::STREAMING_MODEL,
                "deliveryMode": "streaming"
            }),
        )
        .expect("valid runtime tts request");
        assert!(runtime_tts_streaming_requested(&request));
    }

    #[test]
    fn runtime_chat_tts_request_reuses_kernel_voice_pipeline_and_preserves_correlation() {
        let dir = tempfile::tempdir().expect("temp audio dir");
        let store = Arc::new(AudioStore::with_dir(dir.path()).expect("file-backed audio store"));
        let request = Envelope::new(
            "ocp.runtime.tts-requested",
            "runtime",
            json!({
                "schemaVersion": 1,
                "messageId": "msg-live",
                "chunkIndex": 2,
                "text": "hello from chat",
                "voice": "female",
                "providerId": "system",
                "modelId": "gemini-2.5-flash-preview-tts",
                "final": true,
                "companionId": "default"
            }),
        )
        .expect("valid runtime tts request");

        let speech = runtime_tts_request_to_speech_with_synth(
            &request,
            &store,
            &None,
            Box::new(ReferenceSynthesizer::new()),
        )
        .expect("runtime TTS request should produce speech envelope");

        assert_eq!(speech.event_type, "ocp.behavior.speech-requested");
        assert_eq!(speech.correlation_id, Some(request.id));
        assert_eq!(speech.data["text"], json!("hello from chat"));
        assert_eq!(speech.data["companionId"], json!("default"));
        assert_eq!(speech.data["messageId"], json!("msg-live"));
        assert_eq!(speech.data["chunkIndex"], json!(2));
        assert_eq!(speech.data["final"], json!(true));
        assert!(
            !speech.data["audioRef"].is_null(),
            "runtime chat TTS must use the same file-backed audio transport"
        );
    }

    #[test]
    fn runtime_gemini_voice_without_cloud_credential_never_uses_local_fallback() {
        let dir = tempfile::tempdir().expect("temp audio dir");
        let store = Arc::new(AudioStore::with_dir(dir.path()).expect("file-backed audio store"));
        let request = Envelope::new(
            "ocp.runtime.tts-requested",
            "runtime",
            json!({
                "schemaVersion": 1,
                "messageId": "msg-cloud-only",
                "chunkIndex": 0,
                "text": "cloud voice only",
                "voice": "profile:female:adult",
                "providerId": "gemini",
                "modelId": "gemini-3.1-flash-tts-preview",
                "final": true,
                "companionId": "default"
            }),
        )
        .expect("valid runtime tts request");

        let speech = runtime_tts_request_to_speech_with_synth(
            &request,
            &store,
            &None,
            Box::new(ReferenceSynthesizer::new()),
        )
        .expect("runtime TTS request should still produce a subtitle envelope");

        assert!(
            speech.data["audioRef"].is_null(),
            "auto cloud voice must not use the injected local synthesizer"
        );
        assert_eq!(
            speech.data["routeReason"],
            json!("provider-credential-required")
        );
        assert!(
            store.is_empty(),
            "no local audio may be synthesized without explicit system selection"
        );
    }

    #[test]
    fn runtime_gemini_voice_without_credential_ignores_injected_local_synth() {
        let dir = tempfile::tempdir().expect("temp audio dir");
        let store = Arc::new(AudioStore::with_dir(dir.path()).expect("file-backed audio store"));
        let request = Envelope::new(
            "ocp.runtime.tts-requested",
            "runtime",
            json!({
                "schemaVersion": 1,
                "messageId": "msg-cloud-no-key",
                "chunkIndex": 0,
                "text": "สวัสดีค่ะ",
                "voice": "profile:female:adult",
                "providerId": "gemini",
                "modelId": gemini_tts::STREAMING_MODEL,
                "final": true,
                "companionId": "default"
            }),
        )
        .expect("valid runtime tts request");

        // A working local synthesizer is deliberately injected. Missing cloud
        // credentials are a configuration error, not a provider outage, so
        // `auto` must surface the credential requirement instead of hiding it
        // behind the emergency Windows fallback.
        let speech = runtime_tts_request_to_speech_with_synth(
            &request,
            &store,
            &None,
            Box::new(ReferenceSynthesizer::new()),
        )
        .expect("runtime TTS request should produce a subtitle-safe envelope");

        assert!(speech.data["audioRef"].is_null());
        assert_eq!(
            speech.data["routeReason"],
            json!("provider-credential-required")
        );
        assert!(
            store.is_empty(),
            "local TTS must not run for automatic cloud voice"
        );
    }

    /// When no `tts` provider is reachable the kernel must still emit
    /// `speech-requested` (subtitle-only, no `audioRef`) rather than going
    /// silent — the runtime shows the subtitle. Proven here by registering no
    /// chain at all.
    #[test]
    fn speech_without_a_tts_provider_degrades_to_subtitle_not_silence() {
        let store = Arc::new(AudioStore::new());
        let mut router = Router::new(
            InProcessBus::new(),
            Box::new(InMemoryConsentStore::new()),
            Box::new(InMemoryCredentialStore::new()),
        );

        let env = synthesize_speech_request(
            &mut router,
            &store,
            &SpeakRequest {
                companion_id: "default".to_owned(),
                correlation_id: uuid::Uuid::now_v7(),
                text: "no voice today".to_owned(),
                subtitle: true,
                interruptible: true,
                voice_id: None,
            },
        );

        assert_eq!(env.event_type, "ocp.behavior.speech-requested");
        assert_eq!(env.data["text"], json!("no voice today"));
        assert!(
            env.data["audioRef"].is_null(),
            "no tts route -> no audioRef -> runtime shows the subtitle, never silence"
        );
    }
}
