/// <reference types="node" />

import path from "node:path";

export const MAX_STUDIO_PROJECT_CHARS = 2_000_000;
export const MAX_STUDIO_PACKAGE_BYTES = 64 * 1024 * 1024;
export const MAX_STUDIO_SKILL_TEST_FILES = 64;
export const MAX_STUDIO_SKILL_TEST_BYTES = 2 * 1024 * 1024;
export const MAX_STUDIO_SKILL_TEST_ARGUMENT_CHARS = 32 * 1024;
export const MAX_STUDIO_SKILL_TEST_TIMEOUT_MS = 30_000;

export type StudioEnvironment = Readonly<{
  host: "ocp-desktop";
  workspaceName: string | null;
  hasLastOutput: boolean;
  runtimeAvailable: boolean;
  skillTestAvailable: boolean;
  signingAvailable: boolean;
  signingPublisherId: string | null;
}>;

export type StudioWorkspaceResult =
  | Readonly<{ status: "selected"; workspaceName: string }>
  | Readonly<{ status: "cancelled" }>;

export type StudioSaveResult =
  | Readonly<{ status: "saved"; fileName: string; workspaceName: string }>
  | Readonly<{ status: "cancelled" }>;

export type StudioRevealResult =
  | Readonly<{ status: "revealed"; fileName: string }>
  | Readonly<{ status: "no-output" }>;

export type StudioRuntimeTestResult =
  | Readonly<{ status: "submitted"; requestId: string; fileName: string }>
  | Readonly<{ status: "no-output" | "runtime-unavailable" }>;

export type StudioSkillTestFile = Readonly<{
  path: string;
  encoding: "utf8" | "base64";
  content: string;
}>;
export type StudioSkillBuildInput = Readonly<{
  skillId: string;
  version: string;
  license: string;
  files: readonly StudioSkillTestFile[];
}>;
export type StudioSkillBuildResult = Readonly<{
  status: "built";
  packageId: string;
  skillId: string;
  version: string;
  fileName: string;
  sha256: string;
  bytes: number;
  publisherId: string;
  keyId: string;
}>;
export type StudioSkillInstallInput = Readonly<{ expectedSha256: string }>;
export type StudioSkillInstallResult =
  | Readonly<{ status: "installed"; sha256: string; requestId: string }>
  | Readonly<{ status: "failed"; error: string; requestId?: string }>
  | Readonly<{ status: "no-signed-skill" | "runtime-unavailable" }>;
export type StudioSkillTestStartInput = Readonly<{
  skillId: string;
  files: readonly StudioSkillTestFile[];
  timeoutMs: number;
}>;
export type StudioSkillTestInvokeInput = Readonly<{
  sessionId: string;
  toolName: string;
  argumentsJson: string;
}>;
export type StudioSkillTestConsentChoice = "deny" | "allow-once" | "allow-session";
export type StudioSkillTestConsentInput = Readonly<{
  sessionId: string;
  promptId: number;
  choice: StudioSkillTestConsentChoice;
}>;
export type StudioSkillTestCancelInput = Readonly<{ sessionId: string }>;
export type StudioSkillTestPrompt = Readonly<{
  id: number;
  skillId: string;
  request: string;
  risk: "low" | "medium" | "high" | "critical";
  requirement: "none" | "user-choice" | "every-action";
}>;
export type StudioSkillTestResult =
  | Readonly<{ status: "ready"; sessionId: string; tools: readonly unknown[]; rejected: readonly unknown[] }>
  | Readonly<{ status: "consent-required"; sessionId: string; prompt: StudioSkillTestPrompt; activationCount: number; pendingConsentCount: number }>
  | Readonly<{ status: "completed"; sessionId: string; result: unknown; activationCount: number; pendingConsentCount: number }>
  | Readonly<{ status: "failed"; sessionId: string | null; error: string }>
  | Readonly<{ status: "cancelled"; sessionId: string }>
  | Readonly<{ status: "timed-out"; sessionId: string }>
  | Readonly<{ status: "runtime-unavailable"; reason: string }>;

export type StudioProjectSaveInput = Readonly<{ fileName: string; content: string }>;
export type StudioPackageSaveInput = Readonly<{ fileName: string; bytes: Uint8Array }>;
export type StudioPackageSignInput = Readonly<{ bytes: Uint8Array }>;
export type StudioSignedPackageResult = Readonly<{ bytes: Uint8Array }>;
export type StudioSigningIdentity = Readonly<{ publisherId: string; keyId: string; publicKeyHex: string }>;
export type StudioSigningProvisionInput = Readonly<{ publisherId: string }>;

export type StudioCloudMethod = "GET" | "POST" | "DELETE";
export type StudioCloudRequestInput = Readonly<{
  url: string;
  method: StudioCloudMethod;
  accessToken: string;
  body: string | null;
}>;
export type StudioCloudResponse = Readonly<{
  status: number;
  contentType: string;
  bodyText: string;
}>;

export type StudioAuthMethod = "GET" | "POST";
export type StudioAuthRequestInput = Readonly<{
  url: string;
  method: StudioAuthMethod;
  apiKey: string;
  authorization: string | null;
  contentType: string | null;
  xClientInfo: string | null;
  body: string | null;
}>;
export type StudioAuthResponse = StudioCloudResponse;
export type StudioPresignedUploadInput = Readonly<{
  url: string;
  bytes: Uint8Array;
}>;
export type StudioPresignedUploadResult = Readonly<{
  status: number;
}>;

export type StudioOAuthBeginResult = Readonly<{ redirectUrl: string }>;
export type StudioOAuthOpenInput = Readonly<{ url: string }>;
export type StudioOAuthCallbackResult =
  | Readonly<{ status: "code"; code: string }>
  | Readonly<{ status: "error"; error: string }>;

export type StudioDesktopHandoffResult =
  | Readonly<{
      status: "succeeded";
      grant: string;
    }>
  | Readonly<{ status: "signed-out" | "runtime-unavailable" | "failed"; error: string }>;

const WINDOWS_RESERVED_NAMES = new Set([
  "con", "prn", "aux", "nul",
  "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9",
  "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
]);

function record(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null;
}

function exactKeys(value: Record<string, unknown>, expected: readonly string[]): boolean {
  const keys = Object.keys(value).sort();
  const sorted = [...expected].sort();
  return keys.length === sorted.length && keys.every((key, index) => key === sorted[index]);
}

export function sanitizeStudioFileName(value: unknown, extension: ".ocp" | ".ocp-project.json"): string | null {
  if (typeof value !== "string") return null;
  const fileName = value.trim();
  const hasControlCharacter = [...fileName].some((character) => {
    const codePoint = character.codePointAt(0) ?? 0;
    return codePoint < 32;
  });
  if (
    fileName.length < extension.length + 1
    || fileName.length > 180
    || !fileName.toLowerCase().endsWith(extension)
    || fileName.endsWith(".")
    || fileName.endsWith(" ")
    || hasControlCharacter
    || /[\\/:*?"<>|]/.test(fileName)
    || !/^[A-Za-z0-9][A-Za-z0-9._ +()-]*$/.test(fileName)
  ) return null;

  const stem = fileName.slice(0, -extension.length).trim();
  if (!stem) return null;
  const firstSegment = stem.split(".")[0]?.toLowerCase() ?? "";
  if (WINDOWS_RESERVED_NAMES.has(firstSegment)) return null;
  return fileName;
}

export function sanitizeStudioProjectSaveInput(value: unknown): StudioProjectSaveInput | null {
  const source = record(value);
  if (!source || !exactKeys(source, ["fileName", "content"])) return null;
  const fileName = sanitizeStudioFileName(source.fileName, ".ocp-project.json");
  if (
    !fileName
    || typeof source.content !== "string"
    || source.content.length < 2
    || source.content.length > MAX_STUDIO_PROJECT_CHARS
  ) return null;
  return { fileName, content: source.content };
}

function sanitizeStudioPackageBytes(value: unknown): Uint8Array | null {
  let bytes: Uint8Array;
  if (value instanceof Uint8Array) bytes = value;
  else if (value instanceof ArrayBuffer) bytes = new Uint8Array(value);
  else return null;
  if (bytes.byteLength < 1 || bytes.byteLength > MAX_STUDIO_PACKAGE_BYTES) return null;
  return bytes;
}

export function sanitizeStudioPackageSaveInput(value: unknown): StudioPackageSaveInput | null {
  const source = record(value);
  if (!source || !exactKeys(source, ["fileName", "bytes"])) return null;
  const fileName = sanitizeStudioFileName(source.fileName, ".ocp");
  const bytes = sanitizeStudioPackageBytes(source.bytes);
  if (!fileName || !bytes) return null;
  return { fileName, bytes };
}

export function sanitizeStudioPackageSignInput(value: unknown): StudioPackageSignInput | null {
  const source = record(value);
  if (!source || !exactKeys(source, ["bytes"])) return null;
  const bytes = sanitizeStudioPackageBytes(source.bytes);
  return bytes ? { bytes } : null;
}

export function sanitizeStudioSigningProvisionInput(value: unknown): StudioSigningProvisionInput | null {
  const source = record(value);
  if (!source || !exactKeys(source, ["publisherId"])) return null;
  if (typeof source.publisherId !== "string") return null;
  const publisherId = source.publisherId.trim().toLowerCase();
  if (!/^[a-z0-9]+(?:[.-][a-z0-9]+)*$/.test(publisherId) || publisherId.length > 128) return null;
  return { publisherId };
}

export function sanitizeStudioOAuthOpenInput(value: unknown): StudioOAuthOpenInput | null {
  const source = record(value);
  if (!source || !exactKeys(source, ["url"]) || typeof source.url !== "string") return null;
  let url: URL;
  try {
    url = new URL(source.url);
  } catch {
    return null;
  }
  if (
    url.protocol !== "https:"
    || url.username
    || url.password
    || url.pathname !== "/auth/v1/authorize"
  ) return null;
  return { url: url.toString() };
}

function safeStudioSkillTestPath(value: unknown): string | null {
  if (typeof value !== "string" || value.length < 7 || value.length > 240 || value.includes("\\") || value.includes("\0")) return null;
  const normalized = path.posix.normalize(value);
  if (normalized !== value || !normalized.startsWith("skill/") || normalized.includes("../") || normalized.endsWith("/")) return null;
  const relative = normalized.slice("skill/".length);
  if (["SKILL.md", "ocp.skill.json", "ocp.tool.json"].includes(relative)) return normalized;
  if (!/^(?:references|assets|scripts)\/[A-Za-z0-9][A-Za-z0-9._/ +()-]*$/.test(relative)) return null;
  return normalized;
}

function decodedStudioSkillTestBytes(file: StudioSkillTestFile): number | null {
  if (file.encoding === "utf8") return Buffer.byteLength(file.content, "utf8");
  if (file.encoding !== "base64" || !/^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/.test(file.content)) return null;
  try {
    return Buffer.from(file.content, "base64").byteLength;
  } catch {
    return null;
  }
}

export function sanitizeStudioSkillTestStartInput(value: unknown): StudioSkillTestStartInput | null {
  const source = record(value);
  if (!source || !exactKeys(source, ["skillId", "files", "timeoutMs"])) return null;
  if (typeof source.skillId !== "string" || !/^[a-z0-9](?:[a-z0-9-]{0,62}[a-z0-9])?$/.test(source.skillId) || source.skillId.includes("--")) return null;
  if (!Array.isArray(source.files) || source.files.length < 2 || source.files.length > MAX_STUDIO_SKILL_TEST_FILES) return null;
  if (!Number.isInteger(source.timeoutMs) || Number(source.timeoutMs) < 250 || Number(source.timeoutMs) > MAX_STUDIO_SKILL_TEST_TIMEOUT_MS) return null;

  const files: StudioSkillTestFile[] = [];
  const seen = new Set<string>();
  let totalBytes = 0;
  for (const candidate of source.files) {
    const file = record(candidate);
    if (!file || !exactKeys(file, ["path", "encoding", "content"])) return null;
    const safePath = safeStudioSkillTestPath(file.path);
    if (!safePath || seen.has(safePath) || (file.encoding !== "utf8" && file.encoding !== "base64") || typeof file.content !== "string") return null;
    const normalized: StudioSkillTestFile = { path: safePath, encoding: file.encoding, content: file.content };
    const bytes = decodedStudioSkillTestBytes(normalized);
    if (bytes === null || bytes > MAX_STUDIO_SKILL_TEST_BYTES) return null;
    totalBytes += bytes;
    if (totalBytes > MAX_STUDIO_SKILL_TEST_BYTES) return null;
    seen.add(safePath);
    files.push(normalized);
  }
  if (!seen.has("skill/SKILL.md") || !seen.has("skill/ocp.skill.json")) return null;
  return {
    skillId: source.skillId,
    files,
    timeoutMs: Number(source.timeoutMs),
  };
}

export function sanitizeStudioSkillBuildInput(value: unknown): StudioSkillBuildInput | null {
  const source = record(value);
  if (!source || !exactKeys(source, ["skillId", "version", "license", "files"])) return null;
  if (typeof source.version !== "string" || !/^(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/.test(source.version)) return null;
  if (typeof source.license !== "string" || source.license.length > 256) return null;
  const staged = sanitizeStudioSkillTestStartInput({ skillId: source.skillId, files: source.files, timeoutMs: 5_000 });
  if (!staged) return null;
  return { skillId: staged.skillId, version: source.version, license: source.license.trim(), files: staged.files };
}

export function sanitizeStudioSkillTestInvokeInput(value: unknown): StudioSkillTestInvokeInput | null {
  const source = record(value);
  if (!source || !exactKeys(source, ["sessionId", "toolName", "argumentsJson"])) return null;
  if (typeof source.sessionId !== "string" || !/^[0-9a-f-]{36}$/i.test(source.sessionId)) return null;
  if (typeof source.toolName !== "string" || !/^[A-Za-z0-9_-]{1,64}$/.test(source.toolName)) return null;
  if (typeof source.argumentsJson !== "string" || source.argumentsJson.length > MAX_STUDIO_SKILL_TEST_ARGUMENT_CHARS) return null;
  try {
    const parsed = source.argumentsJson.trim() ? JSON.parse(source.argumentsJson) : {};
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return null;
  } catch {
    return null;
  }
  return { sessionId: source.sessionId, toolName: source.toolName, argumentsJson: source.argumentsJson };
}

export function sanitizeStudioSkillTestConsentInput(value: unknown): StudioSkillTestConsentInput | null {
  const source = record(value);
  if (!source || !exactKeys(source, ["sessionId", "promptId", "choice"])) return null;
  if (typeof source.sessionId !== "string" || !/^[0-9a-f-]{36}$/i.test(source.sessionId)) return null;
  if (!Number.isSafeInteger(source.promptId) || Number(source.promptId) < 1) return null;
  if (!new Set(["deny", "allow-once", "allow-session"]).has(String(source.choice))) return null;
  return { sessionId: source.sessionId, promptId: Number(source.promptId), choice: source.choice as StudioSkillTestConsentChoice };
}

export function sanitizeStudioSkillInstallInput(value: unknown): StudioSkillInstallInput | null {
  const source = record(value);
  if (!source || !exactKeys(source, ["expectedSha256"]) || typeof source.expectedSha256 !== "string" || !/^[0-9a-f]{64}$/i.test(source.expectedSha256)) return null;
  return { expectedSha256: source.expectedSha256.toLowerCase() };
}

export function sanitizeStudioSkillTestCancelInput(value: unknown): StudioSkillTestCancelInput | null {
  const source = record(value);
  if (!source || !exactKeys(source, ["sessionId"]) || typeof source.sessionId !== "string" || !/^[0-9a-f-]{36}$/i.test(source.sessionId)) return null;
  return { sessionId: source.sessionId };
}

export function resolveStudioIndexPath(options: Readonly<{ defaultApp: boolean; resourcesPath: string; moduleDir: string }>): string {
  return options.defaultApp
    ? path.resolve(options.moduleDir, "../../../animation-studio/app/dist/index.html")
    : path.join(options.resourcesPath, "studio", "index.html");
}

export function resolveStudioDevelopmentUrl(value: unknown): string | null {
  if (typeof value !== "string" || value.trim().length === 0 || value.length > 2_048) return null;
  try {
    const url = new URL(value.trim());
    if (url.protocol !== "http:" || (url.hostname !== "127.0.0.1" && url.hostname !== "localhost")) return null;
    if (url.username || url.password || url.hash) return null;
    return url.toString();
  } catch {
    return null;
  }
}
