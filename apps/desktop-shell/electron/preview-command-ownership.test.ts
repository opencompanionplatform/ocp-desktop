import { readFileSync } from "node:fs";
import { describe, expect, it, vi } from "vitest";
import { ownedPreviewLease } from "./preview-command-ownership";

const { invoke, exposeInMainWorld } = vi.hoisted(() => ({
  invoke: vi.fn(),
  exposeInMainWorld: vi.fn(),
}));
vi.mock("electron", () => ({
  ipcRenderer: { invoke },
  contextBridge: { exposeInMainWorld },
}));

describe("Preview command ownership cancellation", () => {
  const manager = {};
  const chat = {};
  const lease = { owner: "characters" as const, window: manager, generation: 42 };
  it("accepts only the exact active window and assigned view", () => {
    expect(ownedPreviewLease(lease, { window: manager, view: "characters" })).toBe(lease);
    expect(ownedPreviewLease(lease, { window: chat, view: "characters" })).toBeNull();
    expect(ownedPreviewLease(lease, { window: manager, view: "chat" })).toBeNull();
    expect(ownedPreviewLease(null, { window: manager, view: "characters" })).toBeNull();
    expect(ownedPreviewLease({ owner: "none", window: null, generation: 43 }, { window: manager, view: "characters" })).toBeNull();
  });
  it("rejects a former owner after a handoff without accepting the old generation", () => {
    const next = { owner: "chat" as const, window: chat, generation: 43 };
    expect(ownedPreviewLease(next, { window: manager, view: "characters" })).toBeNull();
    expect(ownedPreviewLease(next, { window: chat, view: "chat" })?.generation).toBe(43);
  });
  it("preserves the renderer command ID and local cancellation/retry contract", async () => {
    vi.resetModules();
    await import("./preload");
    const api = exposeInMainWorld.mock.calls.find(([name]) => name === "ocpShell")?.[1];
    expect(api).toBeDefined();
    const command = { type: "character.preview.close", packageId: "character.qa", version: "1.0.0" };
    invoke.mockResolvedValueOnce(null);
    await expect(api.sendRuntimeCommand(command)).rejects.toThrow("preview owner inactive");
    invoke.mockResolvedValueOnce("command-42");
    await expect(api.sendRuntimeCommand(command)).resolves.toBe("command-42");
    invoke.mockResolvedValueOnce({});
    await expect(api.sendRuntimeCommand(command)).rejects.toThrow("invalid runtime command receipt");
    invoke.mockRejectedValueOnce(new Error("untrusted renderer"));
    await expect(api.sendRuntimeCommand(command)).rejects.toThrow("untrusted renderer");
    expect(invoke).toHaveBeenCalledWith("ocp:runtime-command", command);
  });
  it("keeps the Main IPC authorization checks and uses a null cancellation, not a throw", () => {
    const source = readFileSync(new URL("./main.ts", import.meta.url), "utf8");
    const handler = source.slice(source.indexOf('ipcMain.handle("ocp:runtime-command"'));
    expect(handler).toContain('if (!caller) throw new Error("untrusted renderer")');
    expect(handler).toContain('if (!command) throw new Error("invalid runtime command")');
    expect(handler).toContain("const lease = ownedPreviewLease(previewLease, caller)");
    expect(handler).toMatch(/if \(!lease\) \{[\s\S]*?return null;\s*\}/);
    expect(handler).not.toContain('throw new Error("preview owner inactive")');
    expect(handler).toContain("submitSystemPreviewCommand(lease.owner, lease.generation, command)");
  });
});
