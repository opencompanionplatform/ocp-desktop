import { readFileSync } from "node:fs";
import path from "node:path";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import type { RuntimeSnapshot } from "../../electron/runtime-bridge";
import { updateApplyCommandForDecision } from "../contracts/control-center";
import { ControlCenter } from "./ControlCenter";

const runtime: RuntimeSnapshot = {
  schemaVersion: 6,
  status: "connected",
  appearance: { theme: "solid", locale: "en", fontFamily: "inter", textScale: "standard", reduceMotion: false },
  characters: [],
  chat: { providerId: "ollama", status: "ready", messages: [] },
  preview: { status: "idle", errorCode: "", packageId: "", version: "", clips: [], selectedAnimation: "", isPlaying: false, loop: false, speed: 1, framePngBase64: "", frameWidth: 0, frameHeight: 0 },
  controlCenter: {
    settings: { themePreset: "solid", fontFamily: "Inter", textScale: "standard", bubbleStyle: "Rounded", language: "en", showBubbles: true, clickThroughEnabled: true, startWithWindows: false, offlinePresenceEnabled: true, llmCompanionModeEnabled: false, proactiveCompanionEnabled: false, proactiveAllowedSkillIds: [], proactiveQuietHoursEnabled: false, proactiveQuietStartMinute: 1320, proactiveQuietEndMinute: 420, proactiveCooldownMinutes: 30, proactiveSuppressWhenDoNotDisturb: true, proactiveSuppressWhenSessionLocked: true, updateChannel: "stable", automaticUpdateChecks: true, reduceMotion: false },
    resources: { available: true, cpuPercent: 10, memoryPercent: 20, ocpMemoryMb: 642, runtimeMemoryMb: 284, desktopShellMemoryMb: 326, kernelMemoryMb: 18, nativeHostMemoryMb: 14, aiMemoryMb: 4820, pressure: "normal", sampledAtMs: 1 },
    ai: {
      settings: { providerId: "openai-compatible", baseUrl: "https://api.openai.com/v1", model: "gpt-test", timeoutSeconds: 45, ttsEnabled: true, chatVoiceMode: "on-demand", liveVoiceProviderId: "gemini-live", voiceWakeWordEnabled: false, voiceWakeWordModelDir: "", semanticEmotionEnabled: true, ttsProviderId: "auto", ttsModel: "gemini-2.5-flash-preview-tts", ttsVoice: "Zephyr", ttsVoiceMode: "custom", ttsVoiceGender: "female", ttsVoiceAge: "adult", thaiSpeechStyle: "feminine" },
      provider: { providerId: "openai-compatible", available: true, configured: true, reachable: true, test: { status: "succeeded", errorCode: "" } },
      credentials: { brokerAvailable: true, openAiCompatiblePresent: true, openAiRealtimePresent: false, geminiPresent: false },
      voiceTest: { status: "idle", errorCode: "" },
    },
    updates: { currentVersion: "0.1.0", channel: "stable", state: "ready", messageCode: "update-ready", message: "A verified update is staged and ready to install.", targetVersion: "0.2.0", canCheck: true, canApply: true, automaticChecksEnabled: true, nextAutomaticCheckSeconds: 3600, stableTrustReady: true, installOnRestart: false },
  },
  commandResults: [],
};

describe("AI & Voice Control Center page", () => {
  it("reports Gemini Live cloud/proxy failure in Settings without blaming the microphone", () => {
    const voiceRuntime: RuntimeSnapshot = {
      ...runtime,
      voice: { status: "healthy", reasonCode: "", lastSuccessAtMs: 1, retryAtMs: 0, inputState: "degraded", inputReason: "asr-connect-failed", captureActive: true },
    };
    const markup = renderToStaticMarkup(<ControlCenter page="ai-voice" locale="th" runtime={voiceRuntime} setPage={() => undefined} />);
    expect(markup).toContain("เชื่อมต่อบริการเสียง Cloud ไม่สำเร็จ");
    expect(markup).toContain("Proxy");
    expect(markup).not.toContain("ไมโครโฟนมีปัญหา");
  });

  it("does not show the Cloud voice failure banner when only the microphone permission is missing", () => {
    const voiceRuntime: RuntimeSnapshot = {
      ...runtime,
      voice: { status: "healthy", reasonCode: "", lastSuccessAtMs: 1, retryAtMs: 0, inputState: "permission-required", inputReason: "microphone-permission-required", captureActive: false },
    };
    const markup = renderToStaticMarkup(<ControlCenter page="ai-voice" locale="en" runtime={voiceRuntime} setPage={() => undefined} />);
    expect(markup).not.toContain("Cloud voice connection failed");
  });
  it("renders real provider, write-only credential and Runtime test controls", () => {
    const markup = renderToStaticMarkup(<ControlCenter page="ai-voice" runtime={runtime} setPage={() => undefined} />);
    expect(markup).toContain("Choose how your companion thinks and speaks");
    expect(markup).toContain('aria-label="Cloud API key"');
    expect(markup).toContain('type="password"');
    expect(markup).toContain("Test connection");
    expect(markup).toContain("Test voice");
    expect(markup).toContain('value="gemini">Gemini Cloud only</option>');
    expect(markup).toContain("Auto — Gemini → Windows");
    expect(markup).toContain("Gemini 3.8 Flash TTS — Stable");
    expect(markup).toContain("Offline wake word");
    expect(markup).toContain("wake word locally");
    expect(markup).toContain("Semantic emotion metadata");
    expect(markup).toContain("Gemini 2.5 Flash TTS — Economy");
    expect(markup).toContain('value="live-voice">Live Voice</option>');
    expect(markup).toContain('value="gemini-live"');
    expect(markup).toContain('>Gemini Live</option>');
    expect(markup).toContain('value="openai-realtime">OpenAI Realtime 2.1</option>');
    expect(markup).not.toContain('disabled="" value="live-voice"');
    expect(markup).toContain("Effective custom profile: Female, Adult; Thai style: Feminine (ค่ะ/คะ).");
    expect(markup).not.toContain("implementation is scheduled for G16.13 Phase B");
    expect(markup).not.toContain("Live Voice · coming next");
  });

  it("does not say Not tested after the Runtime acknowledges a successful connection test", () => {
    const proven = {
      ...runtime,
      controlCenter: {
        ...runtime.controlCenter!,
        ai: {
          ...runtime.controlCenter!.ai!,
          provider: {
            ...runtime.controlCenter!.ai!.provider,
            reachable: false,
            test: { status: "succeeded" as const, errorCode: "" },
          },
        },
      },
    };
    const markup = renderToStaticMarkup(<ControlCenter page="ai-voice" runtime={proven} setPage={() => undefined} />);
    expect(markup).toContain("Provider reachable");
    expect(markup).not.toContain("Not tested");
  });

  it("exposes Ollama Hover Voice model readiness controls outside First Run", () => {
    const ollamaRuntime: RuntimeSnapshot = {
      ...runtime,
      controlCenter: {
        ...runtime.controlCenter!,
        ai: {
          ...runtime.controlCenter!.ai!,
          settings: {
            ...runtime.controlCenter!.ai!.settings,
            providerId: "ollama",
            baseUrl: "http://127.0.0.1:11434",
            model: "qwen3.5:2b",
          },
          provider: {
            ...runtime.controlCenter!.ai!.provider,
            providerId: "ollama",
          },
        },
      },
    };
    const markup = renderToStaticMarkup(<ControlCenter page="ai-voice" runtime={ollamaRuntime} setPage={() => undefined} />);
    expect(markup).toContain("Hover Voice model");
    expect(markup).toContain("qwen3.5:2b");
    expect(markup).toContain("Check models");
  });

  it("shows the write-only OpenAI Realtime credential only when that optional Live Voice provider is selected", () => {
    const liveRuntime: RuntimeSnapshot = {
      ...runtime,
      controlCenter: {
        ...runtime.controlCenter!,
        ai: {
          ...runtime.controlCenter!.ai!,
          settings: {
            ...runtime.controlCenter!.ai!.settings,
            chatVoiceMode: "live-voice",
            liveVoiceProviderId: "openai-realtime",
          },
        },
      },
    };
    const markup = renderToStaticMarkup(<ControlCenter page="ai-voice" runtime={liveRuntime} setPage={() => undefined} />);
    expect(markup).toContain('aria-label="OpenAI Realtime API key"');
    expect(markup).toContain('type="password"');
    expect(markup).not.toContain("OPENAI_REALTIME_API_KEY");
  });

  it("fails closed when the Phase B Runtime projection is unavailable", () => {
    const markup = renderToStaticMarkup(<ControlCenter page="ai-voice" runtime={{ ...runtime, schemaVersion: 2, controlCenter: { ...runtime.controlCenter!, ai: null, updates: null } }} setPage={() => undefined} />);
    expect(markup).toContain("Runtime AI &amp; Voice unavailable");
    expect(markup).not.toContain("Save key securely");
  });

  it("renders Runtime-owned signed update state and enables Apply only for a staged release", () => {
    const markup = renderToStaticMarkup(<ControlCenter page="updates" runtime={runtime} setPage={() => undefined} />);
    expect(markup).toContain("Keep OCP current—safely");
    expect(markup).toContain("A verified update is staged and ready to install.");
    expect(markup).toContain("Install and restart OCP");
    expect(markup).toContain("Install on next restart");
    expect(markup).toContain("update-action-buttons");
    const css = readFileSync(path.resolve(process.cwd(), "src/styles.css"), "utf8");
    expect(css).toContain(".update-action-buttons{grid-column:2;grid-row:1/3;display:grid;gap:8px");
    expect(css).not.toContain(".update-actions-card>.button{grid-column:2;grid-row:1/3");
    expect(markup).not.toContain("releaseUrl");
    expect(markup).not.toContain("artifactPath");
  });

  it("shows whole-system pressure separately from OCP and local-AI memory", () => {
    const markup = renderToStaticMarkup(<ControlCenter page="settings" runtime={runtime} setPage={() => undefined} />);
    const css = readFileSync(path.resolve(process.cwd(), "src/styles.css"), "utf8");
    expect(markup).toContain("automatic status bubbles during your quiet window");
    expect(css).toContain(".appearance-card{align-self:start;grid-row:auto}");
    expect(css).not.toContain(".appearance-card{grid-row:span 2}");
    expect(markup).toContain("System CPU");
    expect(markup).toContain("System memory");
    expect(markup).toContain("OCP total");
    expect(markup).toContain("642 MB");
    expect(markup).toContain("Desktop Shell");
    expect(markup).toContain("326 MB");
    expect(markup).toContain("Local AI (separate)");
    expect(markup).toContain("4.7 GB");
  });

  it("renders Control Center chrome in Thai when the active locale is Thai", () => {
    const markup = renderToStaticMarkup(<ControlCenter locale="th" page="settings" runtime={runtime} setPage={() => undefined} />);
    expect(markup).toContain("ศูนย์ควบคุม");
    expect(markup).toContain("ปรับ OCP ให้เป็นแบบของคุณ");
    expect(markup).toContain("การตั้งค่า");
    expect(markup).not.toContain("Make OCP feel like yours");
  });

  it("keeps cancellation side-effect free and fails closed without the Phase C projection", () => {
    expect(updateApplyCommandForDecision("cancel", true)).toBeNull();
    expect(updateApplyCommandForDecision("confirm", false)).toBeNull();
    expect(updateApplyCommandForDecision("confirm", true)).toEqual({ type: "control.update.apply" });
    const markup = renderToStaticMarkup(<ControlCenter page="updates" runtime={{ ...runtime, schemaVersion: 3, controlCenter: { ...runtime.controlCenter!, updates: null } }} setPage={() => undefined} />);
    expect(markup).toContain("Runtime Updates unavailable");
    expect(markup).not.toContain("Install and restart OCP");
  });
});
