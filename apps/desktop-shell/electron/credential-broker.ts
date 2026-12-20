import { randomUUID } from "node:crypto";
import net from "node:net";

const TOKEN_PATTERN = /^[a-f0-9]{64}$/;
const PIPE_NAME_PATTERN = /^ocp-credential-[a-f0-9]{32}$/;
const MAX_CREDENTIAL_LENGTH = 4_096;
const MAX_RESPONSE_BYTES = 4_096;
const BROKER_TIMEOUT_MS = 15_000;

export const credentialProviderIds = ["openai-compatible", "gemini-cloud", "chatgpt-plan", "openai-realtime"] as const;
export type CredentialProviderId = (typeof credentialProviderIds)[number];
export type CredentialStoreResult = Readonly<{
  ok: boolean;
  code: "stored" | "deleted" | "broker-unavailable" | "invalid-request" | "authentication-failed" | "replayed-request" | "keystore-unavailable" | "broker-timeout" | "broker-failed";
}>;
export type CredentialBrokerLaunch = Readonly<{ pipeName: string; capability: string }>;

type BrokerResponse = Readonly<{
  version: 1;
  requestId: string;
  ok: boolean;
  code: CredentialStoreResult["code"];
}>;

function readArgument(args: readonly string[], name: string): string | undefined {
  const prefix = `--${name}=`;
  return args.find((argument) => argument.startsWith(prefix))?.slice(prefix.length);
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function hasExactKeys(value: Record<string, unknown>, keys: readonly string[]): boolean {
  return Object.keys(value).length === keys.length && Object.keys(value).every((key) => keys.includes(key));
}

function safeResult(code: CredentialStoreResult["code"]): CredentialStoreResult {
  return { ok: code === "stored" || code === "deleted", code };
}

export function parseCredentialBrokerLaunch(args: readonly string[]): CredentialBrokerLaunch | null {
  const pipeName = readArgument(args, "ocp-credential-pipe");
  const capability = readArgument(args, "ocp-credential-capability");
  if (!pipeName || !capability || !PIPE_NAME_PATTERN.test(pipeName) || !TOKEN_PATTERN.test(capability)) return null;
  return { pipeName, capability };
}

export function sanitizeCredentialStoreInput(value: unknown): Readonly<{ providerId: CredentialProviderId; credential: string }> | null {
  if (!isRecord(value) || !hasExactKeys(value, ["providerId", "credential"])) return null;
  if (!credentialProviderIds.includes(value.providerId as CredentialProviderId) || typeof value.credential !== "string") return null;
  const credential = value.credential.trim();
  if (!credential || credential.length > MAX_CREDENTIAL_LENGTH || [...credential].some((character) => character.charCodeAt(0) < 32 || character.charCodeAt(0) === 127)) return null;
  return { providerId: value.providerId as CredentialProviderId, credential };
}

function sanitizeBrokerResponse(value: unknown, requestId: string): BrokerResponse | null {
  if (!isRecord(value) || !hasExactKeys(value, ["version", "requestId", "ok", "code"])) return null;
  if (value.version !== 1 || value.requestId !== requestId || typeof value.ok !== "boolean" || typeof value.code !== "string") return null;
  const codes: readonly CredentialStoreResult["code"][] = ["stored", "deleted", "invalid-request", "authentication-failed", "replayed-request", "keystore-unavailable", "broker-failed"];
  const success = value.code === "stored" || value.code === "deleted";
  if (!codes.includes(value.code as CredentialStoreResult["code"]) || value.ok !== success) return null;
  return value as BrokerResponse;
}

export class CredentialBrokerClient {
  readonly #launch: CredentialBrokerLaunch;

  constructor(launch: CredentialBrokerLaunch) {
    this.#launch = launch;
  }

  store(input: Readonly<{ providerId: CredentialProviderId; credential: string }>): Promise<CredentialStoreResult> {
    return this.#request({
      version: 1,
      requestId: randomUUID(),
      capability: this.#launch.capability,
      providerId: input.providerId,
      credential: input.credential,
    });
  }

  /**
   * Preview-only encrypted command handoff. The existing trusted Native
   * Credential Broker encrypts with Win32 CryptProtectData CURRENT_USER.
   * Electron Main never writes plaintext notes into FileRuntimeBridge.
   * A default/old broker refuses this new operation (fail closed).
   */
  sealAgentNotes(notes: string, accountBinding: string): Promise<string | null> {
    const size = Buffer.byteLength(notes, "utf8");
    if (!notes || size > 6000 || notes.includes("\0") || !/^[a-f0-9]{64}$/.test(accountBinding)) return Promise.resolve(null);
    const requestId = randomUUID();
    const payload = Buffer.from(JSON.stringify({
      version: 1, requestId, capability: this.#launch.capability,
      operation: "seal-agent-notes", providerId: "agent-meeting-notes", accountBinding,
      credential: notes,
    }), "utf8");
    if (payload.length > 16_384) {
      payload.fill(0);
      return Promise.resolve(null);
    }
    return new Promise((resolve) => {
      const socket = net.createConnection(`\\\\.\\pipe\\${this.#launch.pipeName}`);
      const chunks: Buffer[] = [];
      let length = 0;
      let settled = false;
      const finish = (result: string | null): void => {
        if (settled) return;
        settled = true;
        payload.fill(0);
        chunks.forEach((part) => part.fill(0));
        socket.destroy();
        resolve(result);
      };
      socket.setTimeout(BROKER_TIMEOUT_MS);
      socket.once("connect", () => socket.write(Buffer.concat([payload, Buffer.from("\n")])));
      socket.on("data", (chunk: Buffer) => {
        length += chunk.length;
        if (length > 14_000) { finish(null); return; }
        chunks.push(chunk);
      });
      socket.once("timeout", () => finish(null));
      socket.once("error", () => finish(null));
      socket.once("end", () => {
        if (settled) return;
        try {
          const response: unknown = JSON.parse(Buffer.concat(chunks).toString("utf8"));
          if (!isRecord(response)
              || !hasExactKeys(response, ["version", "requestId", "ok", "code", "protectedNotes"])
              || response.version !== 1 || response.requestId !== requestId
              || response.ok !== true || response.code !== "sealed"
              || typeof response.protectedNotes !== "string"
              || !/^[A-Za-z0-9+/]+={0,2}$/.test(response.protectedNotes)
              || response.protectedNotes.length > 12000
              || Buffer.from(response.protectedNotes, "base64").length < 16) {
            finish(null); return;
          }
          finish(response.protectedNotes);
        } catch {finish(null);}
      });
    });
  }

  delete(providerId: CredentialProviderId): Promise<CredentialStoreResult> {
    return this.#request({
      version: 1,
      requestId: randomUUID(),
      capability: this.#launch.capability,
      operation: "delete",
      providerId,
    });
  }

  #request(candidate: Readonly<Record<string, unknown>>): Promise<CredentialStoreResult> {
    const requestId = String(candidate.requestId ?? "");
    const payload = Buffer.from(JSON.stringify(candidate), "utf8");
    return new Promise((resolve) => {
      const socket = net.createConnection(`\\\\.\\pipe\\${this.#launch.pipeName}`);
      const responseChunks: Buffer[] = [];
      let responseBytes = 0;
      let settled = false;
      const finish = (result: CredentialStoreResult): void => {
        if (settled) return;
        settled = true;
        payload.fill(0);
        socket.destroy();
        resolve(result);
      };
      socket.setTimeout(BROKER_TIMEOUT_MS);
      socket.once("connect", () => socket.write(Buffer.concat([payload, Buffer.from("\n")])));
      socket.on("data", (chunk: Buffer) => {
        responseBytes += chunk.length;
        if (responseBytes > MAX_RESPONSE_BYTES) {
          finish(safeResult("broker-failed"));
          return;
        }
        responseChunks.push(chunk);
      });
      socket.once("timeout", () => finish(safeResult("broker-timeout")));
      socket.once("error", () => finish(safeResult("broker-unavailable")));
      socket.once("end", () => {
        if (settled) return;
        try {
          const response = sanitizeBrokerResponse(JSON.parse(Buffer.concat(responseChunks).toString("utf8")), requestId);
          finish(response ? safeResult(response.code) : safeResult("broker-failed"));
        } catch {
          finish(safeResult("broker-failed"));
        }
      });
    });
  }
}
