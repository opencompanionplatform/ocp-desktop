import { describe, expect, it } from "vitest";
import {
  createDeferredNativeSignOut,
  resolveDeferredNativeSignOut,
} from "./native-signout-deferred";

describe("deferred native sign-out", () => {
  it("captures only a concrete signed-in owner", () => {
    expect(createDeferredNativeSignOut(null)).toBeNull();
    expect(createDeferredNativeSignOut({ signedIn: false, userId: "a" })).toBeNull();
    expect(createDeferredNativeSignOut({ signedIn: true, userId: "" })).toBeNull();
    expect(createDeferredNativeSignOut({ signedIn: true, userId: "user-b", deviceId: "device-1" }))
      .toEqual({ userId: "user-b", deviceId: "device-1" });
  });

  it("waits across a transient snapshot or command-channel outage", () => {
    const pending = { userId: "user-b", deviceId: "device-1" };
    expect(resolveDeferredNativeSignOut(pending, null, false)).toBe("wait");
    expect(resolveDeferredNativeSignOut(
      pending,
      { signedIn: true, userId: "user-b", deviceId: "device-1" },
      false,
    )).toBe("wait");
  });

  it("submits only when the exact owner is still signed in and the channel is live", () => {
    const pending = { userId: "user-b", deviceId: "device-1" };
    expect(resolveDeferredNativeSignOut(
      pending,
      { signedIn: true, userId: "user-b", deviceId: "device-1" },
      true,
    )).toBe("submit");
  });

  it("clears rather than signing out a replacement owner", () => {
    const pending = { userId: "user-b", deviceId: "device-1" };
    expect(resolveDeferredNativeSignOut(
      pending,
      { signedIn: false, userId: "", deviceId: "" },
      true,
    )).toBe("clear");
    expect(resolveDeferredNativeSignOut(
      pending,
      { signedIn: true, userId: "user-a", deviceId: "device-1" },
      true,
    )).toBe("clear");
    expect(resolveDeferredNativeSignOut(
      pending,
      { signedIn: true, userId: "user-b", deviceId: "device-2" },
      true,
    )).toBe("clear");
  });
});
