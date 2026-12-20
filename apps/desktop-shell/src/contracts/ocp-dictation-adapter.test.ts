import { describe, expect, it, vi } from "vitest";

import type { RuntimeBridgeCommand, RuntimeVoiceHealth } from "../../electron/runtime-bridge";
import { OcpDictationAdapter } from "./ocp-dictation-adapter";

const voice = (overrides: Partial<RuntimeVoiceHealth>): RuntimeVoiceHealth => ({
  status: "idle",
  reasonCode: "",
  lastSuccessAtMs: 0,
  retryAtMs: 0,
  ...overrides,
});

describe("OcpDictationAdapter", () => {
  it("routes assistant-ui dictation through the Runtime voice bridge and projects transcripts", async () => {
    const commands: RuntimeBridgeCommand[] = [];
    const adapter = new OcpDictationAdapter(async (command) => {
      commands.push(command);
    });
    adapter.updateVoiceSnapshot(voice({ inputTranscriptSequence: 8 }));

    const session = adapter.listen();
    const starts: number[] = [];
    const speech: Array<{ transcript: string; isFinal?: boolean }> = [];
    const ends: Array<{ transcript: string; isFinal?: boolean }> = [];
    session.onSpeechStart(() => starts.push(1));
    session.onSpeech((result) => speech.push(result));
    session.onSpeechEnd((result) => ends.push(result));

    await Promise.resolve();
    expect(commands[0]).toEqual({ type: "voice.input.start", mode: "dictation" });

    adapter.updateVoiceSnapshot(voice({
      inputMode: "dictation",
      inputState: "listening",
      captureActive: true,
      inputTranscriptSequence: 8,
    }));
    expect(starts).toHaveLength(1);
    expect(session.status).toEqual({ type: "running" });

    adapter.updateVoiceSnapshot(voice({
      inputMode: "dictation",
      inputState: "speaking",
      captureActive: true,
      inputTranscript: "สวัส",
      inputTranscriptFinal: false,
      inputTranscriptSequence: 9,
    }));
    adapter.updateVoiceSnapshot(voice({
      inputMode: "dictation",
      inputState: "listening",
      captureActive: true,
      inputTranscript: "สวัสดีครับ",
      inputTranscriptFinal: true,
      inputTranscriptSequence: 10,
    }));

    expect(speech).toEqual([
      { transcript: "สวัส", isFinal: false },
      { transcript: "สวัสดีครับ", isFinal: true },
    ]);

    await session.stop();
    expect(commands.at(-1)).toEqual({ type: "voice.input.stop" });
    expect(session.status).toEqual({ type: "ended", reason: "stopped" });
    expect(ends).toEqual([{ transcript: "สวัสดีครับ", isFinal: true }]);
  });

  it("keeps StopDictation alive until a racing final transcript arrives", async () => {
    const commands: RuntimeBridgeCommand[] = [];
    const adapter = new OcpDictationAdapter(async (command) => {
      commands.push(command);
    });
    const session = adapter.listen();
    const speech: Array<{ transcript: string; isFinal?: boolean }> = [];
    session.onSpeech((result) => speech.push(result));

    adapter.updateVoiceSnapshot(voice({
      inputMode: "dictation",
      inputState: "speaking",
      captureActive: true,
      inputTranscriptSequence: 0,
    }));

    const stopPromise = session.stop();
    await Promise.resolve();
    expect(commands.at(-1)).toEqual({ type: "voice.input.stop" });

    // Runtime capture stops first; provider Final can arrive on the next IPC turn.
    adapter.updateVoiceSnapshot(voice({
      inputMode: "dictation",
      inputState: "stopped",
      captureActive: false,
      inputTranscriptSequence: 0,
    }));
    expect(session.status.type).not.toBe("ended");

    adapter.updateVoiceSnapshot(voice({
      inputMode: "dictation",
      inputState: "stopped",
      captureActive: false,
      inputTranscript: "ทดสอบไมโครโฟน",
      inputTranscriptFinal: true,
      inputTranscriptSequence: 1,
    }));
    await stopPromise;

    expect(speech).toEqual([{ transcript: "ทดสอบไมโครโฟน", isFinal: true }]);
    expect(session.status).toEqual({ type: "ended", reason: "stopped" });
  });

  it("preserves a delayed cloud ASR Final beyond the old 2.5 s stop cutoff", async () => {
    vi.useFakeTimers();
    try {
      const adapter = new OcpDictationAdapter(async () => undefined);
      const session = adapter.listen();
      const received: string[] = [];
      session.onSpeech((result) => {
        if (result.isFinal) received.push(result.transcript);
      });
      adapter.updateVoiceSnapshot(voice({ inputMode: "dictation", inputState: "speaking", captureActive: true }));
      const stopped = session.stop();
      adapter.updateVoiceSnapshot(voice({ inputMode: "dictation", inputState: "stopped", captureActive: false }));
      await vi.advanceTimersByTimeAsync(5_000);
      expect(session.status.type).not.toBe("ended");
      adapter.updateVoiceSnapshot(voice({
        inputMode: "dictation", inputState: "stopped", captureActive: false,
        inputTranscript: "สวัสดีครับ", inputTranscriptFinal: true, inputTranscriptSequence: 1,
      }));
      await stopped;
      expect(received).toEqual(["สวัสดีครับ"]);
      expect(session.status).toEqual({ type: "ended", reason: "stopped" });
    } finally {
      vi.useRealTimers();
    }
  });

  it("reports an ASR timeout as error when real speech never receives a Final", async () => {
    vi.useFakeTimers();
    try {
      const adapter = new OcpDictationAdapter(async () => undefined);
      const session = adapter.listen();
      adapter.updateVoiceSnapshot(voice({ inputMode: "dictation", inputState: "speaking", captureActive: true }));
      const stopped = session.stop();
      await vi.advanceTimersByTimeAsync(11_500);
      await stopped;
      expect(session.status).toEqual({ type: "ended", reason: "error" });
    } finally {
      vi.useRealTimers();
    }
  });

  it("fails closed when Runtime reports a microphone error", async () => {
    const adapter = new OcpDictationAdapter(async () => undefined);
    const session = adapter.listen();
    adapter.updateVoiceSnapshot(voice({
      inputMode: "dictation",
      inputState: "permission-required",
      captureActive: false,
    }));
    await Promise.resolve();
    expect(session.status).toEqual({ type: "ended", reason: "error" });
  });
});
