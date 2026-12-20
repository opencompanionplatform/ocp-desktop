import { describe, expect, it } from "vitest";
import {
  classifyNativeReviewDialogResponse, parseNativeApprovalOffer, parseNativeApprovalPipeLaunch,
  reviewSafePreview, type NativeApprovalOffer,
} from "./native-action-review";

const valid = (): NativeApprovalOffer => ({
  schema: "ocp.native-approval/1",
  nonce: "ab".repeat(32),
  proposalId: "a2c52e8e-b20f-4d23-9226-0b53e12a8dd5",
  fingerprint: "cd".repeat(32),
  taskId: "a2c52e8e-b20f-4d23-9226-0b53e12a8dd5",
  risk: "R2",
  action: "email.send",
  target: "qa@example.invalid",
  subject: "Review QA",
  reason: "Draft to mock send",
  policyVersion: "ocp.action-policy/1",
  expiresAt: new Date(Date.now() + 90_000).toISOString(),
});

describe("separate Electron MAIN native approval boundary", () => {
  it("preserves all C0/C1 and bidi-control text denials without regex control literals",()=>{
    for(const code of [...Array.from({length:32},(_,n)=>n),...Array.from({length:33},(_,n)=>127+n),0x200e,0x200f,0x2028,0x2029,0x202a,0x202b,0x202c,0x202d,0x202e,0x2066,0x2067,0x2068,0x2069]) expect(parseNativeApprovalOffer({...valid(),subject:`safe${String.fromCodePoint(code)}text`})).toBeNull();
    expect(parseNativeApprovalOffer({...valid(),subject:"ทดสอบคำขอ — Review ✅"})).not.toBeNull();
  });
  it("requires exactly one trusted-launch-shaped pipe argument", () => {
    const pipe = "ocp-native-review-" + "ab".repeat(16);
    expect(parseNativeApprovalPipeLaunch([`--ocp-native-approval-pipe=${pipe}`])).toBe(pipe);
    expect(parseNativeApprovalPipeLaunch([])).toBe(null);
    expect(parseNativeApprovalPipeLaunch(["--ocp-native-approval-pipe=evil"])).toBe(null);
    expect(parseNativeApprovalPipeLaunch([
      `--ocp-native-approval-pipe=${pipe}`,
      `--ocp-native-approval-pipe=${pipe}`,
    ])).toBe(null);
  });

  it("rejects forged risk/recipient/fields and expired offers", () => {
    expect(parseNativeApprovalOffer(valid())).not.toBe(null);
    for (const override of [
      { risk: "R0" }, { action: "email.draft" },
      { target: "real@example.com" }, { target: "qa@example.invalid\nBcc: x" },
      { subject: "Review \u202EdevorppA" },
      { nonce: "fake" }, { fingerprint: "not-hex" },
      { expiresAt: new Date(Date.now() - 60_000).toISOString() },
      { expiresAt: new Date(Date.now() + 60 * 60_000).toISOString() },
      { approved: true }, { owner: "forged" }, { choice: "allow-once" },
    ]) {
      expect(parseNativeApprovalOffer({ ...valid(), ...override })).toBe(null);
    }
  });

  it("native modal logout branch always denies the offer and cannot become AllowOnce", () => {
    expect(classifyNativeReviewDialogResponse(0)).toEqual({ choice: "deny", requestSignOut: false });
    expect(classifyNativeReviewDialogResponse(1)).toEqual({ choice: "allow-once", requestSignOut: false });
    expect(classifyNativeReviewDialogResponse(2)).toEqual({ choice: "cancel-task", requestSignOut: false });
    expect(classifyNativeReviewDialogResponse(3)).toEqual({ choice: "deny", requestSignOut: true });
    for (const fake of [-1, 4, 99, NaN, Infinity]) {
      expect(classifyNativeReviewDialogResponse(fake)).toEqual({ choice: "deny", requestSignOut: false });
    }
  });

  it("renderer gets display-only data without capability/nonce or raw email body", () => {
    const raw = valid();
    const preview = reviewSafePreview(raw);
    const encoded = JSON.stringify(preview);
    expect(encoded).toContain(raw.fingerprint);
    expect(encoded).toContain(raw.target);
    expect(encoded).not.toContain(raw.nonce);
    expect(encoded).not.toContain("allowOnce");
    expect(encoded).not.toContain("receipt");
    expect(Object.isFrozen(preview)).toBe(true);
  });
});
