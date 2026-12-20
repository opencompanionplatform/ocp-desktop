import { createHash, randomBytes, randomUUID } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import http from "node:http";
import path from "node:path";

import { createRemoteJWKSet, jwtVerify, type JWTPayload } from "jose";

import type { CredentialBrokerClient } from "./credential-broker";
import {
  CHATGPT_AGENT_NAME,
  CHATGPT_DYNAMIC_CLIENT_ID,
  CHATGPT_PLAN_PROVIDER_ID,
  CHATGPT_PLAN_USAGE_SCOPE,
  CHATGPT_RESOURCE_INVOKE_SCOPE,
  createExtAgentHostId,
  hasChatGPTPlanUsage,
  sanitizeExtAgentHostId,
  type ChatGPTPlanConnectionSummary,
} from "./chatgpt-plan-auth";

const AUTHORIZATION_ENDPOINT = "https://auth.openai.com/api/accounts/authorize";
const TOKEN_ENDPOINT = "https://auth.openai.com/api/accounts/oauth/token";
const JWKS_ENDPOINT = "https://auth.openai.com/.well-known/jwks.json";
const ISSUER = "https://auth.openai.com";
const RESOURCE = "https://api.openai.com/";
const MODELS_ENDPOINT = "https://api.openai.com/v1/models";
const CALLBACK_PATH = "/auth/callback";
const AUTH_TIMEOUT_MS = 180_000;
const REFRESH_MARGIN_MS = 5 * 60_000;
const SCOPES = ["openid", "profile", "email", "offline_access", CHATGPT_RESOURCE_INVOKE_SCOPE, CHATGPT_PLAN_USAGE_SCOPE] as const;

export type ChatGPTPlanModel = Readonly<{ slug: string; displayName: string }>;
export type ChatGPTPlanCoordinatorResult =
  | Readonly<{ ok: true; summary: ChatGPTPlanConnectionSummary }>
  | Readonly<{ ok: false; code: "unavailable" | "cancelled" | "invalid-callback" | "token-exchange-failed" | "identity-invalid" | "plan-not-authorized" | "broker-unavailable" | "storage-failed" }>;

export type ChatGPTPlanCoordinatorDeps = Readonly<{
  userDataPath: string;
  encryptionAvailable: () => boolean;
  encryptString: (plainText: string) => Buffer;
  decryptString: (encrypted: Buffer) => string;
  openExternal: (url: string) => Promise<void>;
  broker: () => CredentialBrokerClient | null;
  fetchImpl?: typeof fetch;
}>;

type StoredProfile = Readonly<{
  profileId: string;
  email: string;
  displayName: string;
  workspaceLabel: string;
  issuer: string;
  subject: string;
  clientId: string;
  idToken: string;
  accessToken: string;
  refreshToken: string;
  scopes: readonly string[];
  expiresAtMs: number;
}>;

type StoredState = Readonly<{
  version: 1;
  extAgentHostId: string;
  activeProfileId: string;
  profiles: readonly StoredProfile[];
}>;

type TokenResponse = Readonly<{
  access_token: string;
  refresh_token: string;
  id_token: string;
  token_type: string;
  expires_in: number;
  scope: string;
}>;

type LoopbackResult = Readonly<{ code: string; state: string; clientId: string }>;

function base64url(bytes: Buffer): string {
  return bytes.toString("base64url");
}

export function createPkcePair(): Readonly<{ verifier: string; challenge: string }> {
  const verifier = base64url(randomBytes(48));
  return { verifier, challenge: createHash("sha256").update(verifier).digest("base64url") };
}

function safeText(value: unknown, max = 320): string {
  if (typeof value !== "string") return "";
  const clean = value.trim();
  if (!clean || clean.length > max || [...clean].some((char) => char.charCodeAt(0) < 32 || char.charCodeAt(0) === 127)) return "";
  return clean;
}

function sanitizeScopes(value: unknown): string[] {
  if (typeof value !== "string") return [];
  return [...new Set(value.split(/\s+/).map((scope) => scope.trim()).filter((scope) => scope.length > 0 && scope.length <= 160))].slice(0, 32);
}

function sanitizeTokenResponse(value: unknown): TokenResponse | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  const record = value as Record<string, unknown>;
  const accessToken = safeText(record.access_token, 16_384);
  const refreshToken = safeText(record.refresh_token, 16_384);
  const idToken = safeText(record.id_token, 16_384);
  const tokenType = safeText(record.token_type, 64);
  const expiresIn = Number(record.expires_in);
  const scope = typeof record.scope === "string" ? record.scope : "";
  if (!accessToken || !refreshToken || !idToken || tokenType.toLowerCase() !== "bearer" || !Number.isSafeInteger(expiresIn) || expiresIn <= 0 || expiresIn > 86_400) return null;
  return { access_token: accessToken, refresh_token: refreshToken, id_token: idToken, token_type: tokenType, expires_in: expiresIn, scope };
}

function summary(profile: StoredProfile, nowMs = Date.now()): ChatGPTPlanConnectionSummary {
  const connected = Boolean(profile.accessToken && profile.refreshToken && profile.expiresAtMs > 0);
  return {
    version: 1,
    providerId: CHATGPT_PLAN_PROVIDER_ID,
    profileId: profile.profileId,
    status: connected ? (profile.expiresAtMs <= nowMs ? "expired" : "connected") : "disconnected",
    email: profile.email,
    displayName: profile.displayName,
    workspaceLabel: profile.workspaceLabel,
    planUsageEnabled: hasChatGPTPlanUsage(profile.scopes),
    expiresAtMs: profile.expiresAtMs,
  };
}

export function buildAuthorizationUrl(input: Readonly<{
  clientId: string;
  extAgentHostId: string;
  redirectUri: string;
  state: string;
  nonce: string;
  codeChallenge: string;
  idTokenHint?: string;
  newRegistration: boolean;
}>): string {
  const url = new URL(AUTHORIZATION_ENDPOINT);
  url.searchParams.set("response_type", "code");
  url.searchParams.set("client_id", input.clientId);
  url.searchParams.set("redirect_uri", input.redirectUri);
  url.searchParams.set("scope", SCOPES.join(" "));
  url.searchParams.set("resource", RESOURCE);
  url.searchParams.set("code_challenge", input.codeChallenge);
  url.searchParams.set("code_challenge_method", "S256");
  url.searchParams.set("state", input.state);
  url.searchParams.set("nonce", input.nonce);
  url.searchParams.set("ext_agent_host_id", input.extAgentHostId);
  if (input.newRegistration) url.searchParams.set("agent_name_hint", CHATGPT_AGENT_NAME);
  if (input.idTokenHint) url.searchParams.set("id_token_hint", input.idTokenHint);
  return url.toString();
}

export class ChatGPTPlanCoordinator {
  readonly #deps: ChatGPTPlanCoordinatorDeps;
  readonly #fetch: typeof fetch;
  readonly #statePath: string;
  readonly #jwks = createRemoteJWKSet(new URL(JWKS_ENDPOINT));
  #refreshInFlight: Promise<StoredProfile | null> | null = null;

  constructor(deps: ChatGPTPlanCoordinatorDeps) {
    this.#deps = deps;
    this.#fetch = deps.fetchImpl ?? fetch;
    this.#statePath = path.join(deps.userDataPath, "chatgpt-plan-profiles.bin");
  }

  list(): readonly ChatGPTPlanConnectionSummary[] {
    return this.#load().profiles.map((profile) => summary(profile));
  }

  active(): ChatGPTPlanConnectionSummary | null {
    const state = this.#load();
    const profile = state.profiles.find((candidate) => candidate.profileId === state.activeProfileId);
    return profile ? summary(profile) : null;
  }

  async signIn(profileId = ""): Promise<ChatGPTPlanCoordinatorResult> {
    if (!this.#deps.encryptionAvailable() || !this.#deps.broker()) return { ok: false, code: "unavailable" };
    const state = this.#load();
    const existing = state.profiles.find((profile) => profile.profileId === profileId);
    const pkce = createPkcePair();
    const oauthState = base64url(randomBytes(32));
    const nonce = base64url(randomBytes(32));
    const loopback = await this.#openLoopback(oauthState);
    if (!loopback) return { ok: false, code: "unavailable" };
    const clientId = existing?.clientId || CHATGPT_DYNAMIC_CLIENT_ID;
    const authorizationUrl = buildAuthorizationUrl({
      clientId,
      extAgentHostId: state.extAgentHostId,
      redirectUri: loopback.redirectUri,
      state: oauthState,
      nonce,
      codeChallenge: pkce.challenge,
      idTokenHint: existing?.idToken || undefined,
      newRegistration: !existing,
    });
    try {
      await this.#deps.openExternal(authorizationUrl);
    } catch {
      loopback.close();
      return { ok: false, code: "unavailable" };
    }
    const callback = await loopback.result;
    loopback.close();
    if (!callback || callback.state !== oauthState) return { ok: false, code: callback ? "invalid-callback" : "cancelled" };
    const issuedClientId = callback.clientId || clientId;
    if (issuedClientId === CHATGPT_DYNAMIC_CLIENT_ID || (existing && issuedClientId !== existing.clientId)) return { ok: false, code: "invalid-callback" };

    const token = await this.#exchangeCode(callback.code, issuedClientId, loopback.redirectUri, pkce.verifier);
    if (!token) return { ok: false, code: "token-exchange-failed" };
    const claims = await this.#verifyIdToken(token.id_token, issuedClientId, nonce);
    if (!claims) return { ok: false, code: "identity-invalid" };
    if (existing && (claims.sub !== existing.subject || claims.iss !== existing.issuer)) return { ok: false, code: "identity-invalid" };
    const scopes = sanitizeScopes(token.scope);
    if (!hasChatGPTPlanUsage(scopes)) return { ok: false, code: "plan-not-authorized" };

    const subject = safeText(claims.sub);
    const issuer = safeText(claims.iss, 2_048);
    if (!subject || !issuer) return { ok: false, code: "identity-invalid" };
    const email = safeText(claims.email) || existing?.email || "ChatGPT account";
    const displayName = safeText(claims.name) || existing?.displayName || email;
    const workspaceLabel = safeText(claims.workspace_name) || safeText(claims.organization_name) || existing?.workspaceLabel || "ChatGPT";
    const nextProfile: StoredProfile = {
      profileId: existing?.profileId || randomUUID(),
      email,
      displayName,
      workspaceLabel,
      issuer,
      subject,
      clientId: issuedClientId,
      idToken: token.id_token,
      accessToken: token.access_token,
      refreshToken: token.refresh_token,
      scopes,
      expiresAtMs: Date.now() + token.expires_in * 1000,
    };
    const profiles = state.profiles.filter((profile) => profile.profileId !== nextProfile.profileId).concat(nextProfile);
    if (!this.#save({ ...state, profiles, activeProfileId: nextProfile.profileId })) return { ok: false, code: "storage-failed" };
    const mirror = await this.#deps.broker()?.store({ providerId: "chatgpt-plan", credential: nextProfile.accessToken });
    if (!mirror?.ok) return { ok: false, code: "broker-unavailable" };
    return { ok: true, summary: summary(nextProfile) };
  }

  async select(profileId: string): Promise<ChatGPTPlanConnectionSummary | null> {
    const state = this.#load();
    const profile = state.profiles.find((candidate) => candidate.profileId === profileId);
    if (!profile) return null;
    const current = await this.#ensureFresh(profile);
    if (!current) return null;
    if (!this.#save({ ...state, activeProfileId: current.profileId, profiles: state.profiles.map((item) => item.profileId === current.profileId ? current : item) })) return null;
    const mirror = await this.#deps.broker()?.store({ providerId: "chatgpt-plan", credential: current.accessToken });
    return mirror?.ok ? summary(current) : null;
  }

  async signOut(profileId: string): Promise<boolean> {
    const state = this.#load();
    const profile = state.profiles.find((candidate) => candidate.profileId === profileId);
    if (!profile) return false;
    const disconnected: StoredProfile = { ...profile, idToken: "", accessToken: "", refreshToken: "", scopes: [], expiresAtMs: 0 };
    const profiles = state.profiles.map((candidate) => candidate.profileId === profileId ? disconnected : candidate);
    if (!this.#save({ ...state, profiles, activeProfileId: state.activeProfileId === profileId ? "" : state.activeProfileId })) return false;
    const deleted = await this.#deps.broker()?.delete("chatgpt-plan");
    return deleted?.ok ?? false;
  }

  async listModels(): Promise<readonly ChatGPTPlanModel[]> {
    const state = this.#load();
    const selected = state.profiles.find((profile) => profile.profileId === state.activeProfileId);
    if (!selected) return [];
    const profile = await this.#ensureFresh(selected);
    if (!profile) return [];
    const response = await this.#fetch(MODELS_ENDPOINT, { headers: { Authorization: `Bearer ${profile.accessToken}` } }).catch(() => null);
    if (!response?.ok) return [];
    const payload = await response.json().catch(() => null) as unknown;
    if (typeof payload !== "object" || payload === null || Array.isArray(payload)) return [];
    const data = (payload as Record<string, unknown>).data;
    if (!Array.isArray(data)) return [];
    const models: ChatGPTPlanModel[] = [];
    for (const item of data) {
      if (typeof item !== "object" || item === null || Array.isArray(item)) continue;
      const record = item as Record<string, unknown>;
      if (record.visibility !== "list") continue;
      const slug = safeText(record.slug, 160);
      const displayName = safeText(record.display_name, 160) || slug;
      if (slug) models.push({ slug, displayName });
      if (models.length >= 100) break;
    }
    return models;
  }

  async #ensureFresh(profile: StoredProfile): Promise<StoredProfile | null> {
    if (profile.accessToken && profile.expiresAtMs - Date.now() > REFRESH_MARGIN_MS) return profile;
    if (!profile.refreshToken || !profile.clientId) return null;
    if (this.#refreshInFlight) return this.#refreshInFlight;
    this.#refreshInFlight = this.#refresh(profile).finally(() => { this.#refreshInFlight = null; });
    return this.#refreshInFlight;
  }

  async #refresh(profile: StoredProfile): Promise<StoredProfile | null> {
    const body = new URLSearchParams({
      grant_type: "refresh_token",
      client_id: profile.clientId,
      refresh_token: profile.refreshToken,
      resource: RESOURCE,
    });
    const response = await this.#fetch(TOKEN_ENDPOINT, { method: "POST", headers: { "content-type": "application/x-www-form-urlencoded" }, body }).catch(() => null);
    if (!response?.ok) return null;
    const token = sanitizeTokenResponse(await response.json().catch(() => null));
    if (!token) return null;
    const claims = await this.#verifyIdToken(token.id_token, profile.clientId);
    if (!claims || claims.sub !== profile.subject || claims.iss !== profile.issuer) return null;
    const next: StoredProfile = { ...profile, idToken: token.id_token, accessToken: token.access_token, refreshToken: token.refresh_token, scopes: sanitizeScopes(token.scope), expiresAtMs: Date.now() + token.expires_in * 1000 };
    if (!hasChatGPTPlanUsage(next.scopes)) return null;
    const state = this.#load();
    this.#save({ ...state, profiles: state.profiles.map((candidate) => candidate.profileId === next.profileId ? next : candidate) });
    await this.#deps.broker()?.store({ providerId: "chatgpt-plan", credential: next.accessToken });
    return next;
  }

  async #exchangeCode(code: string, clientId: string, redirectUri: string, verifier: string): Promise<TokenResponse | null> {
    const body = new URLSearchParams({ grant_type: "authorization_code", code, client_id: clientId, redirect_uri: redirectUri, code_verifier: verifier, resource: RESOURCE });
    const response = await this.#fetch(TOKEN_ENDPOINT, { method: "POST", headers: { "content-type": "application/x-www-form-urlencoded" }, body }).catch(() => null);
    return response?.ok ? sanitizeTokenResponse(await response.json().catch(() => null)) : null;
  }

  async #verifyIdToken(token: string, clientId: string, nonce?: string): Promise<JWTPayload | null> {
    try {
      const { payload } = await jwtVerify(token, this.#jwks, { issuer: ISSUER, audience: clientId });
      if (nonce && payload.nonce !== nonce) return null;
      return payload;
    } catch {
      return null;
    }
  }

  #load(): StoredState {
    const fallback = (): StoredState => ({ version: 1, extAgentHostId: createExtAgentHostId(), activeProfileId: "", profiles: [] });
    if (!this.#deps.encryptionAvailable() || !existsSync(this.#statePath)) return fallback();
    try {
      const parsed = JSON.parse(this.#deps.decryptString(readFileSync(this.#statePath))) as StoredState;
      const hostId = sanitizeExtAgentHostId(parsed.extAgentHostId);
      if (parsed.version !== 1 || !hostId || !Array.isArray(parsed.profiles)) return fallback();
      return { ...parsed, extAgentHostId: hostId };
    } catch {
      return fallback();
    }
  }

  #save(state: StoredState): boolean {
    if (!this.#deps.encryptionAvailable()) return false;
    try {
      mkdirSync(path.dirname(this.#statePath), { recursive: true });
      const temp = `${this.#statePath}.${process.pid}.tmp`;
      writeFileSync(temp, this.#deps.encryptString(JSON.stringify(state)), { mode: 0o600 });
      renameSync(temp, this.#statePath);
      return true;
    } catch {
      return false;
    }
  }

  async #openLoopback(expectedState: string): Promise<Readonly<{ redirectUri: string; result: Promise<LoopbackResult | null>; close: () => void }> | null> {
    let resolveResult: (result: LoopbackResult | null) => void = () => undefined;
    const result = new Promise<LoopbackResult | null>((resolve) => { resolveResult = resolve; });
    const server = http.createServer((request, response) => {
      try {
        const url = new URL(request.url ?? "/", "http://127.0.0.1");
        if (request.method !== "GET" || url.pathname !== CALLBACK_PATH) {
          response.writeHead(404).end();
          return;
        }
        const state = url.searchParams.get("state") ?? "";
        const code = url.searchParams.get("code") ?? "";
        const clientId = url.searchParams.get("client_id") ?? "";
        if (!code || state !== expectedState) {
          response.writeHead(400, { "content-type": "text/plain; charset=utf-8" }).end("OCP authorization failed. You can close this window.");
          resolveResult(null);
          return;
        }
        response.writeHead(200, { "content-type": "text/plain; charset=utf-8" }).end("OCP is connected. You can close this window.");
        resolveResult({ code, state, clientId });
      } catch {
        response.writeHead(400).end();
        resolveResult(null);
      }
    });
    const opened = await new Promise<boolean>((resolve) => {
      server.once("error", () => resolve(false));
      server.listen(0, "127.0.0.1", () => resolve(true));
    });
    if (!opened) return null;
    const address = server.address();
    if (!address || typeof address === "string") { server.close(); return null; }
    const timer = setTimeout(() => resolveResult(null), AUTH_TIMEOUT_MS);
    const close = (): void => { clearTimeout(timer); server.close(); };
    return { redirectUri: `http://127.0.0.1:${address.port}${CALLBACK_PATH}`, result, close };
  }
}

