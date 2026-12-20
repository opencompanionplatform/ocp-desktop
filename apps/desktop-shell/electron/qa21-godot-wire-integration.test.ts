import { describe, expect, it } from "vitest";
import { sanitizeCommandResult } from "./runtime-bridge";

// Producer is the actual Godot _record_command_result(), executed headless.
// The CLI wrapper passes ONE synthetic, secret-free JSON event directly to
// this test; a fake hand-authored TypeScript object is NOT accepted.
describe("QA21 headless Godot -> Electron mock-audit wire contract", () => {
  const raw = process.env.OCP_QA21_GODOT_COMMAND_RESULT_JSON;
  it("rejects absent Godot evidence rather than synthesizing a PASS", () => {
    expect(raw).toBeTruthy();
    expect(typeof raw).toBe("string");
    expect(raw!.length).toBeLessThan(4096);
  });
  it("passes the actual Godot result through strict Electron sanitizer", () => {
    if (!raw) throw new Error("No Godot producer evidence");
    const decoded: unknown = JSON.parse(raw);
    const sanitized = sanitizeCommandResult(decoded, 21);
    expect(sanitized?.type).toBe("agent.email-mock.propose");
    expect(sanitized?.status).toBe("succeeded");
    expect(sanitized?.qaAudit?.schema).toBe("ocp.sprint2.qa19.mock-ledger-attestation/1");
    expect(sanitized?.qaAudit?.sqlcipherAuditEventCount).toBe(4);
    expect(sanitized?.qaAudit?.sqlcipherClaimCount).toBe(1);
    expect(sanitized?.qaAudit?.sqlcipherEffectCount).toBe(1);
    expect(sanitized?.qaAudit?.externalDelivery).toBe(false);
    expect(sanitized?.qaAudit?.canResumeExecutionAfterRestart).toBe(false);
    expect(sanitized?.qaAudit?.bindingSha256).toMatch(/^[a-f0-9]{64}$/);
  });
  it("fails closed if a real-delivery flag, receipt or duplicate claim is injected", () => {
    if (!raw) throw new Error("No Godot producer evidence");
    const decoded = JSON.parse(raw);
    expect(sanitizeCommandResult(
      { ...decoded, qaAudit: { ...decoded.qaAudit, externalDelivery: true } }, 21,
    )).toBeNull();
    expect(sanitizeCommandResult(
      { ...decoded, qaAudit: { ...decoded.qaAudit, nativeReceipt: "forged" } }, 21,
    )).toBeNull();
    expect(sanitizeCommandResult(
      { ...decoded, qaAudit: { ...decoded.qaAudit, sqlcipherClaimCount: 2 } }, 21,
    )).toBeNull();
    expect(sanitizeCommandResult(
      { ...decoded, qaAudit: { ...decoded.qaAudit, bindingSha256: "bad" } }, 21,
    )).toBeNull();
    expect(sanitizeCommandResult(decoded, 20)).toBeNull();
  });
});
