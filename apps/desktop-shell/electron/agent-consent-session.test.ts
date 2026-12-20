import { describe, expect, it } from "vitest";
import { AgentConsentSessionFence } from "./agent-consent-session";

const alice = { signedIn: true, userId: "alice", deviceId: "device-1" };
const bob = { signedIn: true, userId: "bob", deviceId: "device-1" };

describe("agent consent session fence", () => {
  it("keeps a ticket valid through repeated unchanged runtime polls", () => {
    const fence = new AgentConsentSessionFence();
    fence.observe(alice);
    const ticket = fence.capture();
    expect(ticket).not.toBeNull();
    fence.observe({ ...alice });
    expect(fence.isCurrent(ticket, alice)).toBe(true);
  });

  it("invalidates pending native consent on account switch and never restores old ticket", () => {
    const fence = new AgentConsentSessionFence();
    fence.observe(alice);
    const oldTicket = fence.capture();
    fence.observe(bob);
    expect(fence.isCurrent(oldTicket, alice)).toBe(false);
    fence.observe(alice);
    expect(fence.isCurrent(oldTicket, alice)).toBe(false);
    expect(fence.isCurrent(fence.capture(), alice)).toBe(true);
  });

  it("invalidates pending consent on logout and same-account re-login", () => {
    const fence = new AgentConsentSessionFence();
    fence.observe(alice);
    const oldTicket = fence.capture();
    fence.invalidate();
    fence.observe(alice);
    expect(fence.isCurrent(oldTicket, alice)).toBe(false);
  });

  it("rejects pending consent after runtime disconnect or sign-out", () => {
    const fence = new AgentConsentSessionFence();
    fence.observe(alice);
    const ticket = fence.capture();
    fence.observe(null);
    expect(fence.isCurrent(ticket, alice)).toBe(false);
    expect(fence.capture()).toBeNull();
    fence.observe({ ...alice, signedIn: false });
    expect(fence.capture()).toBeNull();
  });

  it("rejects forged/mismatched owner or device and absent session", () => {
    const fence = new AgentConsentSessionFence();
    expect(fence.isCurrent(null, alice)).toBe(false);
    fence.observe(alice);
    const ticket = fence.capture();
    expect(fence.isCurrent(ticket, bob)).toBe(false);
    expect(fence.isCurrent(ticket, { ...alice, deviceId: "other-device" })).toBe(false);
    expect(fence.isCurrent(ticket, { ...alice, signedIn: false })).toBe(false);
  });
});
