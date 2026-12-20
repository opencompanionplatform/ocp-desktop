import path from "node:path";
import { describe, expect, it } from "vitest";

import {
  buildCodexAppServerLaunch,
  codexAppServerProductionLaunchAllowed,
  CodexAppServerProtocol,
  projectCodexAppServerNotification,
} from "./codex-app-server";

describe("Codex app-server compatibility boundary", () => {
  it("places OAuth access token only in the child environment", () => {
    const executable = path.resolve("C:/OCP/tools/codex.exe");
    const launch = buildCodexAppServerLaunch(executable, "oauth-secret-token", { PATH: "C:/Windows/System32" });
    expect(launch).not.toBeNull();
    expect(launch?.env.ACCESS_TOKEN).toBe("oauth-secret-token");
    expect(launch?.args.join(" ")).not.toContain("oauth-secret-token");
    expect(launch?.args).toContain("stdio://");
    expect(launch?.args.join(" ")).toContain('base_url="https://api.openai.com/v1"');
    expect(launch?.args.join(" ")).toContain('wire_api="responses"');
    expect(launch?.args.join(" ")).toContain("supports_websockets=false");
  });

  it("uses the documented initialize/thread/turn sequence", () => {
    const protocol = new CodexAppServerProtocol();
    expect(protocol.initialize("1.0.0")).toMatchObject({ method: "initialize", params: { clientInfo: { name: "open_companion_platform" } } });
    expect(protocol.initialized()).toEqual({ method: "initialized", params: {} });
    expect(protocol.startThread("gpt-6.1-sol")).toMatchObject({ method: "thread/start", params: { model: "gpt-6.1-sol" } });
    expect(protocol.acceptThreadId("thread-1")).toBe(true);
    expect(protocol.startTurn("hello")).toMatchObject({ method: "turn/start", params: { threadId: "thread-1" } });
    expect(protocol.resumeThread("thread-1")).toMatchObject({ method: "thread/resume", params: { threadId: "thread-1" } });
  });

  it("projects only bounded agent deltas and terminal turn status", () => {
    expect(projectCodexAppServerNotification({ method: "item/agentMessage/delta", params: { threadId: "t", turnId: "u", itemId: "i", delta: "hello" } })).toEqual({ threadId: "t", turnId: "u", itemId: "i", delta: "hello" });
    expect(projectCodexAppServerNotification({ method: "turn/completed", params: { threadId: "t", turn: { id: "u", status: "completed" } } })).toEqual({ threadId: "t", turnId: "u", status: "completed" });
    expect(projectCodexAppServerNotification({ method: "tool/call", params: { tool: "shell" } })).toBeNull();
  });

  it("fails closed for production execution while local tool mediation is outside Capability Broker", () => {
    expect(codexAppServerProductionLaunchAllowed()).toBe(false);
  });
});
