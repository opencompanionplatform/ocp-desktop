import {
  ActionBarMorePrimitive,
  ActionBarPrimitive,
  AuiIf,
  ComposerPrimitive,
  MessagePrimitive,
  ThreadPrimitive,
} from "@assistant-ui/react";
import {
  ArrowUp,
  Check,
  ChevronDown,
  Copy,
  MessageSquare,
  Mic,
  MoreHorizontal,
  PanelLeftClose,
  PanelLeftOpen,
  Pencil,
  Plus,
  RefreshCw,
  Settings,
  Sparkles,
  Square,
  Users,
  Volume2,
  Captions,
  History,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState, type ReactElement } from "react";

import type { RuntimeBridgeCommand, RuntimeChatPresentation, RuntimeSnapshot } from "../../electron/runtime-bridge";
import type { LocaleName } from "../contracts/appearance";
import { characterDisplayName } from "../contracts/character-presentation";
import { buildPreviewFrameSource } from "../contracts/preview-frame";
import { OcpDictationAdapter } from "../contracts/ocp-dictation-adapter";
import { translate } from "../i18n";
import { OcpAssistantRuntimeProvider } from "./OcpAssistantRuntimeProvider";
import { AccountControl } from "./AccountControl";
import "../live-voice.css";

type ChatViewProps = Readonly<{ runtime: RuntimeSnapshot | null; locale: LocaleName; storeAvailable?: boolean; compact?: boolean }>;

function isLiveTranscriptMessage(message: RuntimeSnapshot["chat"]["messages"][number]): boolean {
  // Pre-provenance local QA messages used an immutable Runtime-owned Live turn ID.
  // Preserve their visibility preference without tagging unrelated typed chat.
  return message.origin === "live-voice" || /^live-\d+-\d+-turn-\d+(?::assistant)?$/.test(message.id);
}

function IconButton({ label, children, className = "", disabled = false, onClick }: Readonly<{
  label: string;
  children: ReactElement;
  className?: string;
  disabled?: boolean;
  onClick?: () => void;
}>): ReactElement {
  return <button aria-label={label} className={`gpt-icon-button ${className}`} disabled={disabled} onClick={onClick} title={label} type="button">{children}</button>;
}

function EditComposer({ cancelLabel, saveLabel }: Readonly<{ cancelLabel: string; saveLabel: string }>): ReactElement {
  return <ComposerPrimitive.Root className="gpt-edit-composer">
    <ComposerPrimitive.Input aria-label="Edit message" rows={2} />
    <div><ComposerPrimitive.Cancel type="button">{cancelLabel}</ComposerPrimitive.Cancel><ComposerPrimitive.Send type="button">{saveLabel}</ComposerPrimitive.Send></div>
  </ComposerPrimitive.Root>;
}

function DictationWaveform({ level }: Readonly<{ level: number }>): ReactElement {
  const [seconds, setSeconds] = useState(0);
  useEffect(() => {
    const id = window.setInterval(() => setSeconds((value) => value + 1), 1000);
    return () => window.clearInterval(id);
  }, []);
  const normalized = Math.min(1, Math.max(0.04, Math.sqrt(Math.max(level, 0)) * 3.2));
  const elapsed = `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;

  return <div className="gpt-dictation-voice" data-recording="true" data-slot="composer-voice">
    <i className="gpt-dictation-dot" aria-hidden="true" />
    <div className="gpt-dictation-bars" aria-hidden="true">
      {Array.from({ length: 14 }, (_, index) => {
        const shape = 0.42 + Math.abs(Math.sin((index + 1) * 0.82)) * 0.58;
        const height = 5 + Math.round(23 * normalized * shape);
        return <span key={index} style={{ height }} />;
      })}
    </div>
    <span className="gpt-dictation-time">{elapsed}</span>
    <ComposerPrimitive.DictationTranscript className="gpt-dictation-transcript" />
  </div>;
}

function Composer({ placeholder, labels, dictationLevel }: Readonly<{
  placeholder: string;
  labels: Readonly<Record<string, string>>;
  dictationLevel: number;
}>): ReactElement {
  return <ComposerPrimitive.Root className="gpt-composer">
    <div className="gpt-composer-row">
      <IconButton disabled label={labels.attachment}><Plus size={20} /></IconButton>
      <AuiIf condition={(state) => state.composer.dictation == null}>
        <ComposerPrimitive.Input addAttachmentOnPaste={false} aria-label={labels.write} autoFocus placeholder={placeholder} rows={1} submitMode="enter" />
      </AuiIf>
      <AuiIf condition={(state) => state.composer.dictation != null}>
        <DictationWaveform level={dictationLevel} />
      </AuiIf>
      <div className="gpt-composer-actions">
        <AuiIf condition={(state) => state.thread.isRunning}>
          <ComposerPrimitive.Cancel aria-label={labels.stop} className="gpt-primary-action" title={labels.stop}><span /></ComposerPrimitive.Cancel>
        </AuiIf>
        <AuiIf condition={(state) => !state.thread.isRunning && state.composer.dictation != null}>
          <ComposerPrimitive.StopDictation aria-label={labels.dictationStop} className={`gpt-icon-button is-current${dictationLevel >= 0.006 ? " has-input-signal" : ""}`} title={labels.dictationStop}><Square size={15} /></ComposerPrimitive.StopDictation>
        </AuiIf>
        <AuiIf condition={(state) => !state.thread.isRunning && state.composer.dictation == null && !state.composer.isEmpty}>
          <ComposerPrimitive.Send aria-label={labels.send} className="gpt-primary-action" title={labels.send}><ArrowUp size={21} /></ComposerPrimitive.Send>
        </AuiIf>
        <AuiIf condition={(state) => !state.thread.isRunning && state.composer.dictation == null && state.composer.isEmpty}>
          <ComposerPrimitive.Dictate aria-label={labels.dictationStart} className="gpt-icon-button" title={labels.dictationStart}><Mic size={19} /></ComposerPrimitive.Dictate>
        </AuiIf>
      </div>
    </div>
  </ComposerPrimitive.Root>;
}

function fallbackPresentation(runtime: RuntimeSnapshot | null): RuntimeChatPresentation {
  const state = runtime?.chat.presentationState ?? (runtime?.chat.status === "thinking" ? "think" : "idle");
  return {
    owner: "chat",
    state,
    sequence: 0,
    turnId: runtime?.chat.activeMessageId ?? "",
    messageId: runtime?.chat.activeMessageId ?? "",
    speechId: "",
    reasonCode: state === "think" ? "turn-active" : "ready",
  };
}

export function ChatView({ runtime, locale, storeAvailable = false, compact = false }: ChatViewProps): ReactElement {
  const [panelCollapsed, setPanelCollapsed] = useState(false);
  const [showLiveHistory, setShowLiveHistory] = useState(false);
  const [showLiveCaptions, setShowLiveCaptions] = useState(false);
  const allMessages = runtime?.chat.messages ?? [];
  const liveMessages = allMessages.filter(isLiveTranscriptMessage);
  const messages = showLiveHistory ? allMessages : allMessages.filter((message) => !isLiveTranscriptMessage(message));
  const isRunning = runtime?.chat.status === "thinking";
  const canSubmit = runtime?.chat.status === "ready";
  const revision = runtime?.chat.revision ?? 0;
  const presentation = runtime?.chat.presentation ?? fallbackPresentation(runtime);
  const activeCompanion = runtime?.characters.find((character) => character.active) ?? null;
  const previewMatches = Boolean(activeCompanion && runtime && runtime.preview.packageId === activeCompanion.packageId && runtime.preview.version === activeCompanion.version);
  const companionFrame = runtime ? buildPreviewFrameSource(runtime.preview, previewMatches) : "";
  const t = useCallback((key: string, fallback: string, values: Readonly<Record<string, string | number>> = {}): string => translate(locale, key, fallback, values), [locale]);
  const thai = locale.startsWith("th");
  const companionDisplayName = activeCompanion
    ? characterDisplayName(activeCompanion.name, activeCompanion.packageId)
    : t("chat.companion_name", "OCP Companion");
  const voicePreparing = presentation.reasonCode === "voice-synthesizing" || runtime?.voice?.status === "synthesizing";
  const stateLabel = useMemo(() => voicePreparing
    ? t("chat.voice_preparing", "Preparing voice…")
    : ({
      idle: t("chat.state_idle", "Idle"),
      think: t("chat.state_think", "Thinking"),
      talk: t("chat.state_talk", "Speaking"),
    }[presentation.state]), [presentation.state, t, voicePreparing]);
  const chatVoiceMode = runtime?.controlCenter?.ai?.settings.chatVoiceMode ?? "on-demand";
  const voiceModeLabel = chatVoiceMode === "off"
    ? t("chat.voice_off", "Off")
    : chatVoiceMode === "auto-speak"
      ? t("chat.voice_auto_speak", "Auto Speak")
      : chatVoiceMode === "live-voice"
        ? t("chat.voice_live", "Live Voice")
        : t("chat.voice_on_demand", "On demand");
  const voiceFailure = runtime?.voice?.status === "failed" ? runtime.voice.reasonCode : "";
  const liveVoiceError = (chatVoiceMode === "live-voice" || liveMessages.length > 0) && runtime?.voice?.inputState === "degraded"
    ? runtime.voice.inputReason ?? ""
    : "";
  const liveVoiceErrorLabel = liveVoiceError === "live-voice-quota-exceeded"
    ? t("chat.live_quota_exceeded", thai ? "Gemini Live ใช้โควต้าครบแล้ว กรุณาตรวจสอบขีดจำกัดและรอบการรีเซ็ตใน Google AI Studio แชตข้อความยังใช้งานได้" : "Gemini Live usage quota is exhausted. Review your limits and reset time in Google AI Studio. Text chat still works.")
    : liveVoiceError === "live-voice-rate-limited"
      ? t("chat.live_rate_limited", thai ? "Gemini Live ถึงขีดจำกัดการใช้งานชั่วคราว (HTTP 429) ลองใหม่ภายหลังหรือตรวจสอบโควต้าใน Google AI Studio แชตข้อความยังใช้งานได้" : "Gemini Live reached a usage/rate limit (HTTP 429). Try again later or review your project limits in Google AI Studio. Text chat still works.")
      : liveVoiceError === "live-voice-auth-failed"
        ? t("chat.live_auth_failed", thai ? "Gemini Live ปฏิเสธ API key หรือสิทธิ์การเข้าถึง กรุณาตรวจสอบ Credential และสิทธิ์การใช้โมเดล" : "Gemini Live rejected the API key or access permissions. Check the Gemini API credential and enabled models.")
        : liveVoiceError
          ? t("chat.live_unavailable", thai ? "Gemini Live ไม่พร้อมใช้งาน กรุณาตรวจสอบการเชื่อมต่อและสถานะผู้ให้บริการ แชตข้อความยังใช้งานได้" : "Gemini Live is temporarily unavailable. Check your connection and provider status; text chat remains available.")
          : "";
  const voiceRetryAtMs = runtime?.voice?.retryAtMs ?? 0;
  const [voiceClockMs, setVoiceClockMs] = useState(() => Date.now());
  useEffect(() => {
    if (voiceFailure !== "provider-rate-limited" || voiceRetryAtMs <= Date.now()) return;
    setVoiceClockMs(Date.now());
    const timer = window.setInterval(() => setVoiceClockMs(Date.now()), 250);
    return () => window.clearInterval(timer);
  }, [voiceFailure, voiceRetryAtMs]);
  const voiceRetrySeconds = voiceFailure === "provider-rate-limited"
    ? Math.max(0, Math.ceil((voiceRetryAtMs - voiceClockMs) / 1000))
    : 0;
  const voiceRateLimited = voiceFailure === "provider-rate-limited" && voiceRetrySeconds > 0;
  const readAloudLockRef = useRef("");
  const [readAloudPendingMessageId, setReadAloudPendingMessageId] = useState("");
  const runtimeVoiceBusy = runtime?.voice?.status === "synthesizing" || runtime?.voice?.status === "playing";
  const voiceTransportBusy = runtimeVoiceBusy || Boolean(readAloudPendingMessageId);
  useEffect(() => {
    if (!readAloudPendingMessageId) return;
    if (runtimeVoiceBusy || voiceRateLimited) {
      readAloudLockRef.current = "";
      setReadAloudPendingMessageId("");
      return;
    }
    const timer = window.setTimeout(() => {
      readAloudLockRef.current = "";
      setReadAloudPendingMessageId("");
    }, 5000);
    return () => window.clearTimeout(timer);
  }, [readAloudPendingMessageId, runtimeVoiceBusy, voiceRateLimited]);
  const voiceHealthLabel = voiceFailure === "provider-credential-required"
    ? t("chat.voice_error.credential_required", "Cloud voice needs a Gemini API key. Add one in AI & Voice or explicitly choose Windows system voice.")
    : voiceFailure === "local-voice-not-installed"
      ? t("chat.voice_error.local_voice", "No matching local voice is installed. Install a Thai Windows voice or choose Gemini cloud voice.")
      : voiceFailure === "dns-unreachable"
      ? t("chat.voice_error.dns", "The cloud voice host cannot be reached. Check DNS or proxy settings.")
      : voiceFailure === "provider-auth-failed"
        ? t("chat.voice_error.auth", "The voice provider rejected its credential.")
        : voiceFailure === "provider-rate-limited"
          ? t("chat.voice_error.rate_limited", "Voice is temporarily rate-limited. OCP will use the fallback chain and retry the cloud provider after cooldown ({seconds}s).", { seconds: voiceRetrySeconds })
          : voiceFailure === "provider-quota-exceeded"
            ? t("chat.voice_error.quota", "The cloud voice quota is exhausted. OCP will use the Windows system voice as the emergency fallback for queued speech.")
            : voiceFailure
            ? t("chat.voice_error.unavailable", "Read aloud could not produce playable audio.")
            : chatVoiceMode === "off"
              ? t("chat.voice_off_detail", "Voice is disabled. Text chat remains available.")
              : chatVoiceMode === "auto-speak"
                ? t("chat.voice_auto_speak_detail", "Completed replies are spoken automatically without delaying the text response.")
                : chatVoiceMode === "live-voice"
                  ? t("chat.voice_live_detail", "Live Voice uses Gemini 3.8 Live for low-latency audio-to-audio conversation with barge-in.")
                  : t("chat.voice_on_demand_detail", "Use Read aloud on a reply. Chat will not delay text while preparing speech.");
  const send = useCallback(async (command: RuntimeBridgeCommand): Promise<void> => {
    await window.ocpShell.sendRuntimeCommand(command);
  }, []);
  const dictationActive = (runtime?.voice?.captureActive ?? false) && runtime?.voice?.inputMode === "dictation";
  const dictationLevel = dictationActive ? (runtime?.voice?.inputLevel ?? 0) : 0;
  const microphoneInputState = runtime?.voice?.inputState ?? "idle";
  const voiceInputReason = runtime?.voice?.inputReason ?? "";
  // The microphone can be healthy even when Gemini Live/ASR fails to connect.
  // Error codes are authoritative; do not guess proxy vs TLS from a generic failure.
  const cloudVoiceErrorMessage = voiceInputReason === "live-voice-quota-exceeded"
    ? t("chat.live_voice_quota_exceeded", thai ? "Gemini Live ใช้โควต้าครบแล้ว ตรวจสอบข้อจำกัดใน Google AI Studio" : "Gemini Live quota exceeded. Check Google AI Studio limits.")
    : voiceInputReason === "live-voice-rate-limited"
      ? t("chat.live_voice_rate_limited", thai ? "Gemini Live ถึงขีดจำกัดการใช้งานชั่วคราว (429)" : "Gemini Live is temporarily rate-limited (429).")
      : voiceInputReason === "live-voice-auth-failed"
        ? t("chat.live_voice_auth_failed", thai ? "Gemini Live ไม่ยอมรับ API key หรือสิทธิ์การใช้งาน" : "Gemini Live rejected the API key or permission.")
        : /^(live-voice-|asr-)/.test(voiceInputReason)
          ? t("chat.voice_cloud_connection_failed", thai ? "เชื่อมต่อบริการเสียง Cloud ไม่สำเร็จ ตรวจสอบ Proxy เครือข่าย และใบรับรอง TLS (ไมโครโฟนได้รับการตรวจพบแล้ว)" : "Cloud voice connection failed. Check proxy, network and TLS certificates (microphone was detected).")
          : "";
  const microphoneStateLabel = microphoneInputState === "permission-required"
    ? t("chat.microphone_permission", "Microphone permission required")
    : microphoneInputState === "starting"
      ? t("chat.microphone_starting", "Starting microphone…")
      : microphoneInputState === "transcribing"
        ? t("chat.microphone_transcribing", "Transcribing…")
      : microphoneInputState === "waiting-wake-word"
        ? t("chat.microphone_wake_word", "Microphone active · waiting for the offline wake word")
        : microphoneInputState === "no-signal"
          ? t("chat.microphone_no_signal", "Microphone on · no audio signal detected")
        : microphoneInputState === "unavailable"
          ? t("chat.microphone_unavailable", "Microphone unavailable")
      : microphoneInputState === "error" || microphoneInputState === "degraded"
        ? cloudVoiceErrorMessage || t("chat.microphone_error", "Microphone needs attention")
            : microphoneInputState === "speaking"
              ? t("chat.microphone_hearing", "Hearing you…")
              : microphoneInputState === "listening" || dictationActive
                ? t("chat.microphone_listening", "Microphone active · listening")
                : t("chat.microphone_off", "Microphone off");
  const dictationAdapter = useMemo(() => new OcpDictationAdapter(send), [send]);
  useEffect(() => {
    dictationAdapter.updateVoiceSnapshot(runtime?.voice ?? null);
  }, [dictationAdapter, runtime?.voice]);
  useEffect(() => () => dictationAdapter.dispose(), [dictationAdapter]);
  const onSubmit = useCallback(async (prompt: string): Promise<void> => {
    if (!canSubmit) throw new Error("OCP Runtime Chat is not ready");
    await send({ type: "chat.submit", prompt });
  }, [canSubmit, send]);
  const liveInputCaption = runtime?.voice?.liveInputTranscript?.trim() ?? "";
  const liveOutputCaption = runtime?.voice?.liveOutputTranscript?.trim() ?? "";
  const lastInputCaption = [...liveMessages].reverse().find((message) => message.role === "user")?.text ?? "";
  const lastOutputCaption = [...liveMessages].reverse().find((message) => message.role === "assistant")?.text ?? "";
  const captionInput = liveInputCaption || lastInputCaption;
  const captionOutput = liveOutputCaption || (liveInputCaption ? "" : lastOutputCaption);
  const liveVoiceControls = (chatVoiceMode === "live-voice" || liveMessages.length > 0) ? <section className="gpt-live-voice-controls" aria-label={t("chat.live_controls", thai ? "การแสดงผล Live Voice" : "Live Voice display")}>
    <div className="gpt-live-voice-heading"><Mic size={17} aria-hidden="true" /><strong>{t("chat.live_voice_label", "Live Voice · Gemini Live")}</strong><span>{microphoneStateLabel}</span></div>
    <div className="gpt-live-voice-actions">
      <button type="button" aria-pressed={showLiveCaptions} onClick={() => setShowLiveCaptions((value) => !value)}><Captions size={16} aria-hidden="true" />{showLiveCaptions ? t("chat.captions_hide", thai ? "ซ่อนคำบรรยาย" : "Hide captions") : t("chat.captions_show", thai ? "แสดงคำบรรยาย" : "Show captions")}</button>
      <button type="button" aria-pressed={showLiveHistory} onClick={() => setShowLiveHistory((value) => !value)}><History size={16} aria-hidden="true" />{showLiveHistory ? t("chat.live_history_hide", thai ? "ซ่อนประวัติเสียง" : "Hide voice transcript history") : t("chat.live_history_show", thai ? "แสดงประวัติเสียง" : "Show voice transcript history")}{liveMessages.length > 0 ? ` (${liveMessages.length})` : ""}</button>
    </div>
    {liveVoiceErrorLabel && <p className="gpt-live-voice-error" role="alert">{liveVoiceErrorLabel}</p>}
    {showLiveCaptions && <div className="gpt-live-voice-captions" role="status" aria-live="polite">
      <p><strong>{t("chat.captions_you", thai ? "คุณ" : "You")}:</strong> {captionInput || t("chat.captions_wait", thai ? "รอเสียงพูด…" : "Waiting for speech…")}</p>
      {captionOutput && <p><strong>{companionDisplayName}:</strong> {captionOutput}</p>}
      <small>{t("chat.captions_disclaimer", thai ? "คำถอดเสียงจาก AI อาจไม่ตรงกับเสียงจริงทุกคำ เมื่อไม่มีเสียงใหม่จะแสดงรอบล่าสุด" : "AI-generated transcription may not match the spoken audio exactly. Last completed turn is shown when idle.")}</small>
    </div>}
    {showLiveHistory && liveMessages.length > 0 && <small className="gpt-live-transcript-warning">{t("chat.live_unverified", thai ? "ข้อความด้านล่างถอดจากเสียงด้วย AI และยังไม่ยืนยันความถูกต้อง ให้ยึดเสียงจริงเป็นหลัก" : "Voice transcripts below are AI-generated and unverified; spoken audio is the primary source.")}</small>}
  </section> : null;
  const preparationSession = runtime ? `${runtime.chat.sessionId ?? ""}|${runtime.account?.userId ?? ""}` : "";
  const consumePreparation = useCallback((preparationId: string) => send({ type: "chat.preparation.consume", preparationId, sessionId: runtime?.chat.sessionId ?? "" }), [runtime?.chat.sessionId, send]);
  const onCancel = useCallback(() => send({ type: "chat.turn.cancel", expectedRevision: revision }), [revision, send]);
  const onEdit = useCallback((messageId: string, prompt: string) => send({ type: "chat.message.edit", messageId, prompt, expectedRevision: revision }), [revision, send]);
  const onReload = useCallback((messageId: string) => send({ type: "chat.message.regenerate", messageId, expectedRevision: revision }), [revision, send]);
  const readAloud = useCallback((messageId: string): void => {
    if (voiceRateLimited || voiceTransportBusy || readAloudLockRef.current) return;
    readAloudLockRef.current = messageId;
    setReadAloudPendingMessageId(messageId);
    void send({ type: "chat.message.read-aloud", messageId, expectedRevision: revision }).catch(() => {
      if (readAloudLockRef.current === messageId) readAloudLockRef.current = "";
      setReadAloudPendingMessageId((current) => current === messageId ? "" : current);
    });
  }, [revision, send, voiceRateLimited, voiceTransportBusy]);
  const readAloudCooldownLabel = t("chat.voice_retry", "Retry in {seconds}s", { seconds: voiceRetrySeconds });
  const newChat = useCallback((): void => {
    if (!runtime) return;
    void send({ type: "chat.session.new", expectedRevision: revision }).catch(() => undefined);
  }, [revision, runtime, send]);
  const reconnect = useCallback((): void => {
    if (!runtime || isRunning) return;
    void send({ type: "chat.reconnect" }).catch(() => undefined);
  }, [isRunning, runtime, send]);

  const labels = {
    attachment: t("chat.attach_unavailable", "Attachments are not available in this build"),
    write: t("chat.write", "Write a message"),
    stop: t("chat.stop", "Stop generating"),
    send: t("chat.send", "Send"),
    dictationStart: t("chat.dictation_start", "Start voice input"),
    dictationStop: t("chat.dictation_stop", "Stop voice input"),
  };
  const placeholder = !runtime || runtime.chat.status === "offline" || runtime.chat.status === "failed"
    ? t("chat.connect_to_write", "Connect the Runtime AI provider to write a message")
    : t("chat.ask_anything", "Ask anything");

  if (compact) {
    return <OcpAssistantRuntimeProvider
      preparationDraft={runtime?.chat.preparationDraft}
      preparationSession={preparationSession}
      onPreparationConsumed={consumePreparation}
      locale={locale}
      dictation={runtime ? dictationAdapter : undefined}
      isRunning={isRunning}
      isSendDisabled={!canSubmit}
      messages={messages}
      onCancel={onCancel}
      onEdit={onEdit}
      onReload={onReload}
      onSubmit={onSubmit}
    >
      <main className="gpt-mini-chat" data-presentation-owner={presentation.owner} data-presentation-state={presentation.state}>
        <header className="gpt-mini-chat-header">
          <div className="gpt-mini-chat-identity">
            <span className={`gpt-mini-chat-state is-${presentation.state}`}><i />{stateLabel}</span>
            <strong>{companionDisplayName}</strong>
          </div>
          <button className="gpt-mini-chat-expand" type="button" onClick={() => void window.ocpShell.openView("chat")} title={t("chat.open_full", "Open full chat")} aria-label={t("chat.open_full", "Open full chat")}>
            <PanelLeftOpen size={18} />
          </button>
        </header>
        {liveVoiceControls}
        <ThreadPrimitive.Root className="gpt-mini-thread">
          <ThreadPrimitive.Viewport className="gpt-mini-viewport">
            <ThreadPrimitive.Messages>{({ message }) => {
              const hasVisibleText = message.content.some((part) => part.type === "text" && part.text.trim().length > 0);
              if (!hasVisibleText) return null;
              return <MessagePrimitive.Root className={`gpt-mini-message is-${message.role}`}>
                <div><MessagePrimitive.Parts>{({ part }) => part.type === "text" ? <p>{part.text}</p> : null}</MessagePrimitive.Parts></div>
              </MessagePrimitive.Root>;
            }}</ThreadPrimitive.Messages>
            {isRunning && <div className="gpt-thinking gpt-mini-thinking" role="status"><span /><span /><span /></div>}
            <ThreadPrimitive.ViewportFooter className="gpt-mini-footer">
              <Composer dictationLevel={dictationLevel} labels={labels} placeholder={placeholder} />
              <span aria-live="polite" className="gpt-mini-mic-state">{microphoneStateLabel}</span>
            </ThreadPrimitive.ViewportFooter>
          </ThreadPrimitive.Viewport>
        </ThreadPrimitive.Root>
        {runtime && (runtime.chat.status === "failed" || runtime.chat.status === "offline") && runtime.chat.providerId !== "offline" && <div className="gpt-runtime-alert gpt-mini-runtime-alert" role="status"><MessageSquare size={18} />{t("chat.retry_provider_hint", "Cloud AI is not ready. Check your provider limits or connection.")}<button className="button" type="button" onClick={reconnect}>{t("chat.retry_provider", "Reconnect AI")}</button></div>}
        {!runtime && <div className="gpt-runtime-alert gpt-mini-runtime-alert" role="status"><MessageSquare size={18} />{t("chat.unavailable", "Runtime adapter unavailable. Start OCP Runtime to begin a conversation.")}</div>}
      </main>
    </OcpAssistantRuntimeProvider>;
  }

  return <OcpAssistantRuntimeProvider
    preparationDraft={runtime?.chat.preparationDraft}
    preparationSession={preparationSession}
    onPreparationConsumed={consumePreparation}
    locale={locale}
    dictation={runtime ? dictationAdapter : undefined}
    isRunning={isRunning}
    isSendDisabled={!canSubmit}
    messages={messages}
    onCancel={onCancel}
    onEdit={onEdit}
    onReload={onReload}
    onSubmit={onSubmit}
  >
    <main className={`gpt-shell ${panelCollapsed ? "is-panel-collapsed" : ""}`} data-presentation-owner={presentation.owner} data-presentation-state={presentation.state}>
      <aside aria-label={t("chat.navigation", "Chat navigation")} className="gpt-nav-rail">
        <IconButton className="is-current" label={t("nav.chat", "Chat")}><MessageSquare size={20} /></IconButton>
        <IconButton label={t("chat.new", "New chat")} onClick={newChat}><Plus size={21} /></IconButton>
        <div className="gpt-nav-spacer" />
        <IconButton label={t("nav.characters", "Characters")} onClick={() => void window.ocpShell.openView("characters")}><Users size={19} /></IconButton>
        <IconButton label={t("nav.settings", "Settings")} onClick={() => void window.ocpShell.openView("settings")}><Settings size={19} /></IconButton>
      </aside>

      <aside aria-label={t("chat.companion_panel", "Companion panel")} className="gpt-companion-panel">
        <header>
          <div className="gpt-companion-heading"><Sparkles size={17} /><span>{t("chat.companion", "COMPANION")}</span></div>
          <IconButton label={panelCollapsed ? t("chat.expand_companion", "Expand companion panel") : t("chat.collapse_companion", "Collapse companion panel")} onClick={() => setPanelCollapsed((value) => !value)}>
            {panelCollapsed ? <PanelLeftOpen size={18} /> : <PanelLeftClose size={18} />}
          </IconButton>
        </header>
        <div className="gpt-companion-content">
          <div aria-label={`${companionDisplayName}: ${stateLabel}`} aria-live="polite" className={`gpt-companion-stage is-${presentation.state}`}>
            <div className="gpt-aura-gate" />
            {companionFrame
              ? <img alt={companionDisplayName} className="gpt-companion-character" src={companionFrame} />
              : <div aria-hidden="true" className="gpt-companion-fallback"><Sparkles size={30} /></div>}
          </div>
          <div className="gpt-companion-identity">
            <strong>{companionDisplayName}</strong>
            <span className={`gpt-live-state is-${presentation.state}`}><i />{stateLabel}</span>
          </div>
          <section className="gpt-companion-status">
            <span>{t("chat.provider", "AI provider")}</span>
            <strong>{runtime ? `AI Chat: ${runtime.chat.providerId} · ${runtime.chat.status}` : t("chat.offline", "Offline")}</strong>
          </section>
          <section className="gpt-voice-mode-card">
            <div><Volume2 size={17} /><span>{t("chat.voice_mode", "Voice Mode")}</span></div>
            <strong>{voiceModeLabel}</strong>
            <p className={voiceFailure === "provider-rate-limited" ? "is-rate-limited" : voiceFailure ? "is-error" : ""}>{voiceHealthLabel}</p>
            <p aria-live="polite">{microphoneStateLabel}</p>
          </section>
        </div>
      </aside>

      <section className="gpt-chat-pane">
        <header className="gpt-chat-header">
          <button className="gpt-model-button" type="button">OCP Companion <ChevronDown size={16} /></button>
          <div className="gpt-header-actions">
            <AccountControl locale={locale} runtime={runtime} storeAvailable={storeAvailable} />
            <button className={`gpt-provider-state is-${runtime?.chat.status ?? "offline"}`} disabled={isRunning} onClick={runtime?.chat.status === "offline" || runtime?.chat.status === "failed" ? reconnect : undefined} title={runtime ? `${runtime.chat.providerId} Runtime provider status` : t("chat.offline", "Offline")} type="button"><i />{runtime ? `AI Chat: ${runtime.chat.providerId} · ${runtime.chat.status}` : t("chat.offline", "Offline")}</button>
          </div>
        </header>
        {runtime && (runtime.chat.status === "failed" || runtime.chat.status === "offline") && runtime.chat.providerId !== "offline" && <div className="gpt-runtime-alert" role="status"><MessageSquare size={18} />{t("chat.retry_provider_hint", "Cloud AI is not ready. Check your provider limits or connection.")}<button className="button" type="button" onClick={reconnect}>{t("chat.retry_provider", "Reconnect AI")}</button></div>}
        {liveVoiceControls}
        <ThreadPrimitive.Root className="gpt-thread">
          {messages.length === 0 ? <section className="gpt-empty-state">
            <h1>{t("chat.empty_title_literal", "Where should we begin?")}</h1>
            <Composer dictationLevel={dictationLevel} labels={labels} placeholder={placeholder} />
          </section> : <ThreadPrimitive.Viewport className="gpt-viewport">
            <ThreadPrimitive.Messages>{({ message }) => {
              if (message.composer.isEditing) return <EditComposer cancelLabel={t("common.cancel", "Cancel")} saveLabel={t("common.save", "Save")} />;
              const hasVisibleText = message.content.some((part) => part.type === "text" && part.text.trim().length > 0);
              if (message.role === "assistant" && !hasVisibleText) return null;
              const isVoiceTranscript = liveMessages.some((item) => item.id === message.id);
              if (message.role === "user") return <MessagePrimitive.Root className="gpt-message gpt-user-message">
                <div className="gpt-user-bubble"><MessagePrimitive.Parts /></div>
                {!isVoiceTranscript && <ActionBarPrimitive.Root className="gpt-message-actions" hideWhenRunning>
                  <ActionBarPrimitive.Copy aria-label={t("chat.copy", "Copy")} title={t("chat.copy", "Copy")}><Copy size={18} /></ActionBarPrimitive.Copy>
                  <ActionBarPrimitive.Edit aria-label={t("chat.edit", "Edit")} title={t("chat.edit", "Edit")}><Pencil size={18} /></ActionBarPrimitive.Edit>
                </ActionBarPrimitive.Root>}
              </MessagePrimitive.Root>;
              const usedSkill = messages.find((item) => item.id === message.id && item.role === "assistant" && item.status === "complete")?.usedSkill;
              const usedSkillLabel = usedSkill === "translate_text" ? "Thai-English Translator" : usedSkill;
              const voiceActive = presentation.messageId === message.id && presentation.reasonCode.startsWith("voice-") && presentation.reasonCode !== "voice-failed";
              const voicePendingForMessage = readAloudPendingMessageId === message.id;
              const voicePreparingForMessage = voicePendingForMessage || (voiceActive && presentation.reasonCode === "voice-synthesizing");
              return <MessagePrimitive.Root className="gpt-message gpt-assistant-message">
                <div className="gpt-assistant-copy"><MessagePrimitive.Parts>{({ part }) => part.type === "text" ? <p>{part.text}</p> : null}</MessagePrimitive.Parts></div>
                {usedSkillLabel && <div className="gpt-used-skill" role="status"><Check size={13} aria-hidden="true" />{t("chat.used_skill", "Used Skill")}: {usedSkillLabel}</div>}
                {!isVoiceTranscript && <ActionBarPrimitive.Root className="gpt-message-actions gpt-assistant-actions" hideWhenRunning>
                  <ActionBarPrimitive.Copy aria-label={t("chat.copy", "Copy")} title={t("chat.copy", "Copy")}><AuiIf condition={(state) => state.message.isCopied}><Check size={18} /></AuiIf><AuiIf condition={(state) => !state.message.isCopied}><Copy size={18} /></AuiIf></ActionBarPrimitive.Copy>
                  <button aria-busy={voicePreparingForMessage || undefined} aria-label={voiceRateLimited ? readAloudCooldownLabel : voicePreparingForMessage ? t("chat.voice_preparing", "Preparing voice…") : voiceActive ? t("chat.reading_aloud", "Reading aloud") : t("chat.read_aloud", "Read aloud")} className={voicePreparingForMessage ? "is-active is-voice-progress" : voiceActive ? "is-active" : voiceRateLimited ? "is-cooldown" : ""} disabled={voiceTransportBusy || voiceRateLimited} onClick={() => readAloud(message.id)} title={voiceRateLimited ? readAloudCooldownLabel : voicePreparingForMessage ? t("chat.voice_preparing", "Preparing voice…") : voiceActive ? t("chat.reading_aloud", "Reading aloud") : t("chat.read_aloud", "Read aloud")} type="button">{voicePreparingForMessage ? <span aria-hidden="true" className="gpt-voice-spinner" /> : <Volume2 size={18} />}</button>
                  <ActionBarPrimitive.Reload aria-label={t("chat.regenerate", "Regenerate")} title={t("chat.regenerate", "Regenerate")}><RefreshCw size={18} /></ActionBarPrimitive.Reload>
                  <ActionBarMorePrimitive.Root>
                    <ActionBarMorePrimitive.Trigger aria-label={t("chat.more", "More")} title={t("chat.more", "More")}><MoreHorizontal size={19} /></ActionBarMorePrimitive.Trigger>
                    <ActionBarMorePrimitive.Content align="end" className="gpt-more-menu" side="bottom" sideOffset={6}>
                      <ActionBarMorePrimitive.Item disabled>{t("chat.export_unavailable", "Export is not available in this build")}</ActionBarMorePrimitive.Item>
                    </ActionBarMorePrimitive.Content>
                  </ActionBarMorePrimitive.Root>
                </ActionBarPrimitive.Root>}
              </MessagePrimitive.Root>;
            }}</ThreadPrimitive.Messages>
            {isRunning && !messages.some((message) => message.role === "assistant" && message.status === "streaming") && <div className="gpt-thinking" role="status"><span /><span /><span /></div>}
            <ThreadPrimitive.ViewportFooter className="gpt-viewport-footer">
              <ThreadPrimitive.ScrollToBottom aria-label={t("chat.scroll_bottom", "Scroll to bottom")} className="gpt-scroll-bottom" title={t("chat.scroll_bottom", "Scroll to bottom")}><ChevronDown size={19} /></ThreadPrimitive.ScrollToBottom>
              <Composer dictationLevel={dictationLevel} labels={labels} placeholder={placeholder} />
              <p>{t("chat.disclaimer", "OCP can make mistakes. Check important info.")}</p>
            </ThreadPrimitive.ViewportFooter>
          </ThreadPrimitive.Viewport>}
        </ThreadPrimitive.Root>
        {!runtime && <div className="gpt-runtime-alert" role="status"><MessageSquare size={18} />{t("chat.unavailable", "Runtime adapter unavailable. Start OCP Runtime to begin a conversation.")}</div>}
      </section>
    </main>
  </OcpAssistantRuntimeProvider>;
}
