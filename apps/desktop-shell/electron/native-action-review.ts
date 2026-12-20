/**
 * Sprint 2 experimental, MAIN-PROCESS ONLY Kernel -> Windows native review.
 * Not exposed via preload/ipcMain; renderer/Skill/LLM cannot submit a choice.
 * Source peer authenticity is supplied by the trusted Launcher/KERNEL pin;
 * a random pipe argument alone MUST NOT be treated as authentication.
 */
import { createConnection, type Socket } from "node:net";

export type NativeApprovalDecision = "allow-once" | "deny" | "cancel-task";

/** Pure mapping for the trusted OS-owned dialog, never renderer IPC.
 * "Sign out & deny" must NEVER become an allow-once grant.
 */
export function classifyNativeReviewDialogResponse(index: number): Readonly<{
  choice: NativeApprovalDecision;
  requestSignOut: boolean;
}> {
  if (index === 1) return { choice: "allow-once", requestSignOut: false };
  if (index === 2) return { choice: "cancel-task", requestSignOut: false };
  if (index === 3) return { choice: "deny", requestSignOut: true };
  return { choice: "deny", requestSignOut: false };
}
export type NativeApprovalOffer = Readonly<{
  schema: "ocp.native-approval/1";
  nonce: string;
  proposalId: string;
  fingerprint: string;
  taskId: string;
  risk: "R2";
  action: "email.send";
  target: string;
  subject: string;
  reason: string;
  policyVersion: "ocp.action-policy/1";
  expiresAt: string;
}>;
export type NativeApprovalPreview = Readonly<{
  proposalId: string;
  taskId: string;
  risk: "R2";
  action: "email.send";
  resource: string;
  reason: string;
  policyVersion: string;
  expiresAt: string;
  importantParameters: Readonly<{ recipient: string; subject: string; fingerprint: string }>;
}>;
const PIPE = /^ocp-native-review-[a-f0-9]{32}$/;
const UUID = /^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$/;
const HEX64 = /^[a-f0-9]{64}$/;
const OFFER_FIELDS = [
  "schema", "nonce", "proposalId", "fingerprint", "taskId", "risk",
  "action", "target", "subject", "reason", "policyVersion", "expiresAt",
] as const;

export function parseNativeApprovalPipeLaunch(args: readonly string[]): string | null {
  const tagged = args.filter((item) => item.startsWith("--ocp-native-approval-pipe="));
  if (tagged.length !== 1) return null;
  const pipe = tagged[0].slice("--ocp-native-approval-pipe=".length);
  return PIPE.test(pipe) ? pipe : null;
}
function safeText(s: unknown, max: number): s is string {
  return typeof s === "string" && !!s.trim() && s.length <= max
    && !/[\p{Cc}\u200e\u200f\u2028-\u202e\u2066-\u2069]/u.test(s);
}
export function parseNativeApprovalOffer(value: unknown, now = Date.now()): NativeApprovalOffer | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const body = value as Record<string, unknown>;
  if (Object.keys(body).length !== OFFER_FIELDS.length
    || Object.keys(body).some((key) => !OFFER_FIELDS.includes(key as typeof OFFER_FIELDS[number]))) return null;
  if (body.schema !== "ocp.native-approval/1" || typeof body.nonce !== "string" || !HEX64.test(body.nonce)
    || typeof body.proposalId !== "string" || !UUID.test(body.proposalId)
    || typeof body.fingerprint !== "string" || !HEX64.test(body.fingerprint)
    || typeof body.taskId !== "string" || !UUID.test(body.taskId)
    || body.risk !== "R2" || body.action !== "email.send"
    || !safeText(body.target, 254) || !body.target.toLowerCase().endsWith("@example.invalid")
    || !safeText(body.subject, 160) || !safeText(body.reason, 1024)
    || body.policyVersion !== "ocp.action-policy/1" || !safeText(body.expiresAt, 48)) return null;
  const expiry = Date.parse(body.expiresAt);
  if (!Number.isFinite(expiry) || expiry <= now || expiry > now + 15 * 60_000) return null;
  return Object.freeze({ ...body }) as NativeApprovalOffer;
}
export function reviewSafePreview(offer: NativeApprovalOffer): NativeApprovalPreview {
  return Object.freeze({
    proposalId: offer.proposalId,
    taskId: offer.taskId,
    risk: offer.risk,
    action: offer.action,
    resource: "mailbox:mock-only",
    reason: offer.reason,
    policyVersion: offer.policyVersion,
    expiresAt: offer.expiresAt,
    importantParameters: Object.freeze({
      recipient: offer.target, subject: offer.subject, fingerprint: offer.fingerprint,
    }),
  });
}
function encodeFrame(value: unknown): Buffer {
  const body = Buffer.from(JSON.stringify(value), "utf8");
  if (body.length === 0 || body.length > 1024) throw new Error("native approval response oversized");
  const size = Buffer.alloc(4);
  size.writeUInt32BE(body.length, 0);
  return Buffer.concat([size, body]);
}
function receiveOffer(socket: Socket): Promise<NativeApprovalOffer> {
  return new Promise((resolve, reject) => {
    let buffer = Buffer.alloc(0);
    let finished = false;
    const fail = (): void => {
      if (finished) return;
      finished = true;
      reject(new Error("native approval request rejected"));
    };
    const onData = (chunk: Buffer): void => {
      if (finished) return;
      buffer = Buffer.concat([buffer, chunk]);
      if (buffer.length > 4100) return fail();
      if (buffer.length < 4) return;
      const size = buffer.readUInt32BE(0);
      if (size === 0 || size > 4096 || buffer.length > 4 + size) return fail();
      if (buffer.length < 4 + size) return;
      let raw: unknown;
      try { raw = JSON.parse(buffer.subarray(4).toString("utf8")); }
      catch { return fail(); }
      const offer = parseNativeApprovalOffer(raw);
      if (!offer) return fail();
      finished = true;
      socket.off("data", onData);
      resolve(offer);
    };
    socket.on("data", onData);
    socket.once("error", fail);
    socket.once("end", fail);
    socket.once("close", fail);
  });
}

/**
 * Native MAIN's long-lived rendezvous poll. No listener exists until a Kernel
 * proposal is ready; failing a connection once is NOT a permanent opt-out.
 * Every decision still uses a fresh OS-pinned one-use pipe/session challenge.
 * The small idle timer is opt-in only and never runs in shipping local.65.
 */
export async function runPinnedNativeApprovalLoop(
  pipe: string,
  prompt: (offer: NativeApprovalOffer) => Promise<NativeApprovalDecision>,
  preview: (snapshot: NativeApprovalPreview | null) => void,
  isRunning: () => boolean,
): Promise<void> {
  if (process.platform !== "win32" || !PIPE.test(pipe)) return;
  while (isRunning()) {
    await runPinnedNativeApprovalClient(pipe, prompt, preview);
    if (!isRunning()) break;
    await new Promise<void>((resolve) => setTimeout(resolve, 450));
  }
}

export async function runPinnedNativeApprovalClient(
  pipe: string,
  prompt: (offer: NativeApprovalOffer) => Promise<NativeApprovalDecision>,
  onPreview?: (preview: NativeApprovalPreview | null) => void,
): Promise<boolean> {
  if (process.platform !== "win32" || !PIPE.test(pipe)) return false;
  const socket = createConnection({ path: `\\\\.\\pipe\\${pipe}` });
  // Kernel's OS-pinned native review timeout is 30s. Keep this socket alive
  // beyond that deadline so no-click tests end in a real Kernel TimedOut,
  // rather than client-side EOF at 29s (which masks the timeout reason).
  socket.setTimeout(35_000, () => socket.destroy());
  try {
    const offer = await receiveOffer(socket);
    onPreview?.(reviewSafePreview(offer));
    const choice = await prompt(offer);
    if (!["allow-once", "deny", "cancel-task"].includes(choice)
      || Date.now() >= Date.parse(offer.expiresAt) || socket.destroyed) return false;
    const response = encodeFrame({
      schema: "ocp.native-choice/1",
      nonce: offer.nonce,
      proposalId: offer.proposalId,
      fingerprint: offer.fingerprint,
      choice,
    });
    await new Promise<void>((resolve, reject) => {
      socket.write(response, (error) => error ? reject(error) : resolve());
    });
    socket.end();
    return true;
  } catch {
    return false; // fail closed: never produce a forged AllowOnce
  } finally {
    onPreview?.(null);
    socket.destroy();
  }
}
