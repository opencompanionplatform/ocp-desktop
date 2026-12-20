import { useEffect, useState, type ReactElement } from "react";
import { BackgroundTasks } from "./BackgroundTasks";

import type { RuntimeSnapshot } from "../../electron/runtime-bridge";
import type { ChatGPTPlanConnectionSummary } from "../../electron/chatgpt-plan-auth";
import type { ChatGPTPlanModel } from "../../electron/chatgpt-plan-coordinator";
import type { LocaleName } from "../contracts/appearance";
import { translate } from "../i18n";
import {
  aiControlSettingsSignature,
  settingsResultMessage,
  aiVoiceTestActionState,
  aiControlSettingsValidationError,
  aiTimeoutSeconds,
  chatVoiceModes,
  liveVoiceProviderIds,
  controlBubbleStyles,
  controlCenterSettingsSignature,
  controlSelectableFontFamilies,
  controlTextScales,
  controlThemes,
  controlUpdateChannels,
  ttsVoiceIds,
  ttsVoiceAges,
  ttsVoiceGenders,
  ttsVoiceModes,
  thaiSpeechStyles,
  ttsModelIds,
  updateApplyCommandForDecision,
  updateMessages,
  type AIControlSettings,
  type ControlCenterPage,
  type ControlCenterSettings,
  type UpdateMessageCode,
} from "../contracts/control-center";
import type { CredentialProviderId } from "../../electron/credential-broker";

const pageCopy: Record<ControlCenterPage, Readonly<{ glyph: string; labelKey: string; detailKey: string }>> = {
  settings: { glyph: "⚙", labelKey: "page.settings", detailKey: "page.settings.detail" },
  "ai-voice": { glyph: "✦", labelKey: "page.ai_voice", detailKey: "page.ai_voice.detail" },
  "background-tasks": { glyph: "◷", labelKey: "page.background_tasks", detailKey: "page.background_tasks.detail" },
  updates: { glyph: "↻", labelKey: "page.updates", detailKey: "page.updates.detail" },
};

function minuteToTime(value: number): string {
  const safe = Number.isSafeInteger(value) && value >= 0 && value <= 1439 ? value : 0;
  const hours = Math.floor(safe / 60).toString().padStart(2, "0");
  const minutes = (safe % 60).toString().padStart(2, "0");
  return `${hours}:${minutes}`;
}

function timeToMinute(value: string, fallback: number): number {
  const match = /^([01]\d|2[0-3]):([0-5]\d)$/.exec(value);
  return match ? Number(match[1]) * 60 + Number(match[2]) : fallback;
}

const textScaleKeys: Record<ControlCenterSettings["textScale"], string> = {
  normal: "scale.normal",
  standard: "scale.standard",
  comfortable: "scale.comfortable",
  large: "scale.large",
  extra: "scale.extra",
};

function ToggleRow({ checked, disabled, detail, label, onChange }: Readonly<{
  checked: boolean;
  disabled: boolean;
  detail: string;
  label: string;
  onChange: (value: boolean) => void;
}>): ReactElement {
  return <label className="control-toggle-row"><span><b>{label}</b><small>{detail}</small></span><input checked={checked} disabled={disabled} onChange={(event) => onChange(event.target.checked)} type="checkbox" /></label>;
}

function formatMemoryMb(value: number): string {
  if (value >= 1024) return `${(value / 1024).toFixed(value >= 10_240 ? 0 : 1)} GB`;
  return `${Math.round(value)} MB`;
}

function SettingsPage({ runtime, locale, onPreviewAppearance, onRunSetup }: Readonly<{ runtime: RuntimeSnapshot | null; locale: LocaleName; onPreviewAppearance?: (settings: ControlCenterSettings) => void; onRunSetup?: () => void }>): ReactElement {
  const authoritative = runtime?.controlCenter?.settings ?? null;
  const resources = runtime?.controlCenter?.resources ?? null;
  const hasResourceBreakdown = resources?.ocpMemoryMb !== undefined;
  const authoritativeSignature = controlCenterSettingsSignature(authoritative);
  const [draft, setDraft] = useState<ControlCenterSettings | null>(authoritative);
  const [pendingId, setPendingId] = useState("");
  const [status, setStatus] = useState<"idle" | "saving" | "saved" | "failed">("idle");
  const [errorCode, setErrorCode] = useState("");
  const t = (key: string, fallback?: string, values?: Readonly<Record<string, string | number>>): string => translate(locale, key, fallback, values);

  useEffect(() => {
    if (authoritative && !pendingId) setDraft(authoritative);
  }, [authoritativeSignature, pendingId]);

  useEffect(() => {
    if (!pendingId || !runtime) return;
    const result = runtime.commandResults.find((candidate) => candidate.id === pendingId);
    if (!result) return;
    setPendingId("");
    setStatus(result.status === "succeeded" ? "saved" : "failed");
    setErrorCode(result.errorCode);
    if (result.status !== "succeeded" && authoritative) { setDraft(authoritative); onPreviewAppearance?.(authoritative); }
  }, [authoritative, pendingId, runtime]);

  useEffect(() => {
    if (!pendingId) return;
    const timeout = window.setTimeout(() => {
      setPendingId("");
      setStatus("failed");
      setErrorCode("runtime-timeout");
      if (authoritative) { setDraft(authoritative); onPreviewAppearance?.(authoritative); }
    }, 6_000);
    return () => window.clearTimeout(timeout);
  }, [authoritativeSignature, pendingId]);

  if (!draft || !authoritative) {
    return <section className="control-page control-unavailable" aria-live="polite"><span>{t("settings.eyebrow")}</span><h1>{t("settings.unavailable.title")}</h1><p>{runtime ? t("settings.unavailable.runtime") : t("settings.unavailable.start")}</p></section>;
  }

  const update = (patch: Partial<ControlCenterSettings>): void => {
    const next = { ...draft, ...patch };
    setDraft(next);
    onPreviewAppearance?.(next);
    setStatus("idle");
    setErrorCode("");
  };
  const dirty = JSON.stringify(draft) !== JSON.stringify(authoritative);
  const save = (): void => {
    setStatus("saving");
    setErrorCode("");
    void window.ocpShell.sendRuntimeCommand({ type: "control.settings.update", settings: draft })
      .then((id) => setPendingId(id))
      .catch(() => { setStatus("failed"); setErrorCode("adapter-unavailable"); });
  };

  return <section className="control-page settings-control-page">
    <div className="control-page-heading"><div><span>{t("settings.eyebrow")}</span><h1>{t("settings.title")}</h1><p>{t("settings.subtitle")}</p></div><button className="button primary" disabled={!dirty || status === "saving"} onClick={save} type="button">{status === "saving" ? t("settings.saving") : t("settings.save")}</button></div>
    <div className={`settings-result ${status}`} aria-live="polite">{status === "saved" ? t("result.saved") : status === "saving" ? t("result.waiting") : status === "failed" ? (errorCode === "startup-portable-not-supported" ? (locale === "th" ? "Start with Windows ใช้ได้เฉพาะ OCP ที่ติดตั้งแล้ว ไม่สามารถเปิดจาก RC Portable QA ได้ และยังไม่ได้บันทึกการตั้งค่า" : settingsResultMessage("failed", errorCode)) : errorCode === "adapter-unavailable" ? t("result.adapter_unavailable") : t("result.failed")) : dirty ? t("result.unsaved") : t("result.synced")}</div>
    <div className="settings-card-grid">
      <article className="control-card appearance-card"><h2>{t("settings.appearance")}</h2><p>{t("settings.appearance.detail")}</p>
        <fieldset><legend>{t("settings.theme")}</legend><div className="theme-choice-grid">{controlThemes.map((theme) => <button aria-pressed={draft.themePreset === theme} className={draft.themePreset === theme ? "selected" : ""} key={theme} onClick={() => update({ themePreset: theme })} type="button"><i className={`theme-swatch ${theme}`} />{t(`theme.${theme}`, theme)}</button>)}</div></fieldset>
        <div className="form-grid"><label>{t("settings.font")}<select onChange={(event) => update({ fontFamily: event.target.value as ControlCenterSettings["fontFamily"] })} value={draft.fontFamily}>{controlSelectableFontFamilies.map((font) => <option key={font}>{font}</option>)}</select></label><label>{t("settings.text_size")}<select onChange={(event) => update({ textScale: event.target.value as ControlCenterSettings["textScale"] })} value={draft.textScale}>{controlTextScales.map((scale) => <option key={scale} value={scale}>{t(textScaleKeys[scale], scale)}</option>)}</select></label><label>{t("settings.bubble_style")}<select onChange={(event) => update({ bubbleStyle: event.target.value as ControlCenterSettings["bubbleStyle"] })} value={draft.bubbleStyle}>{controlBubbleStyles.map((style) => <option key={style}>{style}</option>)}</select></label><label>{t("settings.language")}<select onChange={(event) => update({ language: event.target.value as ControlCenterSettings["language"] })} value={draft.language}><option value="en">{t("language.english")}</option><option value="th">{t("language.thai")}</option></select></label></div>
        <ToggleRow checked={draft.reduceMotion} disabled={false} detail={t("settings.reduce_motion.detail")} label={t("settings.reduce_motion")} onChange={(reduceMotion) => update({ reduceMotion })} />
      </article>
      <article className="control-card behaviour-card"><h2>{t("settings.behaviour")}</h2><p>{t("settings.behaviour.detail")}</p>
        <ToggleRow checked={draft.showBubbles} disabled={false} detail={t("settings.show_bubbles.detail")} label={t("settings.show_bubbles")} onChange={(showBubbles) => update({ showBubbles })} />
        <ToggleRow checked={draft.clickThroughEnabled} disabled={false} detail={t("settings.click_through.detail")} label={t("settings.click_through")} onChange={(clickThroughEnabled) => update({ clickThroughEnabled })} />
        <ToggleRow checked={draft.startWithWindows} disabled={false} detail={t("settings.start_windows.detail")} label={t("settings.start_windows")} onChange={(startWithWindows) => update({ startWithWindows })} />
        <ToggleRow checked={draft.offlinePresenceEnabled} disabled={false} detail={t("settings.offline_presence.detail")} label={t("settings.offline_presence")} onChange={(offlinePresenceEnabled) => update({ offlinePresenceEnabled })} />
        <label className="channel-field">{t("settings.update_channel")}<select onChange={(event) => update({ updateChannel: event.target.value as ControlCenterSettings["updateChannel"] })} value={draft.updateChannel}>{controlUpdateChannels.map((channel) => <option key={channel} value={channel}>{channel[0].toUpperCase() + channel.slice(1)}</option>)}</select></label>
        <ToggleRow checked={draft.automaticUpdateChecks} disabled={false} detail={t("settings.automatic_updates.detail")} label={t("settings.automatic_updates")} onChange={(automaticUpdateChecks) => update({ automaticUpdateChecks })} />
      </article>
      <article className="control-card proactive-card">
        <h2>{t("settings.proactive.title", locale === "th" ? "ผู้ช่วยเชิงรุก" : "Proactive Companion")}</h2>
        <p>{t("settings.proactive.detail", locale === "th" ? "เสนอสิ่งที่อาจช่วยได้จากเหตุการณ์ที่อนุญาต โดยไม่สั่งงานอัตโนมัติ" : "Offers useful suggestions from consented events without executing actions automatically.")}</p>
        <ToggleRow
          checked={draft.proactiveCompanionEnabled}
          disabled={false}
          detail={t("settings.proactive.enabled.detail", locale === "th" ? "เปิดเฉพาะการเสนอแนะที่ผ่าน Fast Gate และ consent" : "Enable consent-bound suggestions that pass the deterministic Fast Gate.")}
          label={t("settings.proactive.enabled", locale === "th" ? "เปิด Proactive Companion" : "Enable Proactive Companion")}
          onChange={(proactiveCompanionEnabled) => update({ proactiveCompanionEnabled })}
        />
        <ToggleRow
          checked={draft.proactiveAllowedSkillIds.includes("meeting-notes")}
          disabled={!draft.proactiveCompanionEnabled}
          detail={t("settings.proactive.meeting_notes.detail", locale === "th" ? "อนุญาตให้เสนอการเตรียมโน้ตเมื่อพบเหตุการณ์ประชุม" : "Allow Meeting Notes suggestions when a meeting activity event is observed.")}
          label={t("settings.proactive.meeting_notes", locale === "th" ? "อนุญาต Meeting Notes" : "Allow Meeting Notes")}
          onChange={(enabled) => update({
            proactiveAllowedSkillIds: enabled
              ? [...new Set([...draft.proactiveAllowedSkillIds, "meeting-notes"])]
              : draft.proactiveAllowedSkillIds.filter((skillId) => skillId !== "meeting-notes"),
          })}
        />
        <ToggleRow
          checked={draft.proactiveQuietHoursEnabled}
          disabled={!draft.proactiveCompanionEnabled}
          detail={t("settings.proactive.quiet.detail", locale === "th" ? "ระงับ Meeting Notes ข้อเสนอเชิงรุก และบับเบิลสถานะอัตโนมัติในช่วงเวลาพัก" : "Suppress Meeting Notes, proactive offers and automatic status bubbles during your quiet window.")}
          label={t("settings.proactive.quiet", locale === "th" ? "ช่วงเวลาเงียบ" : "Quiet hours")}
          onChange={(proactiveQuietHoursEnabled) => update({ proactiveQuietHoursEnabled })}
        />
        <div className="form-grid">
          <label>{t("settings.proactive.quiet_start", locale === "th" ? "เริ่มเงียบ" : "Quiet starts")}<input disabled={!draft.proactiveCompanionEnabled || !draft.proactiveQuietHoursEnabled} type="time" value={minuteToTime(draft.proactiveQuietStartMinute)} onChange={(event) => update({ proactiveQuietStartMinute: timeToMinute(event.target.value, draft.proactiveQuietStartMinute) })} /></label>
          <label>{t("settings.proactive.quiet_end", locale === "th" ? "จบช่วงเงียบ" : "Quiet ends")}<input disabled={!draft.proactiveCompanionEnabled || !draft.proactiveQuietHoursEnabled} type="time" value={minuteToTime(draft.proactiveQuietEndMinute)} onChange={(event) => update({ proactiveQuietEndMinute: timeToMinute(event.target.value, draft.proactiveQuietEndMinute) })} /></label>
          <label>{t("settings.proactive.cooldown", locale === "th" ? "เว้นระยะข้อเสนอ" : "Suggestion cooldown")}<select disabled={!draft.proactiveCompanionEnabled} value={draft.proactiveCooldownMinutes} onChange={(event) => update({ proactiveCooldownMinutes: Number(event.target.value) })}>{[5, 15, 30, 60, 120].map((minutes) => <option key={minutes} value={minutes}>{minutes} min</option>)}</select></label>
        </div>
        <ToggleRow checked={draft.proactiveSuppressWhenDoNotDisturb} disabled={!draft.proactiveCompanionEnabled} detail={t("settings.proactive.dnd.detail", locale === "th" ? "ไม่แสดงข้อเสนอเมื่อเปิด Do Not Disturb" : "Suppress suggestions while Do Not Disturb is active.")} label={t("settings.proactive.dnd", locale === "th" ? "เคารพ Do Not Disturb" : "Respect Do Not Disturb")} onChange={(proactiveSuppressWhenDoNotDisturb) => update({ proactiveSuppressWhenDoNotDisturb })} />
        <ToggleRow checked={draft.proactiveSuppressWhenSessionLocked} disabled={!draft.proactiveCompanionEnabled} detail={t("settings.proactive.lock.detail", locale === "th" ? "ไม่แสดงข้อเสนอขณะ Windows ถูกล็อก" : "Suppress suggestions while the Windows session is locked.")} label={t("settings.proactive.lock", locale === "th" ? "ระงับเมื่อหน้าจอล็อก" : "Suppress while locked")} onChange={(proactiveSuppressWhenSessionLocked) => update({ proactiveSuppressWhenSessionLocked })} />
        <p className="settings-note">{t("settings.proactive.safe_note", locale === "th" ? "Sprint 3 v1 เป็นข้อเสนอเท่านั้น การทำงานจริงยังต้องผ่าน user choice และ Action Review" : "Sprint 3 v1 is suggestion-only. Any real action still requires user choice and Action Review.")}</p>
      </article>
      <article className="control-card resource-card"><h2>{t("settings.resource")}</h2><p>{t("settings.resource.detail")}</p>{resources?.available ? <><div className="resource-gauges"><label>{t("settings.resource.system_cpu", "System CPU")} <b>{Math.round(resources.cpuPercent)}%</b><progress max="100" value={resources.cpuPercent} /></label><label>{t("settings.resource.system_memory", "System memory")} <b>{Math.round(resources.memoryPercent)}%</b><progress max="100" value={resources.memoryPercent} /></label><strong className={resources.pressure === "high" ? "resource-high" : ""}>{resources.pressure === "high" ? t("settings.resource.high") : t("settings.resource.normal")}</strong></div>{hasResourceBreakdown ? <div className="resource-memory-summary"><div className="resource-total"><span>{t("settings.resource.ocp_total", "OCP total")}</span><b>{formatMemoryMb(resources.ocpMemoryMb ?? 0)}</b></div><dl className="resource-breakdown"><div><dt>{t("settings.resource.runtime", "Runtime")}</dt><dd>{formatMemoryMb(resources.runtimeMemoryMb ?? 0)}</dd></div><div><dt>{t("settings.resource.desktop_shell", "Desktop Shell")}</dt><dd>{formatMemoryMb(resources.desktopShellMemoryMb ?? 0)}</dd></div><div><dt>{t("settings.resource.kernel", "Kernel")}</dt><dd>{formatMemoryMb(resources.kernelMemoryMb ?? 0)}</dd></div><div><dt>{t("settings.resource.native_host", "Native host")}</dt><dd>{formatMemoryMb(resources.nativeHostMemoryMb ?? 0)}</dd></div></dl>{(resources.aiMemoryMb ?? 0) > 0 ? <div className="resource-ai"><span>{t("settings.resource.local_ai", "Local AI (separate)")}</span><b>{formatMemoryMb(resources.aiMemoryMb ?? 0)}</b></div> : null}</div> : null}</> : <p className="resource-unavailable">{t("settings.resource.unavailable")}</p>}</article>
      <article className="control-card onboarding-card"><h2>{t("settings.guided_setup", "Guided setup")}</h2><p>{t("settings.guided_setup.detail", "Run the first-use wizard again to review your companion, AI provider and voice choices.")}</p><button className="button" disabled={!runtime || !onRunSetup} onClick={onRunSetup} type="button">{t("settings.guided_setup.run", "Run setup wizard")}</button></article>
    </div>
  </section>;
}

const aiErrorCopy: Readonly<Record<string, string>> = Object.freeze({
  "invalid-ai-settings": "One or more AI & Voice values are invalid.",
  "provider-base-url-required": "Enter the provider Base URL before testing or saving.",
  "provider-model-required": "Enter the provider model before testing or saving.",
  "provider-base-url-invalid": "Use an http(s) Ollama URL or an https OpenAI-compatible URL.",
  "credential-required": "Save the required API key securely first.",
  "settings-service-unavailable": "Runtime Settings service is unavailable.",
  "ai-settings-save-failed": "Runtime could not persist AI & Voice settings.",
  "ai-service-unavailable": "The Runtime AI service is unavailable.",
  "ai-test-busy": "A connection test is already running.",
  "provider-test-not-required": "Offline mode does not require a connection test.",
  "provider-not-configured": "Configure the provider endpoint and model first.",
  "connection-test-failed": "The provider connection test failed.",
  "ollama-model-load-failed": "Ollama is reachable, but the selected model could not load. Free memory or choose a smaller local model.",
  "ai-test-timeout": "The provider connection test timed out.",
  "tts-disabled": "Enable spoken replies before testing the voice.",
  "tts-unavailable": "No approved voice provider is available.",
  "local-voice-not-installed": "No installed Windows voice matches this language and voice profile.",
  "dns-unreachable": "The cloud voice host cannot be resolved. Check DNS or proxy settings.",
  "provider-credential-required": "Cloud voice needs a Gemini API key. Save a Gemini credential or explicitly choose Windows system voice.",
  "provider-auth-failed": "The voice provider rejected its credential.",
  "provider-invalid-request": "Gemini rejected the voice request or TTS model. Check the Gemini model and project access; retrying without changing the request may not help.",
  "provider-invalid-response": "Gemini did not return valid playable audio. Try the alternate Gemini TTS model or retry later.",
  "provider-service-error": "Gemini TTS failed to produce usable audio. Check the provider status, API response, or voice model before retrying.",
  "provider-quota-exceeded": "The voice provider quota is exhausted. OCP will use the Windows system voice as the emergency fallback for queued speech.",
  "provider-rate-limited": "The voice provider is temporarily rate-limited. OCP will use the fallback chain and keep that provider on cooldown before probing it again.",
  "tts-service-unavailable": "The Runtime voice service is unavailable.",
  "voice-test-busy": "A voice test is already running.",
  "voice-test-failed": "Runtime could not play the test voice.",
  "voice-test-timeout": "The voice test timed out.",
  "runtime-timeout": "Runtime did not finish the request in time.",
});

function commandMessage(mode: "idle" | "working" | "saved" | "succeeded" | "failed", errorCode: string, idle: string, locale: LocaleName): string {
  if (mode === "working") return translate(locale, "ai.waiting");
  if (mode === "saved") return translate(locale, "ai.saved");
  if (mode === "succeeded") return "Runtime completed the test successfully.";
  if (mode === "failed") return aiErrorCopy[errorCode] ?? "Runtime could not complete the request.";
  return idle;
}

const VOICE_MODEL_ID = "qwen3.5:2b";

function isLocalOllamaBaseUrl(value: string): boolean {
  const normalized = value.trim().toLowerCase().replace(/\/$/, "");
  return normalized === "http://127.0.0.1:11434" || normalized === "http://localhost:11434" || normalized === "http://[::1]:11434";
}

function AIAndVoicePage({ runtime, locale }: Readonly<{ runtime: RuntimeSnapshot | null; locale: LocaleName }>): ReactElement {
  const ai = runtime?.controlCenter?.ai ?? null;
  const authoritative = ai?.settings ?? null;
  const signature = aiControlSettingsSignature(authoritative);
  const [draft, setDraft] = useState<AIControlSettings | null>(authoritative);
  const [pending, setPending] = useState<Readonly<{ id: string; type: "save" | "ai-test" | "voice-test" }> | null>(null);
  const [pendingModelDiscoveryId, setPendingModelDiscoveryId] = useState<string | null>(null);
  const [pendingVoiceModelInstallId, setPendingVoiceModelInstallId] = useState<string | null>(null);
  const [discoveredModels, setDiscoveredModels] = useState<readonly string[]>([]);
  const [voiceModelReady, setVoiceModelReady] = useState<boolean | null>(null);
  const [modelStatus, setModelStatus] = useState("");
  const [mode, setMode] = useState<"idle" | "working" | "saved" | "succeeded" | "failed">("idle");
  const [errorCode, setErrorCode] = useState("");
  const [cloudKey, setCloudKey] = useState("");
  const [openAiRealtimeKey, setOpenAiRealtimeKey] = useState("");
  const [geminiKey, setGeminiKey] = useState("");
  const [credentialStatus, setCredentialStatus] = useState("");
  const [chatGPTAccounts, setChatGPTAccounts] = useState<readonly ChatGPTPlanConnectionSummary[]>([]);
  const [activeChatGPT, setActiveChatGPT] = useState<ChatGPTPlanConnectionSummary | null>(null);
  const [chatGPTModels, setChatGPTModels] = useState<readonly ChatGPTPlanModel[]>([]);
  const [chatGPTBusy, setChatGPTBusy] = useState(false);
  const t = (key: string, fallback?: string, values?: Readonly<Record<string, string | number>>): string => translate(locale, key, fallback, values);

  useEffect(() => { if (authoritative && !pending) setDraft(authoritative); }, [signature, pending]);
  useEffect(() => {
    if (!pending || !runtime) return;
    const result = runtime.commandResults.find((candidate) => candidate.id === pending.id);
    if (!result || result.status === "accepted") return;
    setPending(null);
    setMode(result.status === "succeeded" ? (pending.type === "save" ? "saved" : "succeeded") : "failed");
    setErrorCode(result.errorCode);
    if (result.status === "failed" && authoritative && pending.type === "save") setDraft(authoritative);
  }, [authoritative, pending, runtime]);
  useEffect(() => {
    if (!pending) return;
    const timeout = window.setTimeout(() => { setPending(null); setMode("failed"); setErrorCode("runtime-timeout"); }, pending.type === "save" ? 6_000 : 130_000);
    return () => window.clearTimeout(timeout);
  }, [pending]);
  useEffect(() => {
    if (!pendingModelDiscoveryId || !runtime) return;
    const result = runtime.commandResults.find((candidate) => candidate.id === pendingModelDiscoveryId && candidate.type === "control.ai.discover");
    if (!result || result.status === "accepted") return;
    setPendingModelDiscoveryId(null);
    if (result.status === "failed") {
      setDiscoveredModels([]);
      setVoiceModelReady(false);
      setModelStatus(locale === "th" ? `ค้นหาโมเดลไม่สำเร็จ (${result.errorCode || "model-discovery-failed"})` : `Model discovery failed (${result.errorCode || "model-discovery-failed"}).`);
      return;
    }
    const models = result.models ?? [];
    setDiscoveredModels(models);
    const ready = models.includes(VOICE_MODEL_ID);
    setVoiceModelReady(ready);
    setModelStatus(ready
      ? (locale === "th" ? `${VOICE_MODEL_ID} พร้อมสำหรับ Hover Voice` : `${VOICE_MODEL_ID} is ready for Hover Voice.`)
      : (locale === "th" ? `ยังไม่มี ${VOICE_MODEL_ID} สำหรับ Hover Voice` : `${VOICE_MODEL_ID} is not installed for Hover Voice.`));
  }, [locale, pendingModelDiscoveryId, runtime]);

  useEffect(() => {
    if (!pendingModelDiscoveryId) return;
    const timeout = window.setTimeout(() => {
      setPendingModelDiscoveryId(null);
      setVoiceModelReady(false);
      setModelStatus(locale === "th" ? "Ollama ไม่ตอบกลับการค้นหาโมเดลในเวลาที่กำหนด" : "Ollama did not return its model list in time.");
    }, 10_000);
    return () => window.clearTimeout(timeout);
  }, [locale, pendingModelDiscoveryId]);

  useEffect(() => {
    if (!pendingVoiceModelInstallId || !runtime) return;
    const result = runtime.commandResults.find((candidate) => candidate.id === pendingVoiceModelInstallId && candidate.type === "control.ai.install-voice-model");
    if (!result || result.status === "accepted") return;
    setPendingVoiceModelInstallId(null);
    if (result.status === "failed") {
      setVoiceModelReady(false);
      const code = result.errorCode || "runtime-error";
      const detail = code === "ollama-cli-not-found"
        ? (locale === "th" ? "ยังไม่พบ Ollama ในเครื่อง ติดตั้ง Ollama for Windows ก่อน แล้วเปิด OCP ใหม่" : "Ollama is not installed. Install Ollama for Windows first, then restart OCP.")
        : code === "voice-model-pull-failed" || code === "voice-model-install-timeout"
          ? (locale === "th" ? "ดาวน์โหลด Voice model ไม่สำเร็จ ตรวจ Registry, Internet หรือ corporate proxy แล้วลองใหม่" : "Voice model download failed. Check registry access, Internet or the corporate proxy, then retry.")
          : code === "voice-model-warmup-failed"
            ? (locale === "th" ? "ติดตั้งโมเดลแล้วแต่ warm-up ไม่สำเร็จ ลอง restart Ollama แล้วตรวจหน่วยความจำ" : "The model installed but warm-up failed. Restart Ollama and check available memory.")
            : (locale === "th" ? `ติดตั้ง ${VOICE_MODEL_ID} ไม่สำเร็จ (${code})` : `Could not install ${VOICE_MODEL_ID} (${code}).`);
      setModelStatus(detail);
      return;
    }
    setVoiceModelReady(true);
    setDiscoveredModels((current) => current.includes(VOICE_MODEL_ID) ? current : [VOICE_MODEL_ID, ...current]);
    setDraft((current) => current?.providerId === "ollama" ? { ...current, model: VOICE_MODEL_ID } : current);
    setModelStatus(locale === "th" ? `${VOICE_MODEL_ID} ติดตั้งและ warm-up แล้ว` : `${VOICE_MODEL_ID} is installed and warmed.`);
  }, [locale, pendingVoiceModelInstallId, runtime]);

  useEffect(() => {
    if (!pendingVoiceModelInstallId) return;
    const timeout = window.setTimeout(() => {
      setPendingVoiceModelInstallId(null);
      setVoiceModelReady(false);
      setModelStatus(locale === "th" ? "การติดตั้ง Voice model ใช้เวลานานเกินกำหนด" : "Voice model installation timed out.");
    }, 31 * 60 * 1_000);
    return () => window.clearTimeout(timeout);
  }, [locale, pendingVoiceModelInstallId]);

  useEffect(() => {
    if (draft?.providerId === "ollama") return;
    setPendingModelDiscoveryId(null);
    setPendingVoiceModelInstallId(null);
    setDiscoveredModels([]);
    setVoiceModelReady(null);
    setModelStatus("");
  }, [draft?.providerId]);

  useEffect(() => {
    if (draft?.providerId !== "chatgpt-plan") return;
    let cancelled = false;
    void Promise.all([
      window.ocpShell.listChatGPTPlanAccounts(),
      window.ocpShell.getActiveChatGPTPlanAccount(),
      window.ocpShell.listChatGPTPlanModels(),
    ]).then(([accounts, active, models]) => {
      if (cancelled) return;
      setChatGPTAccounts(accounts);
      setActiveChatGPT(active);
      setChatGPTModels(models);
      if (active && draft.model.trim().length === 0 && models[0]) {
        setDraft({ ...draft, model: models[0].slug, baseUrl: "https://api.openai.com/v1" });
      }
    }).catch(() => undefined);
    return () => { cancelled = true; };
  }, [draft?.providerId]);

  if (!ai || !draft || !authoritative) {
    return <section className="control-page control-unavailable" aria-live="polite"><span>{t("ai.eyebrow")}</span><h1>{t("ai.unavailable.title")}</h1><p>{runtime ? t("ai.unavailable.runtime") : t("ai.unavailable.start")}</p></section>;
  }

  // Live Voice is not the stand-alone TTS test. Report the Runtime-owned
  // Cloud error separately from microphone capture status in AI & Voice Settings.
  const inputReason = runtime?.voice?.inputReason ?? "";
  const cloudVoiceFailed = (runtime?.voice?.inputState === "degraded" || runtime?.voice?.inputState === "error")
    && /^(live-voice-|asr-)/.test(inputReason);
  const cloudVoiceDetail = inputReason === "live-voice-quota-exceeded"
    ? (locale === "th" ? "Gemini Live ใช้โควต้าครบแล้ว ตรวจสอบข้อจำกัดใน Google AI Studio" : "Gemini Live quota exhausted. Check Google AI Studio limits.")
    : inputReason === "live-voice-rate-limited"
      ? (locale === "th" ? "Gemini Live ถึงขีดจำกัดการใช้งานชั่วคราว (429)" : "Gemini Live is temporarily rate-limited (429).")
      : inputReason === "live-voice-auth-failed"
        ? (locale === "th" ? "Gemini Live ไม่ยอมรับ API key หรือสิทธิ์การใช้งาน" : "Gemini Live rejected the API key or permission.")
        : (locale === "th" ? "เชื่อมต่อบริการเสียง Cloud ไม่สำเร็จ ตรวจสอบ Proxy เครือข่าย และใบรับรอง TLS (ไม่ได้หมายความว่าไมโครโฟนเสีย)" : "Cloud voice connection failed. Check proxy, network and TLS certificates (this does not mean the microphone failed).");
  const modelBusy = pendingModelDiscoveryId !== null || pendingVoiceModelInstallId !== null;
  const localOllama = draft.providerId === "ollama" && isLocalOllamaBaseUrl(draft.baseUrl);
  const update = (patch: Partial<AIControlSettings>): void => { setDraft({ ...draft, ...patch }); setMode("idle"); setErrorCode(""); };
  const discoverOllamaModels = (): void => {
    if (draft.providerId !== "ollama" || modelBusy || pending) return;
    setDiscoveredModels([]);
    setVoiceModelReady(null);
    setModelStatus(locale === "th" ? "กำลังตรวจ Ollama และโมเดลที่ติดตั้ง…" : "Checking Ollama and installed models…");
    void window.ocpShell.sendRuntimeCommand({ type: "control.ai.discover", settings: draft })
      .then((id) => setPendingModelDiscoveryId(id))
      .catch(() => {
        setVoiceModelReady(false);
        setModelStatus(locale === "th" ? "เริ่มค้นหาโมเดล Ollama ไม่ได้" : "Could not start Ollama model discovery.");
      });
  };
  const installVoiceModel = (): void => {
    if (draft.providerId !== "ollama" || modelBusy || pending) return;
    if (!localOllama) {
      setVoiceModelReady(false);
      setModelStatus(locale === "th" ? "ติดตั้งอัตโนมัติรองรับเฉพาะ Ollama ในเครื่อง (localhost)" : "Automatic installation is available only for local Ollama (localhost)." );
      return;
    }
    const settings = { ...draft, model: VOICE_MODEL_ID };
    setModelStatus(locale === "th" ? `กำลังเตรียม ${VOICE_MODEL_ID} และ warm-up…` : `Preparing ${VOICE_MODEL_ID} and warming it up…`);
    void window.ocpShell.sendRuntimeCommand({ type: "control.ai.install-voice-model", settings })
      .then((id) => setPendingVoiceModelInstallId(id))
      .catch(() => setModelStatus(locale === "th" ? "เริ่มติดตั้ง Voice model ไม่ได้" : "Could not start Voice model installation."));
  };
  const submit = (type: "save" | "ai-test" | "voice-test"): void => {
    if (type !== "voice-test") {
      const validationError = aiControlSettingsValidationError(draft);
      if (validationError) { setMode("failed"); setErrorCode(validationError); return; }
    }
    setMode("working"); setErrorCode("");
    const commandType = type === "save" ? "control.ai.update" : type === "ai-test" ? "control.ai.test" : "control.voice.test";
    void window.ocpShell.sendRuntimeCommand({ type: commandType, settings: draft })
      .then((id) => setPending({ id, type }))
      .catch(() => { setMode("failed"); setErrorCode("adapter-unavailable"); });
  };
  const saveCredential = (providerId: CredentialProviderId, credential: string, clear: () => void): void => {
    const transient = credential;
    clear();
    setCredentialStatus("Saving securely…");
    void window.ocpShell.storeProviderCredential(providerId, transient).then((result) => {
      setCredentialStatus(result.ok ? "Credential stored in the OS keystore." : result.code === "broker-unavailable" ? "Secure credential broker is unavailable; restart OCP Runtime and try again." : result.code === "invalid-request" ? "Credential was rejected by the secure boundary." : result.code === "keystore-unavailable" ? "Windows secure credential store rejected the write; restart OCP Runtime and try again." : result.code === "broker-timeout" ? "Secure credential broker timed out; restart OCP Runtime and try again." : "Secure credential broker failed before the key was stored.");
    }).catch(() => setCredentialStatus("Secure credential broker is unavailable."));
  };
  const refreshChatGPTState = async (): Promise<void> => {
    const [accounts, active, models] = await Promise.all([
      window.ocpShell.listChatGPTPlanAccounts(),
      window.ocpShell.getActiveChatGPTPlanAccount(),
      window.ocpShell.listChatGPTPlanModels(),
    ]);
    setChatGPTAccounts(accounts);
    setActiveChatGPT(active);
    setChatGPTModels(models);
  };
  const signInChatGPT = (): void => {
    setChatGPTBusy(true);
    setCredentialStatus(locale === "th" ? "กำลังเปิด Sign in with ChatGPT…" : "Opening Sign in with ChatGPT…");
    void window.ocpShell.signInChatGPTPlan().then(async (result) => {
      if (!result.ok) {
        setCredentialStatus(locale === "th" ? `เชื่อมต่อ ChatGPT ไม่สำเร็จ (${result.code})` : `ChatGPT connection failed (${result.code}).`);
        return;
      }
      await refreshChatGPTState();
      const models = await window.ocpShell.listChatGPTPlanModels();
      const selectedModel = models[0]?.slug ?? (draft.model || "gpt-6.1-sol");
      setDraft({ ...draft, providerId: "chatgpt-plan", baseUrl: "https://api.openai.com/v1", model: selectedModel });
      setCredentialStatus(locale === "th" ? `เชื่อมต่อ ${result.summary.email} แล้ว` : `Connected ${result.summary.email}.`);
    }).catch(() => setCredentialStatus(locale === "th" ? "เปิดการเชื่อมต่อ ChatGPT ไม่ได้" : "Could not start ChatGPT connection."))
      .finally(() => setChatGPTBusy(false));
  };
  const selectChatGPT = (profileId: string): void => {
    setChatGPTBusy(true);
    void window.ocpShell.selectChatGPTPlanAccount(profileId).then(async (account) => {
      setActiveChatGPT(account);
      await refreshChatGPTState();
    }).finally(() => setChatGPTBusy(false));
  };
  const signOutChatGPT = (): void => {
    if (!activeChatGPT) return;
    setChatGPTBusy(true);
    void window.ocpShell.signOutChatGPTPlan(activeChatGPT.profileId).then(async () => {
      await refreshChatGPTState();
      setCredentialStatus(locale === "th" ? "ออกจาก ChatGPT สำหรับ OCP แล้ว" : "Disconnected ChatGPT from OCP.");
    }).finally(() => setChatGPTBusy(false));
  };
  const changeProvider = (providerId: AIControlSettings["providerId"]): void => {
    if (providerId === "chatgpt-plan") {
      update({ providerId, baseUrl: "https://api.openai.com/v1", model: draft.model.trim() || "gpt-6.1-sol" });
      return;
    }
    if (providerId === "ollama") {
      update({
        providerId,
        baseUrl: draft.providerId === "ollama" && draft.baseUrl.trim() ? draft.baseUrl : "http://127.0.0.1:11434",
        model: draft.providerId === "ollama" && draft.model.trim() ? draft.model : VOICE_MODEL_ID,
      });
      setDiscoveredModels([]);
      setVoiceModelReady(null);
      setModelStatus("");
      return;
    }
    update({ providerId });
  };
  const chatGPTPlan = draft.providerId === "chatgpt-plan";
  const cloud = draft.providerId === "openai-compatible";
  const configurable = draft.providerId !== "offline";
  const dirty = JSON.stringify(draft) !== JSON.stringify(authoritative);
  // The Runtime command result and provider probe can arrive in different
  // snapshots. Never claim "Not tested" after an acknowledged successful test.
  // A pending configuration edit invalidates the old probe status.
  const testSucceeded = !dirty && (ai.provider.test.status === "succeeded" || ai.provider.reachable);
  const testChecking = pending?.type === "ai-test" || ai.provider.test.status === "testing";
  const testFailed = !dirty && ai.provider.test.status === "failed";
  const actionState = aiVoiceTestActionState({
    providerId: draft.providerId, ttsEnabled: draft.ttsEnabled,
    dirty, working: mode === "working", testing: testChecking,
  });

  return <section className="control-page ai-control-page">
    <div className="control-page-heading"><div><span>{t("ai.eyebrow")}</span><h1>{t("ai.title")}</h1><p>{t("ai.subtitle")}</p></div><button className="button primary" disabled={!dirty || mode === "working"} onClick={() => submit("save")} type="button">{pending?.type === "save" ? t("ai.saving") : t("ai.save")}</button></div>
    <div className={`settings-result ${mode}`} aria-live="polite">{commandMessage(mode, errorCode, t("ai.sync"), locale)}</div>
    <div className="ai-card-grid">
      <article className="control-card ai-provider-card"><h2>{t("ai.provider_card")}</h2><p>{t("ai.provider_detail")}</p>
        <div className="form-grid"><label>{t("ai.provider")}<select value={draft.providerId} onChange={(event) => changeProvider(event.target.value as AIControlSettings["providerId"])}><option value="offline">{t("ai.provider.offline")}</option><option value="ollama">{t("ai.provider.ollama")}</option><option value="openai-compatible">{t("ai.provider.cloud")}</option><option value="chatgpt-plan">ChatGPT plan</option></select></label><label>{t("ai.model")}<input disabled={!configurable} maxLength={160} onChange={(event) => update({ model: event.target.value })} placeholder={cloud ? t("ai.cloud_model_placeholder") : t("ai.local_model_placeholder")} value={draft.model} /></label><label>{t("ai.base_url")}<input disabled={!configurable || chatGPTPlan} maxLength={2048} onChange={(event) => update({ baseUrl: event.target.value })} placeholder={chatGPTPlan ? "https://api.openai.com/v1" : cloud ? t("ai.cloud_url_placeholder") : t("ai.local_url_placeholder")} value={draft.baseUrl} /></label><label>{t("ai.timeout")}<select value={draft.timeoutSeconds} disabled={!configurable} onChange={(event) => update({ timeoutSeconds: Number(event.target.value) as AIControlSettings["timeoutSeconds"] })}>{aiTimeoutSeconds.map((seconds) => <option key={seconds} value={seconds}>{seconds} s</option>)}</select></label></div>
        {draft.providerId === "ollama" ? <div className="ai-model-readiness">
          <div className="ai-model-readiness-copy"><strong>{locale === "th" ? "Hover Voice model" : "Hover Voice model"}</strong><span>{VOICE_MODEL_ID}</span>{modelStatus ? <small>{modelStatus}</small> : <small>{locale === "th" ? "ตรวจว่ามีโมเดลนี้ก่อนใช้ Hover Voice" : "Check that this model is installed before using Hover Voice."}</small>}</div>
          <div className="ai-model-readiness-actions"><button className="button" disabled={modelBusy || mode === "working"} onClick={discoverOllamaModels} type="button">{pendingModelDiscoveryId ? (locale === "th" ? "กำลังตรวจ…" : "Checking…") : (locale === "th" ? "ตรวจโมเดล" : "Check models")}</button>{voiceModelReady === false ? <button className="button primary" disabled={modelBusy || mode === "working" || !localOllama} onClick={installVoiceModel} type="button">{pendingVoiceModelInstallId ? (locale === "th" ? "กำลังติดตั้ง…" : "Installing…") : (locale === "th" ? "ติดตั้ง Voice model" : "Install Voice model")}</button> : null}</div>
          {voiceModelReady === true ? <span className="ai-model-ready">✓ {locale === "th" ? "พร้อมใช้งาน" : "Ready"}</span> : voiceModelReady === false ? <span className="ai-model-required">{localOllama ? (locale === "th" ? "ต้องติดตั้งก่อนใช้ Hover Voice" : "Install before using Hover Voice") : (locale === "th" ? "Remote Ollama: ติดตั้งโมเดลที่ server เอง" : "Remote Ollama: install the model on that server")}</span> : null}
          {discoveredModels.length > 0 ? <div className="ai-model-list">{discoveredModels.map((model) => <button className={draft.model === model ? "selected" : ""} disabled={modelBusy} key={model} onClick={() => update({ model })} type="button">{model}</button>)}</div> : null}
        </div> : null}
        <ToggleRow checked={draft.semanticEmotionEnabled ?? true} disabled={false} detail={t("ai.semantic_emotion.detail", "Use bounded structured emotion/intensity/gesture metadata for expression and embodiment. This never grants tool or movement authority.")} label={t("ai.semantic_emotion", "Semantic emotion metadata")} onChange={(semanticEmotionEnabled) => update({ semanticEmotionEnabled })} />
        {cloud ? <div className="credential-row"><label>{t("ai.key.cloud")}<input aria-label={t("ai.key.cloud")} autoComplete="off" maxLength={4096} onChange={(event) => setCloudKey(event.target.value)} placeholder={ai.credentials.openAiCompatiblePresent ? t("ai.key.replace") : t("ai.key.paste")} type="password" value={cloudKey} /></label><button className="button" disabled={!ai.credentials.brokerAvailable || !cloudKey.trim()} onClick={() => saveCredential("openai-compatible", cloudKey, () => setCloudKey(""))} type="button">{t("ai.key.save")}</button></div> : null}
        {chatGPTPlan ? <div className="credential-row chatgpt-plan-row"><div><strong>{activeChatGPT ? activeChatGPT.displayName : (locale === "th" ? "ยังไม่ได้เชื่อมต่อ ChatGPT" : "ChatGPT is not connected")}</strong><small>{activeChatGPT ? `${activeChatGPT.email} · ${activeChatGPT.workspaceLabel}` : (locale === "th" ? "ใช้สิทธิ์ ChatGPT plan ผ่าน OAuth โดยไม่ต้องวาง API key" : "Use eligible ChatGPT plan allowance through OAuth without pasting an API key.")}</small></div>{activeChatGPT ? <><select aria-label="ChatGPT account" disabled={chatGPTBusy} onChange={(event) => selectChatGPT(event.target.value)} value={activeChatGPT.profileId}>{chatGPTAccounts.map((account) => <option key={account.profileId} value={account.profileId}>{account.email} · {account.workspaceLabel}</option>)}</select><button className="button" disabled={chatGPTBusy} onClick={signOutChatGPT} type="button">{locale === "th" ? "ออกจากระบบ" : "Sign out"}</button></> : <button className="button primary" disabled={chatGPTBusy || !ai.credentials.brokerAvailable} onClick={signInChatGPT} type="button">{chatGPTBusy ? (locale === "th" ? "กำลังเชื่อมต่อ…" : "Connecting…") : "Continue with ChatGPT"}</button>}</div> : null}
        {chatGPTPlan && chatGPTModels.length > 0 ? <div className="form-grid"><label>{locale === "th" ? "โมเดลจาก ChatGPT plan" : "ChatGPT plan model"}<select value={draft.model} onChange={(event) => update({ model: event.target.value })}>{chatGPTModels.map((item) => <option key={item.slug} value={item.slug}>{item.displayName}</option>)}</select></label></div> : null}
        <div className="test-row"><span aria-live="polite" className={testSucceeded ? "test-ready" : ""}>{testChecking ? t("ai.testing") : dirty ? (locale === "th" ? "การตั้งค่าเปลี่ยนแล้ว · กรุณาบันทึกและทดสอบใหม่" : "Settings changed · Save and test again") : testSucceeded ? t("ai.reachable") : testFailed ? (locale === "th" ? "ทดสอบการเชื่อมต่อไม่สำเร็จ" : "Connection test failed") : draft.providerId === "offline" ? t("ai.offline_mode") : t("ai.not_tested")}</span>{dirty && <button className="button primary" disabled={!actionState.canSave} onClick={() => submit("save")} type="button">{t("ai.save")}</button>}<button className="button" disabled={!actionState.canTestConnection} onClick={() => submit("ai-test")} type="button">{t("ai.test")}</button></div>
      </article>
      <article className="control-card voice-card"><h2>{t("ai.voice_card")}</h2><p>{t("ai.voice_detail")}</p>
        {cloudVoiceFailed && <div className="settings-result failed" role="alert">{cloudVoiceDetail}</div>}
        <ToggleRow checked={draft.ttsEnabled} disabled={false} detail={t("ai.enable_tts.detail")} label={t("ai.enable_tts")} onChange={(ttsEnabled) => update({ ttsEnabled })} />
        <ToggleRow checked={draft.voiceWakeWordEnabled ?? false} disabled={false} detail={t("ai.wake_word.detail", "Opt-in only. The microphone waits for the wake word locally; wake-word audio is not sent to a cloud fallback.")} label={t("ai.wake_word", "Offline wake word")} onChange={(voiceWakeWordEnabled) => update({ voiceWakeWordEnabled })} />
        {draft.voiceWakeWordEnabled ? <div className="form-grid"><label>{t("ai.wake_word.model_dir", "Wake-word model directory")}<input maxLength={4096} onChange={(event) => update({ voiceWakeWordModelDir: event.target.value })} placeholder={t("ai.wake_word.model_dir_placeholder", "Leave blank for OCP's local model directory")} value={draft.voiceWakeWordModelDir ?? ""} /><small>{t("ai.wake_word.privacy", "Local sherpa-onnx only · no network fallback · microphone remains active while wake-word listening is enabled.")}</small></label></div> : null}
        <div className="form-grid"><label>{t("ai.voice_mode", "Voice Mode")}<select disabled={!draft.ttsEnabled} value={draft.chatVoiceMode ?? "on-demand"} onChange={(event) => update({ chatVoiceMode: event.target.value as AIControlSettings["chatVoiceMode"] })}>{chatVoiceModes.map((voiceMode) => <option key={voiceMode} value={voiceMode}>{t(`ai.voice_mode.${voiceMode}`, voiceMode === "off" ? "Off" : voiceMode === "on-demand" ? "On demand" : voiceMode === "auto-speak" ? "Auto Speak" : "Live Voice")}</option>)}</select></label><label>{t("ai.live_voice_provider", "Live Voice provider")}<select disabled={draft.chatVoiceMode !== "live-voice"} value={draft.liveVoiceProviderId ?? "gemini-live"} onChange={(event) => update({ liveVoiceProviderId: event.target.value as AIControlSettings["liveVoiceProviderId"] })}>{liveVoiceProviderIds.map((providerId) => <option key={providerId} value={providerId}>{providerId === "gemini-live" ? "Gemini Live" : "OpenAI Realtime 2.1"}</option>)}</select></label><label>{t("ai.voice_provider")}<select value={draft.ttsProviderId} onChange={(event) => update({ ttsProviderId: event.target.value as AIControlSettings["ttsProviderId"] })}><option value="auto">{locale === "th" ? "อัตโนมัติ — Gemini → Windows" : "Auto — Gemini → Windows"}</option><option value="gemini">{locale === "th" ? "Gemini Cloud เท่านั้น" : "Gemini Cloud only"}</option><option value="system">{t("ai.voice_system")}</option></select></label><label>{t("ai.tts_model")}<select disabled={draft.ttsProviderId === "system"} value={draft.ttsModel} onChange={(event) => update({ ttsModel: event.target.value as AIControlSettings["ttsModel"] })}>{ttsModelIds.filter((model) => model === "gemini-3.8-flash-tts" || model === draft.ttsModel).map((model) => <option key={model} value={model}>{model === "gemini-3.8-flash-tts" ? "Gemini 3.8 Flash TTS — Stable" : model === "gemini-3.8-flash-lite-tts" ? "Gemini 3.8 Flash-Lite TTS — legacy / avoid for Thai" : model === "gemini-2.5-flash-preview-tts" ? t("ai.tts_model.economy") : t("ai.tts_model.streaming")}</option>)}</select></label><label>{t("ai.voice_source")}<select value={draft.ttsVoiceMode ?? "character"} onChange={(event) => update({ ttsVoiceMode: event.target.value as AIControlSettings["ttsVoiceMode"] })}>{ttsVoiceModes.map((mode) => <option key={mode} value={mode}>{t(`ai.voice_source.${mode}`)}</option>)}</select></label><label>{t("ai.voice_gender")}<select disabled={(draft.ttsVoiceMode ?? "character") !== "custom"} value={draft.ttsVoiceGender ?? "neutral"} onChange={(event) => update({ ttsVoiceGender: event.target.value as AIControlSettings["ttsVoiceGender"] })}>{ttsVoiceGenders.map((gender) => <option key={gender} value={gender}>{t(`ai.voice_gender.${gender}`)}</option>)}</select></label><label>{t("ai.voice_age")}<select disabled={(draft.ttsVoiceMode ?? "character") !== "custom"} value={draft.ttsVoiceAge ?? "adult"} onChange={(event) => update({ ttsVoiceAge: event.target.value as AIControlSettings["ttsVoiceAge"] })}>{ttsVoiceAges.map((age) => <option key={age} value={age}>{t(`ai.voice_age.${age}`)}</option>)}</select></label><label>{t("ai.thai_speech_style")}<select disabled={(draft.ttsVoiceMode ?? "character") !== "custom"} value={draft.thaiSpeechStyle ?? "neutral"} onChange={(event) => update({ thaiSpeechStyle: event.target.value as AIControlSettings["thaiSpeechStyle"] })}>{thaiSpeechStyles.map((style) => <option key={style} value={style}>{t(`ai.thai_speech_style.${style}`)}</option>)}</select></label><label>{t("ai.voice_advanced")}<select disabled={(draft.ttsVoiceMode ?? "character") === "character"} value={draft.ttsVoice} onChange={(event) => update({ ttsVoice: event.target.value as AIControlSettings["ttsVoice"] })}>{ttsVoiceIds.map((voice) => <option key={voice} value={voice}>{voice === "auto" ? t("ai.voice_automatic") : voice}</option>)}</select></label></div>
        <p className="voice-profile-source">{t((draft.ttsVoiceMode ?? "character") === "character" ? "ai.voice_profile.character_detail" : "ai.voice_profile.custom_detail", undefined, { gender: t(`ai.voice_gender.${draft.ttsVoiceGender ?? "neutral"}`), age: t(`ai.voice_age.${draft.ttsVoiceAge ?? "adult"}`), style: t(`ai.thai_speech_style.${draft.thaiSpeechStyle ?? "neutral"}`) })}</p>
        {draft.chatVoiceMode === "live-voice" && draft.liveVoiceProviderId === "openai-realtime" ? <div className="credential-row"><label>{t("ai.key.openai_realtime", "OpenAI Realtime API key")}<input aria-label={t("ai.key.openai_realtime", "OpenAI Realtime API key")} autoComplete="off" maxLength={4096} onChange={(event) => setOpenAiRealtimeKey(event.target.value)} placeholder={ai.credentials.openAiRealtimePresent ? t("ai.key.replace") : t("ai.key.paste", "Paste API key")} type="password" value={openAiRealtimeKey} /></label><button className="button" disabled={!ai.credentials.brokerAvailable || !openAiRealtimeKey.trim()} onClick={() => saveCredential("openai-realtime", openAiRealtimeKey, () => setOpenAiRealtimeKey(""))} type="button">{t("ai.key.save")}</button></div> : null}
        <div className="credential-row"><label>{t("ai.key.gemini")}<input aria-label={t("ai.key.gemini")} autoComplete="off" maxLength={4096} onChange={(event) => setGeminiKey(event.target.value)} placeholder={ai.credentials.geminiPresent ? t("ai.key.replace") : t("ai.key.paste_gemini")} type="password" value={geminiKey} /></label><button className="button" disabled={!ai.credentials.brokerAvailable || !geminiKey.trim()} onClick={() => saveCredential("gemini-cloud", geminiKey, () => setGeminiKey(""))} type="button">{t("ai.key.save")}</button></div>
        <div className="test-row"><span className={ai.voiceTest.status === "succeeded" ? "test-ready" : ""}>{dirty ? (locale === "th" ? "บันทึกการตั้งค่าก่อนทดสอบเสียง" : "Save settings before testing voice") : ai.voiceTest.status === "testing" ? t("ai.voice.testing") : ai.voiceTest.status === "succeeded" ? t("ai.voice.success") : t("ai.voice.test_ready")}</span>{dirty && <button className="button primary" disabled={!actionState.canSave} onClick={() => submit("save")} type="button">{t("ai.save")}</button>}<button className="button" disabled={!actionState.canTestVoice} onClick={() => submit("voice-test")} type="button">{t("ai.test_voice")}</button></div>
      </article>
    </div>
    <p className="credential-status" aria-live="polite">{credentialStatus || (ai.credentials.brokerAvailable ? t("ai.credentials.stored") : t("ai.credentials.unavailable"))}</p>
  </section>;
}

function updateErrorMessage(errorCode: string): string {
  if (errorCode in updateMessages) return updateMessages[errorCode as UpdateMessageCode];
  if (errorCode === "adapter-unavailable") return "The authenticated Runtime adapter is unavailable.";
  if (errorCode === "runtime-timeout") return "Runtime did not confirm the update request in time.";
  if (errorCode === "update-check-busy") return "An update check is already running.";
  return "Runtime could not complete the update request.";
}

function UpdatesPage({ runtime, locale }: Readonly<{ runtime: RuntimeSnapshot | null; locale: LocaleName }>): ReactElement {
  const updates = runtime?.controlCenter?.updates ?? null;
  const [pending, setPending] = useState<Readonly<{ id: string; type: "check" | "apply" | "restart-policy" }> | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [errorCode, setErrorCode] = useState("");
  const t = (key: string, fallback?: string, values?: Readonly<Record<string, string | number>>): string => translate(locale, key, fallback, values);

  useEffect(() => {
    if (!pending || !runtime) return;
    const result = runtime.commandResults.find((candidate) => candidate.id === pending.id);
    if (!result) return;
    if (result.status === "accepted") {
      if (pending.type === "apply" && runtime.controlCenter?.updates && ["apply-requested", "stopping", "validating", "swapping", "restarting"].includes(runtime.controlCenter.updates.state)) setPending(null);
      return;
    }
    setPending(null);
    setErrorCode(result.status === "failed" ? result.errorCode : "");
  }, [pending, runtime]);

  useEffect(() => {
    if (!pending) return;
    const timeout = window.setTimeout(() => {
      setPending(null);
      setErrorCode("runtime-timeout");
    }, pending.type === "check" ? 70_000 : 10_000);
    return () => window.clearTimeout(timeout);
  }, [pending]);

  if (!updates) {
    return <section className="control-page control-unavailable" aria-live="polite"><span>{t("updates.eyebrow")}</span><h1>{t("updates.unavailable.title")}</h1><p>{runtime ? t("updates.unavailable.runtime") : t("updates.unavailable.start")}</p></section>;
  }

  const submit = (type: "check" | "apply"): void => {
    setErrorCode("");
    const command = type === "check" ? { type: "control.update.check" } as const : updateApplyCommandForDecision("confirm", updates.canApply);
    if (!command) return;
    void window.ocpShell.sendRuntimeCommand(command)
      .then((id) => setPending({ id, type }))
      .catch(() => setErrorCode("adapter-unavailable"));
  };
  const submitInstallOnRestart = (enabled: boolean): void => {
    setErrorCode("");
    void window.ocpShell.sendRuntimeCommand({ type: "control.update.install-on-restart", enabled })
      .then((id) => setPending({ id, type: "restart-policy" }))
      .catch(() => setErrorCode("adapter-unavailable"));
  };
  const cancelApply = (): void => setConfirming(false);
  const confirmApply = (): void => {
    setConfirming(false);
    submit("apply");
  };
  const busy = pending !== null || updates.state === "checking" || ["apply-requested", "stopping", "validating", "swapping", "restarting"].includes(updates.state);
  const statusMessage = errorCode ? updateErrorMessage(errorCode) : updates.message;
  const nextCheckMinutes = Math.max(0, Math.ceil(updates.nextAutomaticCheckSeconds / 60));
  const automaticStatus = updates.automaticChecksEnabled
    ? t("updates.automatic.enabled", undefined, { minutes: nextCheckMinutes })
    : t("updates.automatic.disabled");
  const trustStatus = updates.channel === "stable"
    ? (updates.stableTrustReady ? t("updates.trust.ready") : t("updates.trust.pending"))
    : t("updates.trust.preview");

  return <section className="control-page updates-control-page">
    <div className="control-page-heading"><div><span>{t("updates.eyebrow")}</span><h1>{t("updates.title")}</h1><p>{t("updates.subtitle")}</p></div><button className="button primary" disabled={!updates.canCheck || busy} onClick={() => submit("check")} type="button">{pending?.type === "check" || updates.state === "checking" ? t("updates.checking") : t("updates.check")}</button></div>
    <div className={`settings-result ${errorCode ? "failed" : updates.state === "applied" ? "succeeded" : busy ? "working" : "idle"}`} aria-live="polite">{statusMessage}</div>
    <div className="update-card-grid">
      <article className="control-card update-status-card"><h2>{t("updates.release")}</h2><p>{t("updates.release.detail")}</p><dl className="update-facts"><div><dt>{t("updates.current")}</dt><dd>{updates.currentVersion}</dd></div><div><dt>{t("updates.channel")}</dt><dd className="update-channel-pill">{updates.channel}</dd></div><div><dt>{t("updates.target")}</dt><dd>{updates.targetVersion || t("updates.none")}</dd></div><div><dt>{t("updates.runtime_state")}</dt><dd>{updates.state.replaceAll("-", " ")}</dd></div><div><dt>{t("updates.automatic.label")}</dt><dd>{automaticStatus}</dd></div><div><dt>{t("updates.trust.label")}</dt><dd>{trustStatus}</dd></div></dl></article>
      <article className="control-card update-security-card"><h2>{t("updates.security")}</h2><p>{t("updates.security.detail")}</p><ul><li>{t("updates.security.manifest")}</li><li>{t("updates.security.signature")}</li><li>{t("updates.security.no_source")}</li><li>{t("updates.security.rollback")}</li></ul></article>
      <article className="control-card update-actions-card"><h2>{t("updates.install_card")}</h2><p>{t("updates.install_detail")}</p><div className="update-action-buttons"><button className="button primary update-apply-button" disabled={!updates.canApply || busy} onClick={() => setConfirming(true)} type="button">{t("updates.install")}</button><button className="button secondary update-apply-button" disabled={!updates.canApply || busy} onClick={() => submitInstallOnRestart(!updates.installOnRestart)} type="button">{updates.installOnRestart ? t("updates.install_restart.cancel") : t("updates.install_restart")}</button></div><small>{updates.installOnRestart ? t("updates.install_restart.scheduled", undefined, { version: updates.targetVersion }) : updates.canApply ? t("updates.install_ready", undefined, { version: updates.targetVersion }) : t("updates.install_check")}</small></article>
    </div>
    {confirming ? <div className="update-confirm-backdrop"><div aria-describedby="update-confirm-detail" aria-labelledby="update-confirm-title" aria-modal="true" className="update-confirm-dialog" role="alertdialog"><span>{t("updates.confirm.eyebrow")}</span><h2 id="update-confirm-title">{t("updates.confirm.title", undefined, { version: updates.targetVersion })}</h2><p id="update-confirm-detail">{t("updates.confirm.detail")}</p><div><button autoFocus className="button secondary" onClick={cancelApply} type="button">{t("common.cancel")}</button><button className="button primary" disabled={!updates.canApply} onClick={confirmApply} type="button">{t("common.confirm_install")}</button></div></div></div> : null}
  </section>;
}

export function ControlCenter({ page, runtime, setPage, locale = "en", onAppearancePreview, onRunSetup }: Readonly<{
  page: ControlCenterPage;
  runtime: RuntimeSnapshot | null;
  setPage: (page: ControlCenterPage) => void;
  locale?: LocaleName;
  onAppearancePreview?: (settings: ControlCenterSettings) => void;
  onRunSetup?: () => void;
}>): ReactElement {
  const t = (key: string, fallback?: string): string => translate(locale, key, fallback);
  return <main className="control-center-layout">
    <aside className="control-center-nav panel"><div><span>{t("control.eyebrow")}</span><h2>{t("control.title")}</h2><p>{t("control.subtitle")}</p></div><nav aria-label={t("control.title")}>{(Object.keys(pageCopy) as ControlCenterPage[]).map((target) => { const copy = pageCopy[target]; return <button aria-current={page === target ? "page" : undefined} className={page === target ? "selected" : ""} key={target} onClick={() => setPage(target)} type="button"><i aria-hidden="true">{copy.glyph}</i><span><b>{t(copy.labelKey)}</b><small>{target === "updates" && runtime?.controlCenter?.updates?.canApply
        ? `${t("updates.install")} ${runtime.controlCenter.updates.targetVersion}`
        : t(copy.detailKey)}</small></span></button>; })}</nav><div className="control-runtime-state"><i className={runtime ? "connected" : ""} />{runtime ? t("control.runtime.connected") : t("control.runtime.unavailable")}</div></aside>
    {page === "settings" ? <SettingsPage locale={locale} onPreviewAppearance={onAppearancePreview} onRunSetup={onRunSetup} runtime={runtime} /> : page === "ai-voice" ? <AIAndVoicePage locale={locale} runtime={runtime} /> : page === "background-tasks" ? <BackgroundTasks locale={locale} runtime={runtime}/> : <UpdatesPage locale={locale} runtime={runtime} />}
  </main>;
}
