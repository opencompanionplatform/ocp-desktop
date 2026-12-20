import { describe, expect, it, vi } from "vitest";
import { meetingNotesAccountBinding, protectMeetingNotesForRuntime } from "./agent-notes-protected";
const binding = meetingNotesAccountBinding("user-a", "device-a");

const fixtureBlob = Buffer.from("current-user-dpapi-protected-blob-test").toString("base64");

describe("Sprint 1 protected Meeting Notes bridge", () => {
  it("accepts ONLY a Native-broker-sealed command without source text or identity", async () => {
    const raw = "Summary: ข้อมูลทดสอบจากโรงงาน";
    const broker = vi.fn(async () => fixtureBlob);
    const command = await protectMeetingNotesForRuntime(raw, "win32", broker, binding);
    expect(command.type).toBe("agent.meeting-notes.prepare-protected");
    expect(command.protectedNotes).toBe(fixtureBlob);
    expect(command.accountBinding).toBe(binding);
    expect(command.accountBinding).not.toBe(meetingNotesAccountBinding("user-b", "device-a"));
    expect(JSON.stringify(command)).not.toContain(raw);
    expect(JSON.stringify(command)).not.toContain("Summary:");
    expect(command).not.toHaveProperty("notes");
    expect(command).not.toHaveProperty("accessToken");
    expect(command).not.toHaveProperty("ownerProfileId");
    expect(broker).toHaveBeenCalledExactlyOnceWith(raw);
  });

  it("fails before broker invocation on unsupported platform, size and NUL", async () => {
    const broker = vi.fn(async () => fixtureBlob);
    for (const [notes, platform] of [
      ["Summary: A", "linux"],
      ["x".repeat(6001), "win32"],
      ["ท".repeat(2100), "win32"],
      ["bad\0text", "win32"],
      ["", "win32"],
    ] as const) {
      await expect(protectMeetingNotesForRuntime(notes, platform, broker, binding)).rejects.toThrow();
    }
    expect(broker).not.toHaveBeenCalled();
  });

  it("rejects unavailable Native broker and invalid ciphertext", async () => {
    for (const candidate of [null, "", "Summary: plaintext", "!!!!", "AQ==", "A".repeat(12004)]) {
      await expect(protectMeetingNotesForRuntime(
        "Summary: A", "win32", async () => candidate, binding,
      )).rejects.toThrow();
    }
  });
});
