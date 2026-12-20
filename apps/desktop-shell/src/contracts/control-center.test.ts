import { describe, expect, it } from "vitest";

import {
  controlPageForShellView,
  controlCenterPages,
  controlSelectableFontFamilies,
  controlCenterSettingsSignature,
  aiControlSettingsSignature,
  aiControlSettingsValidationError,
  aiVoiceTestActionState,
  sanitizeAIControlSettings,
  sanitizeAIControlSnapshot,
  sanitizeControlCenterSettings,
  sanitizeResourceSnapshot,
  sanitizeUpdateControlSnapshot,
  settingsResultMessage,
  updateMessages,
} from "./control-center";

const settings = {
  themePreset: "glass",
  fontFamily: "Leelawadee UI",
  textScale: "large",
  bubbleStyle: "Rounded",
  language: "th",
  showBubbles: true,
  clickThroughEnabled: false,
  startWithWindows: true,
  offlinePresenceEnabled: true,
  llmCompanionModeEnabled: false,
  proactiveCompanionEnabled: false,
  proactiveAllowedSkillIds: [],
  proactiveQuietHoursEnabled: false,
  proactiveQuietStartMinute: 1320,
  proactiveQuietEndMinute: 420,
  proactiveCooldownMinutes: 30,
  proactiveSuppressWhenDoNotDisturb: true,
  proactiveSuppressWhenSessionLocked: true,
  updateChannel: "preview",
  automaticUpdateChecks: true,
  reduceMotion: true,
} as const;

describe("AI & Voice unsaved-draft acceptance gate", () => {
  const groq = { providerId: "openai-compatible" as const, ttsEnabled: true, dirty: false, working: false, testing: false };

  it("does not send AI or TTS requests while a configuration edit is unsaved", () => {
    expect(aiVoiceTestActionState({ ...groq, dirty: true })).toEqual({
      canSave: true, canTestConnection: false, canTestVoice: false,
    });
  });

  it("enables both tests only after saving an active AI and TTS configuration", () => {
    expect(aiVoiceTestActionState(groq)).toEqual({
      canSave: false, canTestConnection: true, canTestVoice: true,
    });
  });

  it("keeps tests blocked for offline AI, disabled TTS, pending commands and connection probes", () => {
    expect(aiVoiceTestActionState({ ...groq, providerId: "offline" }).canTestConnection).toBe(false);
    expect(aiVoiceTestActionState({ ...groq, ttsEnabled: false }).canTestVoice).toBe(false);
    expect(aiVoiceTestActionState({ ...groq, working: true })).toEqual({
      canSave: false, canTestConnection: false, canTestVoice: false,
    });
    expect(aiVoiceTestActionState({ ...groq, testing: true }).canTestConnection).toBe(false);
  });
});

describe("Control Center boundary", () => {
  it("offers bundled Noto Sans Thai as the first selectable OCP font", () => {
    expect(controlSelectableFontFamilies[0]).toBe("Noto Sans Thai");
  });

  it("maps the legacy Settings window intent to the Settings page in Home", () => {
    expect(controlCenterPages).toEqual(["settings", "ai-voice", "background-tasks", "updates"]);
    expect(controlPageForShellView("settings")).toBe("settings");
    expect(controlPageForShellView("home")).toBe("settings");
    expect(controlPageForShellView("updates")).toBe("updates");
    expect(controlPageForShellView("chat")).toBeNull();
  });

  it("uses bounded local copy for correlated Runtime results", () => {
    expect(settingsResultMessage("saved")).toBe("Settings saved by Runtime.");
    expect(settingsResultMessage("failed", "startup-registration-failed")).toContain("no Settings were saved");
    expect(settingsResultMessage("failed", "startup-portable-not-supported")).toContain("portable QA");
    expect(settingsResultMessage("failed", "C:\\private\\raw-error")).toBe("Runtime could not complete the Settings request.");
  });

  it("does not treat identical polling snapshots as a form change", () => {
    expect(controlCenterSettingsSignature(settings)).toBe(controlCenterSettingsSignature({ ...settings }));
    expect(controlCenterSettingsSignature(settings)).not.toBe(controlCenterSettingsSignature({ ...settings, language: "en" }));
  });

  it("accepts only a complete Godot-equivalent Settings projection", () => {
    expect(sanitizeControlCenterSettings(settings)).toEqual(settings);
    expect(sanitizeControlCenterSettings({ ...settings, fontFamily: "url(evil)" })).toBeNull();
    expect(sanitizeControlCenterSettings({ ...settings, execute: "cmd.exe" })).toBeNull();
    const partial = Object.fromEntries(Object.entries(settings).filter(([key]) => key !== "updateChannel"));
    expect(sanitizeControlCenterSettings(partial)).toBeNull();
  });

  it("rejects unsafe or ambiguous proactive settings", () => {
    expect(sanitizeControlCenterSettings({
      ...settings,
      proactiveAllowedSkillIds: ["meeting-notes", "meeting-notes"],
    })).toBeNull();
    expect(sanitizeControlCenterSettings({
      ...settings,
      proactiveAllowedSkillIds: ["../escape"],
    })).toBeNull();
    expect(sanitizeControlCenterSettings({
      ...settings,
      proactiveQuietHoursEnabled: true,
      proactiveQuietStartMinute: 420,
      proactiveQuietEndMinute: 420,
    })).toBeNull();
    expect(sanitizeControlCenterSettings({
      ...settings,
      proactiveQuietStartMinute: 1440,
    })).toBeNull();
    expect(sanitizeControlCenterSettings({
      ...settings,
      proactiveCooldownMinutes: 0,
    })).toBeNull();
    expect(sanitizeControlCenterSettings({
      ...settings,
      proactiveCooldownMinutes: 1441,
    })).toBeNull();
  });

  it("separates whole-system pressure from OCP-owned memory and accepts legacy samples", () => {
    const current = {
      available: true,
      cpuPercent: 24.5,
      memoryPercent: 61,
      ocpMemoryMb: 642.5,
      runtimeMemoryMb: 284,
      desktopShellMemoryMb: 326,
      kernelMemoryMb: 18,
      nativeHostMemoryMb: 14.5,
      aiMemoryMb: 4820,
      pressure: "normal" as const,
      sampledAtMs: 1234,
    };
    expect(sanitizeResourceSnapshot(current)).toEqual(current);
    const performance = {
      frameMsP95: 16.7,
      frameMsP99: 20.1,
      frameMsMax: 31.5,
      frameSampleCount: 600,
      fps: 60,
      presentationHz: 59.94,
      presentationP95Ms: 17.2,
      presentationMaxMs: 25.8,
      animationLoadMs: 88.4,
      animationPrefetchMs: 72.1,
      ocpMemoryMb: 642.5,
      runtimeMemoryMb: 284,
    };
    expect(sanitizeResourceSnapshot({ ...current, performance })).toEqual({ ...current, performance });
    expect(sanitizeResourceSnapshot({ ...current, performance: { ...performance, frameMsP95: -1 } })).toBeNull();
    expect(sanitizeResourceSnapshot({ ...current, performance: { ...performance, path: "C:\\private" } })).toBeNull();
    expect(sanitizeResourceSnapshot({
      available: true,
      cpuPercent: 24.5,
      memoryPercent: 61,
      pressure: "normal",
      sampledAtMs: 1234,
    })).toEqual({
      available: true,
      cpuPercent: 24.5,
      memoryPercent: 61,
      pressure: "normal",
      sampledAtMs: 1234,
    });
    expect(sanitizeResourceSnapshot({ ...current, cpuPercent: 101 })).toBeNull();
    expect(sanitizeResourceSnapshot({ ...current, ocpMemoryMb: -1 })).toBeNull();
    expect(sanitizeResourceSnapshot({ ...current, path: "C:\\private" })).toBeNull();
  });

  it("accepts only the bounded Godot-equivalent AI and Voice projection", () => {
    const aiSettings = {
      providerId: "ollama", baseUrl: "http://127.0.0.1:11434", model: "qwen3.5:latest", timeoutSeconds: 45,
      ttsEnabled: true, ttsProviderId: "auto", ttsModel: "gemini-2.5-flash-preview-tts", ttsVoice: "Zephyr", ttsVoiceMode: "custom", ttsVoiceGender: "female", ttsVoiceAge: "adult", thaiSpeechStyle: "feminine", chatVoiceMode: "on-demand", liveVoiceProviderId: "gemini-live",
      voiceWakeWordEnabled: false, voiceWakeWordModelDir: "", semanticEmotionEnabled: true,
    } as const;
    expect(sanitizeAIControlSettings(aiSettings)).toEqual(aiSettings);
    expect(sanitizeAIControlSettings({ ...aiSettings, ttsProviderId: "gemini", ttsModel: "gemini-3.8-flash-tts" })?.ttsProviderId).toBe("gemini");
    expect(sanitizeAIControlSettings({ ...aiSettings, ttsProviderId: "system" })?.ttsProviderId).toBe("system");
    expect(sanitizeAIControlSettings({ ...aiSettings, ttsProviderId: "unknown" })).toBeNull();
    expect(sanitizeAIControlSettings({ ...aiSettings, ttsModel: "arbitrary-paid-model" })).toBeNull();
    const { ttsModel: _legacyModel, liveVoiceProviderId: _legacyLiveProvider, voiceWakeWordEnabled: _legacyWake, voiceWakeWordModelDir: _legacyWakeDir, semanticEmotionEnabled: _legacySemantic, ...legacyAISettings } = aiSettings;
    void _legacyModel; void _legacyLiveProvider; void _legacyWake; void _legacyWakeDir; void _legacySemantic;
    expect(sanitizeAIControlSettings(legacyAISettings)?.ttsModel).toBe("gemini-3.8-flash-tts");
    expect(sanitizeAIControlSettings({ ...aiSettings, ttsModel: "gemini-3.1-flash-tts-preview" })?.ttsModel).toBe("gemini-3.1-flash-tts-preview");
    expect(aiControlSettingsSignature(aiSettings)).toBe(aiControlSettingsSignature({ ...aiSettings }));
    expect(aiControlSettingsSignature(aiSettings)).not.toBe(aiControlSettingsSignature({ ...aiSettings, voiceWakeWordEnabled: true }));
    expect(sanitizeAIControlSettings({ ...aiSettings, voiceWakeWordEnabled: "yes" })).toBeNull();
    expect(sanitizeAIControlSettings({ ...aiSettings, voiceWakeWordModelDir: "x".repeat(4097) })).toBeNull();
    expect(sanitizeAIControlSettings({ ...aiSettings, semanticEmotionEnabled: "yes" })).toBeNull();
    expect(sanitizeAIControlSettings({ ...aiSettings, timeoutSeconds: 46 })).toBeNull();
    expect(sanitizeAIControlSettings({ ...aiSettings, credential: "must-not-project" })).toBeNull();
    expect(sanitizeAIControlSnapshot({
      settings: aiSettings,
      provider: { providerId: "ollama", available: true, configured: true, reachable: false, test: { status: "idle", errorCode: "" } },
      credentials: { brokerAvailable: true, openAiCompatiblePresent: false, geminiPresent: true },
      voiceTest: { status: "failed", errorCode: "tts-unavailable" },
    })).not.toBeNull();
    expect(sanitizeAIControlSnapshot({
      settings: aiSettings,
      provider: { providerId: "ollama", available: true, configured: true, reachable: false, test: { status: "idle", errorCode: "C:\\private\\raw" } },
      credentials: { brokerAvailable: true, openAiCompatiblePresent: false, geminiPresent: true, credential: "leak" },
      voiceTest: { status: "idle", errorCode: "" },
    })).toBeNull();
    expect(aiControlSettingsValidationError({ ...aiSettings, baseUrl: "" })).toBe("provider-base-url-required");
    expect(aiControlSettingsValidationError({ ...aiSettings, model: "  " })).toBe("provider-model-required");
    expect(aiControlSettingsValidationError({ ...aiSettings, baseUrl: "file:///tmp" })).toBe("provider-base-url-invalid");
    expect(sanitizeAIControlSettings({ ...aiSettings, baseUrl: " http://127.0.0.1:11434 ", model: " qwen3.5:latest " })).toMatchObject({ baseUrl: "http://127.0.0.1:11434", model: "qwen3.5:latest" });
  });

  it("accepts only canonical safe update state and never raw updater material", () => {
    const update = {
      currentVersion: "0.1.0", channel: "stable", state: "ready",
      messageCode: "update-ready", message: updateMessages["update-ready"],
      targetVersion: "0.2.0", canCheck: true, canApply: true,
      automaticChecksEnabled: true, nextAutomaticCheckSeconds: 3600, stableTrustReady: true, installOnRestart: false,
    } as const;
    expect(sanitizeUpdateControlSnapshot(update)).toEqual(update);
    expect(sanitizeUpdateControlSnapshot({ ...update, message: "staged at C:\\private\\update.zip" })).toBeNull();
    expect(sanitizeUpdateControlSnapshot({ ...update, releaseUrl: "https://example.test/update.zip" })).toBeNull();
    expect(sanitizeUpdateControlSnapshot({ ...update, signingKey: "secret" })).toBeNull();
    expect(sanitizeUpdateControlSnapshot({ ...update, state: "idle", canApply: true })).toBeNull();
    expect(sanitizeUpdateControlSnapshot({ ...update, canApply: false, installOnRestart: true })).toBeNull();
    expect(sanitizeUpdateControlSnapshot({ ...update, targetVersion: "..\\payload" })).toBeNull();
  });
});
