import { randomUUID } from "node:crypto";

export const CHATGPT_PLAN_PROVIDER_ID = "chatgpt-plan" as const;
export const CHATGPT_DYNAMIC_CLIENT_ID = "dynamic_agent_client" as const;
export const CHATGPT_AGENT_NAME = "open_companion_platform" as const;
export const CHATGPT_PLAN_USAGE_SCOPE = "chatgpt.tokens.use.direct" as const;
export const CHATGPT_RESOURCE_INVOKE_SCOPE = "resource.invoke" as const;

const HOST_ID_PATTERN = /^urn:uuid:[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
const PROFILE_ID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
const SAFE_TEXT_MAX = 320;
const MAX_SCOPES = 32;

export type ChatGPTPlanConnectionStatus = "disconnected" | "connected" | "expired" | "revoked" | "error";

/**
 * Renderer-safe account projection. Tokens, issued client IDs, host IDs and ID
 * tokens intentionally do not exist in this shape.
 */
export type ChatGPTPlanConnectionSummary = Readonly<{
  version: 1;
  providerId: typeof CHATGPT_PLAN_PROVIDER_ID;
  profileId: string;
  status: ChatGPTPlanConnectionStatus;
  email: string;
  displayName: string;
  workspaceLabel: string;
  planUsageEnabled: boolean;
  expiresAtMs: number;
}>;

/** Main-process / broker-owned authorization record. Never send this object to a renderer. */
export type ChatGPTPlanProtectedProfile = Readonly<{
  profileId: string;
  email: string;
  displayName: string;
  workspaceLabel: string;
  issuer: string;
  subject: string;
  clientId: string;
  extAgentHostId: string;
  idToken: string;
  accessToken: string;
  refreshToken: string;
  scopes: readonly string[];
  expiresAtMs: number;
}>;

export type ChatGPTPlanRegistrationStart = Readonly<{
  clientId: typeof CHATGPT_DYNAMIC_CLIENT_ID;
  extAgentHostId: string;
  agentNameHint: typeof CHATGPT_AGENT_NAME;
}>;

/** Current preview request constraints for ChatGPT-plan Responses usage. */
export const CHATGPT_PLAN_REQUEST_POLICY = Object.freeze({
  store: false,
  stream: true,
  supportsAudioInput: false,
  supportsTranscriptionApi: false,
  supportsPersistentPreviousResponseIdOverHttp: false,
} as const);

function safeText(value: unknown, maximum = SAFE_TEXT_MAX): value is string {
  return typeof value === "string"
    && value.length <= maximum
    && ![...value].some((character) => character.charCodeAt(0) < 32 || character.charCodeAt(0) === 127);
}

export function createExtAgentHostId(uuidFactory: () => string = randomUUID): string {
  const hostId = `urn:uuid:${uuidFactory()}`;
  if (!HOST_ID_PATTERN.test(hostId)) throw new Error("invalid generated ext_agent_host_id");
  return hostId;
}

export function sanitizeExtAgentHostId(value: unknown): string | null {
  return typeof value === "string" && HOST_ID_PATTERN.test(value) ? value.toLowerCase() : null;
}

export function buildChatGPTPlanRegistrationStart(extAgentHostId: unknown): ChatGPTPlanRegistrationStart | null {
  const hostId = sanitizeExtAgentHostId(extAgentHostId);
  if (!hostId) return null;
  return {
    clientId: CHATGPT_DYNAMIC_CLIENT_ID,
    extAgentHostId: hostId,
    agentNameHint: CHATGPT_AGENT_NAME,
  };
}

export function hasChatGPTPlanUsage(scopes: readonly string[]): boolean {
  return scopes.includes(CHATGPT_PLAN_USAGE_SCOPE) && scopes.includes(CHATGPT_RESOURCE_INVOKE_SCOPE);
}

export function projectChatGPTPlanProfile(profile: ChatGPTPlanProtectedProfile, nowMs = Date.now()): ChatGPTPlanConnectionSummary | null {
  if (!PROFILE_ID_PATTERN.test(profile.profileId)
    || !safeText(profile.email)
    || !safeText(profile.displayName)
    || !safeText(profile.workspaceLabel)
    || !safeText(profile.issuer, 2_048)
    || !safeText(profile.subject)
    || !safeText(profile.clientId)
    || !sanitizeExtAgentHostId(profile.extAgentHostId)
    || !Array.isArray(profile.scopes)
    || profile.scopes.length > MAX_SCOPES
    || profile.scopes.some((scope) => !safeText(scope, 160))
    || !Number.isSafeInteger(profile.expiresAtMs)
    || profile.expiresAtMs < 0) return null;

  const usageEnabled = hasChatGPTPlanUsage(profile.scopes);
  const status: ChatGPTPlanConnectionStatus = profile.expiresAtMs > 0 && profile.expiresAtMs <= nowMs ? "expired" : "connected";
  return {
    version: 1,
    providerId: CHATGPT_PLAN_PROVIDER_ID,
    profileId: profile.profileId.toLowerCase(),
    status,
    email: profile.email,
    displayName: profile.displayName,
    workspaceLabel: profile.workspaceLabel,
    planUsageEnabled: usageEnabled,
    expiresAtMs: profile.expiresAtMs,
  };
}

export function sanitizeChatGPTPlanConnectionSummary(value: unknown): ChatGPTPlanConnectionSummary | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  const record = value as Record<string, unknown>;
  const keys = ["version", "providerId", "profileId", "status", "email", "displayName", "workspaceLabel", "planUsageEnabled", "expiresAtMs"] as const;
  if (Object.keys(record).length !== keys.length || Object.keys(record).some((key) => !keys.includes(key as typeof keys[number]))) return null;
  if (record.version !== 1 || record.providerId !== CHATGPT_PLAN_PROVIDER_ID) return null;
  if (typeof record.profileId !== "string" || !PROFILE_ID_PATTERN.test(record.profileId)) return null;
  if (!safeText(record.email) || !safeText(record.displayName) || !safeText(record.workspaceLabel)) return null;
  if (!["disconnected", "connected", "expired", "revoked", "error"].includes(String(record.status))) return null;
  if (typeof record.planUsageEnabled !== "boolean" || typeof record.expiresAtMs !== "number" || !Number.isSafeInteger(record.expiresAtMs) || record.expiresAtMs < 0) return null;
  return {
    version: 1,
    providerId: CHATGPT_PLAN_PROVIDER_ID,
    profileId: record.profileId.toLowerCase(),
    status: record.status as ChatGPTPlanConnectionStatus,
    email: record.email,
    displayName: record.displayName,
    workspaceLabel: record.workspaceLabel,
    planUsageEnabled: record.planUsageEnabled,
    expiresAtMs: record.expiresAtMs,
  };
}
