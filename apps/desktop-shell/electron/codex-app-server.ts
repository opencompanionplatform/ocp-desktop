import path from "node:path";

import { CHATGPT_AGENT_NAME } from "./chatgpt-plan-auth";

const PUBLIC_RESPONSES_BASE = "https://api.openai.com/v1";
const CODEX_PROVIDER_ID = "openai_chatgpt_plan";
const ACCESS_TOKEN_ENV = "ACCESS_TOKEN";

export type CodexAppServerLaunch = Readonly<{
  executable: string;
  args: readonly string[];
  env: Readonly<Record<string, string>>;
}>;

export type CodexAgentDelta = Readonly<{ threadId: string; turnId: string; itemId: string; delta: string }>;
export type CodexTurnTerminal = Readonly<{ threadId: string; turnId: string; status: "completed" | "failed" | "interrupted" }>;

export function buildCodexAppServerLaunch(
  executable: string,
  accessToken: string,
  inheritedEnv: Readonly<Record<string, string | undefined>> = process.env,
): CodexAppServerLaunch | null {
  const cleanExecutable = executable.trim();
  const cleanToken = accessToken.trim();
  if (!cleanExecutable || !path.isAbsolute(cleanExecutable) || !cleanToken || cleanToken.length > 16_384 || [...cleanToken].some((char) => char.charCodeAt(0) < 32 || char.charCodeAt(0) === 127)) return null;
  const env: Record<string, string> = {};
  for (const [key, value] of Object.entries(inheritedEnv)) if (typeof value === "string") env[key] = value;
  env[ACCESS_TOKEN_ENV] = cleanToken;
  return {
    executable: cleanExecutable,
    args: [
      "app-server", "--listen", "stdio://",
      "-c", `model_provider="${CODEX_PROVIDER_ID}"`,
      "-c", `model_providers.${CODEX_PROVIDER_ID}.name="ChatGPT plan"`,
      "-c", `model_providers.${CODEX_PROVIDER_ID}.base_url="${PUBLIC_RESPONSES_BASE}"`,
      "-c", `model_providers.${CODEX_PROVIDER_ID}.env_key="${ACCESS_TOKEN_ENV}"`,
      "-c", `model_providers.${CODEX_PROVIDER_ID}.wire_api="responses"`,
      "-c", `model_providers.${CODEX_PROVIDER_ID}.requires_openai_auth=false`,
      "-c", `model_providers.${CODEX_PROVIDER_ID}.supports_websockets=false`,
    ],
    env,
  };
}

export function codexAppServerProductionLaunchAllowed(): false {
  // Codex app-server can execute local shell/MCP tools and coordinate agents.
  // OCP cannot enable that child until those capabilities can be mediated by
  // Capability Broker. Direct ChatGPT-plan Responses remains the production
  // path because its function calls are already filtered by OCP policy.
  return false;
}

export class CodexAppServerProtocol {
  #nextId = 1;
  #threadId = "";

  initialize(version: string): Readonly<Record<string, unknown>> {
    return {
      id: this.#nextId++,
      method: "initialize",
      params: { clientInfo: { name: CHATGPT_AGENT_NAME, title: "Open Companion Platform", version } },
    };
  }

  initialized(): Readonly<Record<string, unknown>> {
    return { method: "initialized", params: {} };
  }

  startThread(model: string): Readonly<Record<string, unknown>> | null {
    const cleanModel = model.trim();
    if (!cleanModel || cleanModel.length > 160) return null;
    return { id: this.#nextId++, method: "thread/start", params: { model: cleanModel } };
  }

  resumeThread(threadId: string): Readonly<Record<string, unknown>> | null {
    const clean = threadId.trim();
    if (!clean || clean.length > 320) return null;
    return { id: this.#nextId++, method: "thread/resume", params: { threadId: clean } };
  }

  acceptThreadId(threadId: string): boolean {
    const clean = threadId.trim();
    if (!clean || clean.length > 320) return false;
    this.#threadId = clean;
    return true;
  }

  startTurn(text: string): Readonly<Record<string, unknown>> | null {
    const clean = text.trim();
    if (!this.#threadId || !clean || clean.length > 100_000) return null;
    return {
      id: this.#nextId++,
      method: "turn/start",
      params: { threadId: this.#threadId, input: [{ type: "text", text: clean }] },
    };
  }

  threadId(): string {
    return this.#threadId;
  }
}

function record(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : null;
}

export function projectCodexAppServerNotification(value: unknown): CodexAgentDelta | CodexTurnTerminal | null {
  const root = record(value);
  if (!root || typeof root.method !== "string") return null;
  const params = record(root.params);
  if (!params) return null;
  if (root.method === "item/agentMessage/delta") {
    const threadId = typeof params.threadId === "string" ? params.threadId : "";
    const turnId = typeof params.turnId === "string" ? params.turnId : "";
    const itemId = typeof params.itemId === "string" ? params.itemId : "";
    const delta = typeof params.delta === "string" ? params.delta : "";
    if (!threadId || !turnId || !itemId || !delta || delta.length > 100_000) return null;
    return { threadId, turnId, itemId, delta };
  }
  if (root.method === "turn/completed") {
    const turn = record(params.turn);
    const threadId = typeof params.threadId === "string" ? params.threadId : "";
    const turnId = turn && typeof turn.id === "string" ? turn.id : "";
    const status = turn && typeof turn.status === "string" ? turn.status : "";
    if (!threadId || !turnId || !["completed", "failed", "interrupted"].includes(status)) return null;
    return { threadId, turnId, status: status as CodexTurnTerminal["status"] };
  }
  return null;
}
