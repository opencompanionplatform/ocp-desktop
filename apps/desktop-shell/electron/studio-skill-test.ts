/// <reference types="node" />

import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import readline from "node:readline";

import type {
  StudioSkillTestCancelInput,
  StudioSkillTestConsentInput,
  StudioSkillTestInvokeInput,
  StudioSkillTestResult,
  StudioSkillTestStartInput,
} from "./studio-bridge";

const TEST_EVENT_SCHEMA = "ocp.skill-test-event/1";
const TEST_COMMAND_SCHEMA = "ocp.skill-test-command/1";
const MAX_EVENT_CHARS = 2 * 1024 * 1024;
const STARTUP_TIMEOUT_MS = 5_000;

export type StudioSkillTestToolPaths = Readonly<{ host: string; worker: string }>;

export function studioSkillTestToolPaths(options: Readonly<{
  packaged: boolean;
  resourcesPath: string;
  dirname: string;
  arch: NodeJS.Architecture;
}>): StudioSkillTestToolPaths {
  const suffix = options.arch === "arm64" ? "arm64" : options.arch === "x64" ? "x64" : "";
  if (!suffix) return { host: "", worker: "" };
  if (options.packaged) {
    return {
      host: path.join(options.resourcesPath, "tools", `ocp-skill-test-host-${suffix}.exe`),
      worker: path.join(options.resourcesPath, "tools", `ocp-skill-worker-${suffix}.exe`),
    };
  }
  const target = options.arch === "arm64" ? "aarch64-pc-windows-msvc" : "x86_64-pc-windows-msvc";
  const releaseRoot = path.resolve(options.dirname, "../../../../target", target, "release");
  const debugRoot = path.resolve(options.dirname, "../../../../target", "debug");
  const releaseHost = path.join(releaseRoot, "ocp-skill-test-host.exe");
  const releaseWorker = path.join(releaseRoot, "ocp-skill-worker.exe");
  if (existsSync(releaseHost) && existsSync(releaseWorker)) return { host: releaseHost, worker: releaseWorker };
  return {
    host: path.join(debugRoot, "ocp-skill-test-host.exe"),
    worker: path.join(debugRoot, "ocp-skill-worker.exe"),
  };
}

type PendingWaiter = Readonly<{
  resolve: (value: Record<string, unknown>) => void;
  reject: (error: Error) => void;
  timer: NodeJS.Timeout;
}>;

class SkillTestSession {
  readonly id: string;
  readonly root: string;
  readonly timeoutMs: number;
  readonly child: ChildProcessWithoutNullStreams;
  readonly reader: readline.Interface;
  #queue: Record<string, unknown>[] = [];
  #waiter: PendingWaiter | null = null;
  #stderr = "";
  #closed = false;

  constructor(id: string, root: string, timeoutMs: number, child: ChildProcessWithoutNullStreams) {
    this.id = id;
    this.root = root;
    this.timeoutMs = timeoutMs;
    this.child = child;
    this.reader = readline.createInterface({ input: child.stdout, crlfDelay: Infinity });
    this.reader.on("line", (line) => this.#onLine(line));
    child.stderr.on("data", (chunk: Buffer | string) => {
      this.#stderr = (this.#stderr + String(chunk)).slice(-16_384);
    });
    child.once("exit", (code, signal) => {
      this.#closed = true;
      const waiter = this.#waiter;
      this.#waiter = null;
      if (waiter) {
        clearTimeout(waiter.timer);
        waiter.reject(new Error(`Skill test host exited (${code ?? "null"}/${signal ?? "none"})${this.#stderr ? `: ${this.#stderr.trim()}` : ""}`));
      }
    });
  }

  async nextEvent(timeoutMs: number): Promise<Record<string, unknown>> {
    const queued = this.#queue.shift();
    if (queued) return queued;
    if (this.#closed) throw new Error("Skill test host is not running");
    if (this.#waiter) throw new Error("Skill test host already has a pending response wait");
    return await new Promise<Record<string, unknown>>((resolve, reject) => {
      const timer = setTimeout(() => {
        if (this.#waiter?.timer !== timer) return;
        this.#waiter = null;
        reject(new Error("skill-test-timeout"));
      }, timeoutMs);
      this.#waiter = { resolve, reject, timer };
    });
  }

  send(command: Record<string, unknown>): void {
    if (this.#closed || !this.child.stdin.writable) throw new Error("Skill test host is not writable");
    this.child.stdin.write(`${JSON.stringify(command)}\n`);
  }

  stop(): void {
    if (this.#closed) return;
    this.#closed = true;
    this.reader.close();
    this.child.kill();
  }

  #onLine(line: string): void {
    if (line.length < 2 || line.length > MAX_EVENT_CHARS) {
      this.#deliver({ schema: TEST_EVENT_SCHEMA, status: "failed", error: "Skill test host returned an invalid event size" });
      return;
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(line);
    } catch {
      this.#deliver({ schema: TEST_EVENT_SCHEMA, status: "failed", error: "Skill test host returned invalid JSON" });
      return;
    }
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      this.#deliver({ schema: TEST_EVENT_SCHEMA, status: "failed", error: "Skill test host returned an invalid event" });
      return;
    }
    this.#deliver(parsed as Record<string, unknown>);
  }

  #deliver(event: Record<string, unknown>): void {
    const waiter = this.#waiter;
    if (!waiter) {
      this.#queue.push(event);
      return;
    }
    this.#waiter = null;
    clearTimeout(waiter.timer);
    waiter.resolve(event);
  }
}

function eventResult(sessionId: string, event: Record<string, unknown>): StudioSkillTestResult {
  if (event.schema !== TEST_EVENT_SCHEMA || typeof event.status !== "string") {
    return { status: "failed", sessionId, error: "Skill test host returned an unsupported event" };
  }
  if (event.status === "ready") {
    return {
      status: "ready",
      sessionId,
      tools: Array.isArray(event.tools) ? event.tools : [],
      rejected: Array.isArray(event.rejected) ? event.rejected : [],
    };
  }
  if (event.status === "consent-required") {
    const prompt = event.prompt && typeof event.prompt === "object" && !Array.isArray(event.prompt)
      ? event.prompt as Record<string, unknown>
      : null;
    const risk = prompt?.risk;
    const requirement = prompt?.requirement;
    if (
      !prompt
      || !Number.isSafeInteger(prompt.id)
      || typeof prompt.skillId !== "string"
      || typeof prompt.request !== "string"
      || !new Set(["low", "medium", "high", "critical"]).has(String(risk))
      || !new Set(["none", "user-choice", "every-action"]).has(String(requirement))
    ) return { status: "failed", sessionId, error: "Skill test host returned an invalid consent prompt" };
    return {
      status: "consent-required",
      sessionId,
      prompt: {
        id: Number(prompt.id),
        skillId: prompt.skillId,
        request: prompt.request,
        risk: risk as "low" | "medium" | "high" | "critical",
        requirement: requirement as "none" | "user-choice" | "every-action",
      },
      activationCount: Number(event.activationCount ?? 0),
      pendingConsentCount: Number(event.pendingConsentCount ?? 0),
    };
  }
  if (event.status === "completed") {
    return {
      status: "completed",
      sessionId,
      result: event.result ?? null,
      activationCount: Number(event.activationCount ?? 0),
      pendingConsentCount: Number(event.pendingConsentCount ?? 0),
    };
  }
  return {
    status: "failed",
    sessionId,
    error: typeof event.error === "string" ? event.error.slice(0, 4_000) : "Skill Runtime test failed",
  };
}

export class StudioSkillTestManager {
  readonly #temporaryRoot: string;
  readonly #tools: StudioSkillTestToolPaths;
  readonly #sessions = new Map<string, SkillTestSession>();

  constructor(temporaryRoot: string, tools: StudioSkillTestToolPaths) {
    this.#temporaryRoot = temporaryRoot;
    this.#tools = tools;
  }

  available(): boolean {
    return Boolean(this.#tools.host && this.#tools.worker && existsSync(this.#tools.host) && existsSync(this.#tools.worker));
  }

  async start(input: StudioSkillTestStartInput): Promise<StudioSkillTestResult> {
    if (!this.available()) return { status: "runtime-unavailable", reason: "OCP Skill test host or worker is unavailable" };
    const sessionId = randomUUID();
    const sessionDirectory = path.join(this.#temporaryRoot, sessionId);
    const skillRoot = path.join(sessionDirectory, input.skillId);
    mkdirSync(skillRoot, { recursive: true, mode: 0o700 });
    try {
      for (const file of input.files) {
        const relative = file.path.slice("skill/".length);
        const target = path.resolve(skillRoot, ...relative.split("/"));
        const rootPrefix = `${path.resolve(skillRoot)}${path.sep}`;
        if (!target.startsWith(rootPrefix)) throw new Error("Skill test file escaped the controlled staging root");
        mkdirSync(path.dirname(target), { recursive: true, mode: 0o700 });
        const bytes = file.encoding === "base64" ? Buffer.from(file.content, "base64") : Buffer.from(file.content, "utf8");
        writeFileSync(target, bytes, { mode: 0o600 });
      }
      const child = spawn(this.#tools.host, ["--skill-root", skillRoot, "--worker", this.#tools.worker], {
        windowsHide: true,
        stdio: ["pipe", "pipe", "pipe"],
      });
      const session = new SkillTestSession(sessionId, sessionDirectory, input.timeoutMs, child);
      this.#sessions.set(sessionId, session);
      const ready = eventResult(sessionId, await session.nextEvent(Math.min(STARTUP_TIMEOUT_MS, input.timeoutMs)));
      if (ready.status !== "ready") return this.#finish(sessionId, ready);
      return ready;
    } catch (error) {
      this.#cleanup(sessionId);
      return { status: "failed", sessionId, error: error instanceof Error ? error.message : "Unable to start Skill Runtime test" };
    }
  }

  async invoke(input: StudioSkillTestInvokeInput): Promise<StudioSkillTestResult> {
    const session = this.#sessions.get(input.sessionId);
    if (!session) return { status: "failed", sessionId: input.sessionId, error: "Skill Runtime test session is no longer active" };
    try {
      session.send({
        schema: TEST_COMMAND_SCHEMA,
        action: "invoke",
        toolName: input.toolName,
        arguments: JSON.parse(input.argumentsJson || "{}"),
      });
      return await this.#nextInvocationResult(session);
    } catch (error) {
      this.#cleanup(input.sessionId);
      return { status: "failed", sessionId: input.sessionId, error: error instanceof Error ? error.message : "Skill Runtime invocation failed" };
    }
  }

  async consent(input: StudioSkillTestConsentInput): Promise<StudioSkillTestResult> {
    const session = this.#sessions.get(input.sessionId);
    if (!session) return { status: "failed", sessionId: input.sessionId, error: "Skill Runtime test session is no longer active" };
    try {
      session.send({
        schema: TEST_COMMAND_SCHEMA,
        action: "consent",
        promptId: input.promptId,
        choice: input.choice,
      });
      return await this.#nextInvocationResult(session);
    } catch (error) {
      this.#cleanup(input.sessionId);
      return { status: "failed", sessionId: input.sessionId, error: error instanceof Error ? error.message : "Skill Runtime consent failed" };
    }
  }

  cancel(input: StudioSkillTestCancelInput): StudioSkillTestResult {
    if (!this.#sessions.has(input.sessionId)) return { status: "cancelled", sessionId: input.sessionId };
    this.#cleanup(input.sessionId);
    return { status: "cancelled", sessionId: input.sessionId };
  }

  shutdown(): void {
    for (const id of [...this.#sessions.keys()]) this.#cleanup(id);
  }

  async #nextInvocationResult(session: SkillTestSession): Promise<StudioSkillTestResult> {
    try {
      const result = eventResult(session.id, await session.nextEvent(session.timeoutMs));
      if (result.status === "consent-required") return result;
      return this.#finish(session.id, result);
    } catch (error) {
      if (error instanceof Error && error.message === "skill-test-timeout") {
        this.#cleanup(session.id);
        return { status: "timed-out", sessionId: session.id };
      }
      throw error;
    }
  }

  #finish(sessionId: string, result: StudioSkillTestResult): StudioSkillTestResult {
    this.#cleanup(sessionId);
    return result;
  }

  #cleanup(sessionId: string): void {
    const session = this.#sessions.get(sessionId);
    if (session) session.stop();
    this.#sessions.delete(sessionId);
    const directory = session?.root ?? path.join(this.#temporaryRoot, sessionId);
    rmSync(directory, { recursive: true, force: true });
  }
}
