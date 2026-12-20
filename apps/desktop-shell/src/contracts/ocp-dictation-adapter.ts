import type { DictationAdapter } from "@assistant-ui/react";

import type { RuntimeBridgeCommand, RuntimeVoiceHealth } from "../../electron/runtime-bridge";

type RuntimeCommandSender = (command: RuntimeBridgeCommand) => Promise<void>;
type SpeechCallback = (result: DictationAdapter.Result) => void;
type Unsubscribe = () => void;

// Runtime waits up to 10 s for Gemini's ASR Final after ending audio. Leave an
// IPC allowance rather than discarding the transcript after only 2.5 s.
const ASR_FINAL_TIMEOUT_MS = 10_000;
const DICTATION_IPC_GRACE_MS = 1_500;
const DICTATION_STOP_TIMEOUT_MS = ASR_FINAL_TIMEOUT_MS + DICTATION_IPC_GRACE_MS;

class OcpDictationSession implements DictationAdapter.Session {
  public status: DictationAdapter.Status = { type: "starting" };

  private readonly speechStartCallbacks = new Set<() => void>();
  private readonly speechCallbacks = new Set<SpeechCallback>();
  private readonly speechEndCallbacks = new Set<SpeechCallback>();
  private ended = false;
  private announcedRunning = false;
  private stopRequested = false;
  private currentInputState: RuntimeVoiceHealth["inputState"] = "idle";
  private speechObserved = false;
  private stopTimeout: ReturnType<typeof setTimeout> | null = null;
  private stopPromise: Promise<void> | null = null;
  private resolveStop: (() => void) | null = null;
  private lastTranscriptSequence: number;
  private finalTranscript = "";

  public constructor(
    private readonly send: RuntimeCommandSender,
    initialTranscriptSequence: number,
  ) {
    this.lastTranscriptSequence = initialTranscriptSequence;
    void this.send({ type: "voice.input.start", mode: "dictation" }).catch(() => {
      this.finish("error");
    });
  }

  public stop(): Promise<void> {
    if (this.ended) return Promise.resolve();
    if (this.stopPromise) return this.stopPromise;

    this.stopRequested = true;
    this.stopPromise = new Promise<void>((resolve) => {
      this.resolveStop = resolve;
    });

    void this.send({ type: "voice.input.stop" }).then(() => {
      if (!this.ended && this.finalTranscript && this.currentInputState !== "speaking") {
        this.finish("stopped");
      }
    }).catch(() => {
      this.finish("error");
    });

    // Runtime stops microphone capture before a cloud ASR Final can race back
    // through IPC. Keep the assistant-ui dictation session alive briefly so the
    // final transcript can still commit into composer.text. Without this grace
    // period StopDictation can discard the last utterance on Electron.
    this.stopTimeout = setTimeout(() => {
      // An expired cloud ASR Final is a failed dictation, not successful empty
      // text. This preserves the user-visible distinction from a normal stop.
      this.finish(this.speechObserved && !this.finalTranscript ? "error" : "stopped");
    }, DICTATION_STOP_TIMEOUT_MS);

    return this.stopPromise;
  }

  public cancel(): void {
    if (this.ended) return;
    this.finish("cancelled");
    void this.send({ type: "voice.input.stop" }).catch(() => undefined);
  }

  public onSpeechStart(callback: () => void): Unsubscribe {
    this.speechStartCallbacks.add(callback);
    return () => this.speechStartCallbacks.delete(callback);
  }

  public onSpeechEnd(callback: SpeechCallback): Unsubscribe {
    this.speechEndCallbacks.add(callback);
    return () => this.speechEndCallbacks.delete(callback);
  }

  public onSpeech(callback: SpeechCallback): Unsubscribe {
    this.speechCallbacks.add(callback);
    return () => this.speechCallbacks.delete(callback);
  }

  public applyVoiceSnapshot(voice: RuntimeVoiceHealth | null): void {
    if (this.ended || !voice) return;
    if (voice.inputMode && voice.inputMode !== "dictation") return;

    const state = voice.inputState ?? "idle";
    this.currentInputState = state;
    if (state === "speaking" || state === "transcribing") this.speechObserved = true;
    if (!this.announcedRunning && ["listening", "waiting-wake-word", "speaking", "transcribing", "no-signal"].includes(state)) {
      this.announcedRunning = true;
      this.status = { type: "running" };
      this.speechStartCallbacks.forEach((callback) => callback());
    }

    const sequence = voice.inputTranscriptSequence ?? 0;
    if (sequence > this.lastTranscriptSequence) {
      this.lastTranscriptSequence = sequence;
      const transcript = voice.inputTranscript?.trim() ?? "";
      if (transcript) {
        const isFinal = voice.inputTranscriptFinal === true;
        if (isFinal) this.finalTranscript += `${this.finalTranscript ? " " : ""}${transcript}`;
        const result = { transcript, isFinal } satisfies DictationAdapter.Result;
        this.speechCallbacks.forEach((callback) => callback(result));
        if (isFinal && this.stopRequested) {
          this.finish("stopped");
          return;
        }
      }
    }

    if (["permission-required", "unavailable", "error", "degraded"].includes(state)) {
      this.finish("error");
      return;
    }
    if ((state === "stopped" || state === "idle") && voice.captureActive === false && this.announcedRunning) {
      // An explicit Stop races ahead of provider finalization. If a final is
      // already committed, ending now is safe; otherwise wait for the provider
      // final (or the bounded stop timeout) so the last utterance is not lost.
      if (!this.stopRequested || this.finalTranscript || !this.speechObserved) this.finish("stopped");
    }
  }

  private finish(reason: "stopped" | "cancelled" | "error"): void {
    if (this.ended) return;
    this.ended = true;
    if (this.stopTimeout) {
      clearTimeout(this.stopTimeout);
      this.stopTimeout = null;
    }
    this.status = { type: "ended", reason };
    if (this.finalTranscript) {
      const result = { transcript: this.finalTranscript, isFinal: true } satisfies DictationAdapter.Result;
      this.speechEndCallbacks.forEach((callback) => callback(result));
    }
    this.resolveStop?.();
    this.resolveStop = null;
  }
}

export class OcpDictationAdapter implements DictationAdapter {
  public readonly disableInputDuringDictation = false;

  private activeSession: OcpDictationSession | null = null;
  private latestVoice: RuntimeVoiceHealth | null = null;

  public constructor(private readonly send: RuntimeCommandSender) {}

  public listen(): DictationAdapter.Session {
    this.activeSession?.cancel();
    const initialSequence = this.latestVoice?.inputTranscriptSequence ?? 0;
    const session = new OcpDictationSession(this.send, initialSequence);
    this.activeSession = session;
    session.applyVoiceSnapshot(this.latestVoice);
    return session;
  }

  public updateVoiceSnapshot(voice: RuntimeVoiceHealth | null): void {
    this.latestVoice = voice;
    this.activeSession?.applyVoiceSnapshot(voice);
    if (this.activeSession?.status.type === "ended") this.activeSession = null;
  }

  public dispose(): void {
    this.activeSession?.cancel();
    this.activeSession = null;
  }
}
