/**
 * Electron MAIN-only Windows DPAPI command payload boundary.
 *
 * FileRuntimeBridge persists command JSON; raw Meeting Notes MUST NOT cross
 * that boundary. Electron Main owns this factory after consent and real
 * account recheck. UI/renderer cannot construct a protected command.
 */
import { createHash } from "node:crypto";

export function meetingNotesAccountBinding(userId: string, deviceId: string): string {
  if (!userId) throw new Error("missing authenticated account for meeting notes");
  return createHash("sha256").update(`ocp-agent-notes/1|${userId}|${deviceId}`, "utf8").digest("hex");
}

export type ProtectedMeetingNotesCommand = Readonly<{
  type: "agent.meeting-notes.prepare-protected";
  protectedNotes: string;
  /** Constraint only, NOT authorization: Runtime independently checks Cloud session. */
  accountBinding: string;
  useLocalModel?: boolean;
}>;

export async function protectMeetingNotesForRuntime(
  notes: string,
  osPlatform: string,
  sealViaAuthenticatedNativeBroker: (notes: string) => Promise<string | null>,
  accountBinding: string,
  useLocalModel = false,
): Promise<ProtectedMeetingNotesCommand> {
  const bytes = Buffer.byteLength(notes, "utf8");
  if (!/^[a-f0-9]{64}$/.test(accountBinding) || osPlatform !== "win32"
      || bytes < 1 || bytes > 6000 || notes.includes("\0")) {
    throw new Error("protected meeting notes transport unavailable");
  }
  // Only the already-authenticated Native Credential Broker encrypts
  // plaintext with CryptProtectData CURRENT_USER. Electron's safeStorage
  // uses a Chromium-specific envelope, which is NOT compatible with direct
  // Native CryptUnprotectData. On broker denial do not enqueue anything.
  const protectedNotes = await sealViaAuthenticatedNativeBroker(notes);
  if (!protectedNotes || !/^[A-Za-z0-9+/]+={0,2}$/.test(protectedNotes)
      || protectedNotes.length > 12000
      || Buffer.from(protectedNotes, "base64").length < 16) {
    throw new Error("Native DPAPI sealing refused");
  }
  return Object.freeze({ type: "agent.meeting-notes.prepare-protected", protectedNotes, accountBinding, useLocalModel });
}
