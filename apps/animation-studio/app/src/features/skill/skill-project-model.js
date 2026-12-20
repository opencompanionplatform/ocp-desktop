import { createDefaultCapabilityManifest, normalizeCapabilityManifest } from "./skill-capability-model.js";
import { normalizeToolDescriptor } from "./skill-tool-model.js";
export const SKILL_PROJECT_SCHEMA = "ocp.creator-skill-project/1";
export const SKILL_PROJECT_AUTOSAVE_KEY = "ocp.creatorStudio.skillProject.active.v1";
export const SKILL_PROJECT_RECOVERY_KEY = "ocp.creatorStudio.skillProject.recovery.v1";
export const MAX_SKILL_PROJECT_CHARS = 524_288;
export const MAX_IMPORTED_RESOURCE_BYTES = 393_216;
export const MAX_IMPORTED_FILES = 64;
export const MAX_IMPORTED_FILE_BYTES = 131_072;

const SKILL_NAME_PATTERN = /^[a-z0-9](?:[a-z0-9-]{0,62}[a-z0-9])?$/;
const SEMVER_PATTERN = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;
const SAFE_RESOURCE_PATTERN = /^(?:references|assets|scripts)\/[A-Za-z0-9][A-Za-z0-9._/ +()-]*$/;
const AUTHORITY_FILES = new Set(["ocp.skill.json", "provenance.json", "security_report.json", "store_metadata.json"]);

function nowIso(now) {
  return (now instanceof Date ? now : new Date()).toISOString();
}

function text(value, max = Number.MAX_SAFE_INTEGER) {
  if (typeof value !== "string") return "";
  return value.trim().slice(0, max);
}

export function validSkillName(value) {
  const name = text(value, 64);
  if (name.length < 1 || name.length > 64 || name.startsWith("-") || name.endsWith("-") || name.includes("--")) return false;
  return SKILL_NAME_PATTERN.test(name);
}

export function validateSkillEditorDraft(draft = {}) {
  const diagnostics = [];
  const id = typeof draft.id === "string" ? draft.id.trim() : "";
  const name = typeof draft.name === "string" ? draft.name.trim() : "";
  const description = typeof draft.description === "string" ? draft.description.trim() : "";
  const version = typeof draft.version === "string" ? draft.version.trim() : "";
  const instructions = typeof draft.instructions === "string" ? draft.instructions.trim() : "";
  const license = typeof draft.license === "string" ? draft.license.trim() : "";
  const compatibility = typeof draft.compatibility === "string" ? draft.compatibility.trim() : "";

  if (!validSkillName(id)) diagnostics.push({ field: "id", level: "error", code: "skill-id", message: "Skill ID must be lowercase letters/numbers with single hyphens, up to 64 characters." });
  if (!name) diagnostics.push({ field: "name", level: "error", code: "skill-name", message: "Display name is required." });
  else if (name.length > 120) diagnostics.push({ field: "name", level: "error", code: "skill-name-length", message: "Display name must be 120 characters or fewer." });
  if (!description) diagnostics.push({ field: "description", level: "error", code: "skill-description", message: "Description is required." });
  else if (description.length > 1024) diagnostics.push({ field: "description", level: "error", code: "skill-description-length", message: "Description must be 1024 characters or fewer." });
  if (!SEMVER_PATTERN.test(version)) diagnostics.push({ field: "version", level: "error", code: "skill-version", message: "Version must be valid SemVer, for example 1.0.0 or 1.0.0-beta.1." });
  if (!instructions) diagnostics.push({ field: "instructions", level: "error", code: "skill-instructions", message: "Instructions are required." });
  else if (instructions.length > 131072) diagnostics.push({ field: "instructions", level: "error", code: "skill-instructions-length", message: "Instructions exceed the 131072-character limit." });
  if (license.length > 160) diagnostics.push({ field: "license", level: "error", code: "skill-license-length", message: "License must be 160 characters or fewer." });
  if (compatibility.length > 500) diagnostics.push({ field: "compatibility", level: "error", code: "skill-compatibility-length", message: "Compatibility must be 500 characters or fewer." });

  return { valid: diagnostics.length === 0, diagnostics };
}

function normalizeCapabilityReasons(value) {
  if (!value || typeof value !== "object" || Array.isArray(value)) return {};
  const entries = Object.entries(value).slice(0, 128);
  const reasons = {};
  for (const [keyValue, reasonValue] of entries) {
    const key = text(keyValue, 240);
    const reason = text(reasonValue, 500);
    if (key && reason) reasons[key] = reason;
  }
  return reasons;
}

function clone(value) {
  return JSON.parse(JSON.stringify(value));
}

function defaultCapabilityManifest(skillId) {
  return createDefaultCapabilityManifest(skillId);
}

function normalizeResource(resource) {
  if (!resource || typeof resource !== "object" || Array.isArray(resource)) throw new TypeError("resource is invalid");
  const path = String(resource.path || "").replace(/\\/g, "/");
  if (!SAFE_RESOURCE_PATTERN.test(path) || path.includes("//") || path.includes("/../") || path.startsWith("../") || path.endsWith("/..")) {
    throw new TypeError(`resource path is unsafe: ${path || "<empty>"}`);
  }
  const encoding = resource.encoding === "base64" ? "base64" : "utf8";
  const content = typeof resource.content === "string" ? resource.content : "";
  if (content.length > MAX_IMPORTED_FILE_BYTES * 2) throw new TypeError(`resource is too large: ${path}`);
  return {
    path,
    mediaType: text(resource.mediaType, 120) || "application/octet-stream",
    encoding,
    content,
  };
}

export function createSkillProject(input = {}, now = new Date()) {
  const skillId = validSkillName(input.skillId) ? input.skillId : "my-skill";
  const name = text(input.name, 120) || "My Skill";
  const description = text(input.description, 1024) || "Describe what this Skill helps the companion do.";
  const version = SEMVER_PATTERN.test(text(input.version, 80)) ? text(input.version, 80) : "0.1.0";
  const createdAt = nowIso(now);
  return {
    schema: SKILL_PROJECT_SCHEMA,
    revision: 1,
    createdAt,
    updatedAt: createdAt,
    skill: {
      id: skillId,
      name,
      description,
      version,
      instructions: text(input.instructions, 131072) || "Follow the user's request using only the capabilities OCP explicitly authorizes.",
      license: text(input.license, 160),
      compatibility: text(input.compatibility, 500),
      capabilityManifest: defaultCapabilityManifest(skillId),
      toolDescriptor: null,
      resources: [],
    },
    source: {
      kind: "created",
      label: "Creator Studio",
      rootName: skillId,
      snapshotSha256: "",
    },
    importReport: [],
    editor: {
      activeStep: "project",
      capabilityReasons: {},
    },
  };
}

export function normalizeSkillProject(candidate, now = new Date()) {
  if (!candidate || typeof candidate !== "object" || Array.isArray(candidate)) throw new TypeError("project.json must be an object");
  if (candidate.schema !== SKILL_PROJECT_SCHEMA) throw new TypeError("project.json schema is unsupported");
  const sourceSkill = candidate.skill;
  if (!sourceSkill || typeof sourceSkill !== "object" || Array.isArray(sourceSkill)) throw new TypeError("project skill is invalid");
  const id = text(sourceSkill.id, 64);
  if (!validSkillName(id)) throw new TypeError("skill id must match the Agent Skills portable name subset");
  const name = text(sourceSkill.name, 120);
  const description = text(sourceSkill.description, 1024);
  const version = text(sourceSkill.version, 80);
  if (!name) throw new TypeError("skill name is required");
  if (!description) throw new TypeError("skill description is required");
  if (!SEMVER_PATTERN.test(version)) throw new TypeError("skill version must be SemVer");
  const instructions = typeof sourceSkill.instructions === "string" ? sourceSkill.instructions.trim() : "";
  if (!instructions || instructions.length > 131072) throw new TypeError("skill instructions are invalid");

  const capabilityManifest = normalizeCapabilityManifest(
    sourceSkill.capabilityManifest == null ? defaultCapabilityManifest(id) : clone(sourceSkill.capabilityManifest),
    id,
  );

  const resources = Array.isArray(sourceSkill.resources) ? sourceSkill.resources.map(normalizeResource) : [];
  const project = {
    schema: SKILL_PROJECT_SCHEMA,
    revision: Number.isInteger(candidate.revision) && candidate.revision > 0 ? candidate.revision : 1,
    createdAt: typeof candidate.createdAt === "string" ? candidate.createdAt : nowIso(now),
    updatedAt: nowIso(now),
    skill: {
      id,
      name,
      description,
      version,
      instructions,
      license: text(sourceSkill.license, 160),
      compatibility: text(sourceSkill.compatibility, 500),
      capabilityManifest,
      toolDescriptor: sourceSkill.toolDescriptor == null
        ? null
        : normalizeToolDescriptor(sourceSkill.toolDescriptor, id, capabilityManifest, resources),
      resources,
    },
    source: {
      kind: ["created", "folder", "project"].includes(candidate.source?.kind) ? candidate.source.kind : "project",
      label: text(candidate.source?.label, 240) || "Creator Studio project",
      rootName: text(candidate.source?.rootName, 160) || id,
      snapshotSha256: text(candidate.source?.snapshotSha256, 64),
    },
    importReport: Array.isArray(candidate.importReport)
      ? candidate.importReport.slice(0, 128).map((item) => ({
        level: ["info", "warning"].includes(item?.level) ? item.level : "info",
        code: text(item?.code, 80),
        message: text(item?.message, 500),
      })).filter((item) => item.message)
      : [],
    editor: {
      activeStep: text(candidate.editor?.activeStep, 40) || "project",
      capabilityReasons: normalizeCapabilityReasons(candidate.editor?.capabilityReasons),
    },
  };
  const serialized = JSON.stringify(project);
  if (serialized.length > MAX_SKILL_PROJECT_CHARS) throw new TypeError("project.json exceeds the Creator Studio size limit");
  return project;
}

export function updateSkillProject(project, patch, now = new Date()) {
  const next = clone(project);
  if (patch && typeof patch === "object") {
    if (typeof patch.id === "string") {
      next.skill.id = patch.id.trim().toLowerCase();
      if (next.skill.capabilityManifest) next.skill.capabilityManifest.skillId = next.skill.id;
      if (next.skill.toolDescriptor) next.skill.toolDescriptor.skillId = next.skill.id;
      if (next.source?.kind === "created") next.source.rootName = next.skill.id;
    }
    if (typeof patch.name === "string") next.skill.name = patch.name;
    if (typeof patch.description === "string") next.skill.description = patch.description;
    if (typeof patch.version === "string") next.skill.version = patch.version;
    if (typeof patch.instructions === "string") next.skill.instructions = patch.instructions;
    if (typeof patch.license === "string") next.skill.license = patch.license;
    if (typeof patch.compatibility === "string") next.skill.compatibility = patch.compatibility;
    if (Array.isArray(patch.resources)) next.skill.resources = patch.resources.map(normalizeResource);
    if (patch.capabilityManifest && typeof patch.capabilityManifest === "object") {
      next.skill.capabilityManifest = normalizeCapabilityManifest(patch.capabilityManifest, next.skill.id);
    }
    if (patch.toolDescriptor === null) next.skill.toolDescriptor = null;
    else if (patch.toolDescriptor && typeof patch.toolDescriptor === "object") {
      next.skill.toolDescriptor = normalizeToolDescriptor(
        patch.toolDescriptor,
        next.skill.id,
        next.skill.capabilityManifest,
        next.skill.resources,
      );
    }
    if (patch.capabilityReasons && typeof patch.capabilityReasons === "object") {
      next.editor = next.editor || {};
      next.editor.capabilityReasons = normalizeCapabilityReasons(patch.capabilityReasons);
    }
  }
  next.updatedAt = nowIso(now);
  return normalizeSkillProject(next, now);
}

export async function addSkillResourceFiles(project, kind, fileList, now = new Date()) {
  if (!new Set(["references", "assets"]).has(kind)) throw new TypeError("Creator Studio only adds references/ or assets/ resources in this step");
  const files = Array.from(fileList || []);
  if (!files.length) return normalizeSkillProject(project, now);
  if (files.length > MAX_IMPORTED_FILES) throw new TypeError(`resource selection exceeds ${MAX_IMPORTED_FILES} files`);

  const current = normalizeSkillProject(project, now);
  const byPath = new Map(current.skill.resources.map((resource) => [resource.path, resource]));
  for (const file of files) {
    const name = String(file?.name || "").replace(/\\/g, "/");
    if (!name || name.includes("/")) throw new TypeError(`resource filename is unsafe: ${name || "<empty>"}`);
    const path = `${kind}/${name}`;
    const size = Number(file?.size ?? 0);
    if (!Number.isFinite(size) || size < 0 || size > MAX_IMPORTED_FILE_BYTES) throw new TypeError(`resource is too large: ${path}`);
    const bytes = new Uint8Array(await file.arrayBuffer());
    const mediaType = text(file.type, 120) || "application/octet-stream";
    const isText = looksText(path, mediaType);
    byPath.set(path, normalizeResource({
      path,
      mediaType,
      encoding: isText ? "utf8" : "base64",
      content: isText ? new TextDecoder().decode(bytes) : bytesToBase64(bytes),
    }));
  }

  const resources = [...byPath.values()].sort((left, right) => left.path.localeCompare(right.path));
  if (resources.length > MAX_IMPORTED_FILES) throw new TypeError(`Skill project exceeds ${MAX_IMPORTED_FILES} resources`);
  let totalBytes = 0;
  for (const resource of resources) {
    totalBytes += resource.encoding === "base64"
      ? Math.floor(resource.content.length * 3 / 4)
      : new TextEncoder().encode(resource.content).byteLength;
  }
  if (totalBytes > MAX_IMPORTED_RESOURCE_BYTES) throw new TypeError("Skill project resources exceed the bounded size");
  return updateSkillProject(current, { resources }, now);
}

export async function addSkillWasmModule(project, file, now = new Date()) {
  if (!file) return normalizeSkillProject(project, now);
  const name = String(file.name || "").replace(/\\/g, "/");
  if (!/^[A-Za-z0-9][A-Za-z0-9._ +()-]*\.wasm$/i.test(name) || name.includes("/")) {
    throw new TypeError("WASM module filename must be a safe .wasm filename");
  }
  const size = Number(file.size ?? 0);
  if (!Number.isFinite(size) || size <= 0 || size > MAX_IMPORTED_FILE_BYTES) throw new TypeError("WASM module exceeds the bounded file size");
  const bytes = new Uint8Array(await file.arrayBuffer());
  const current = normalizeSkillProject(project, now);
  const path = `scripts/${name}`;
  const resources = current.skill.resources.filter((resource) => resource.path !== path);
  resources.push(normalizeResource({ path, mediaType: "application/wasm", encoding: "base64", content: bytesToBase64(bytes) }));
  resources.sort((left, right) => left.path.localeCompare(right.path));
  return updateSkillProject(current, { resources }, now);
}

export function removeSkillResource(project, path, now = new Date()) {
  const target = String(path || "").replace(/\\/g, "/");
  const current = normalizeSkillProject(project, now);
  const resources = current.skill.resources.filter((resource) => resource.path !== target);
  return updateSkillProject(current, { resources }, now);
}

function yamlScalar(value) {
  return JSON.stringify(String(value));
}

export function renderSkillMarkdown(project) {
  const normalized = normalizeSkillProject(project, new Date(project.updatedAt || Date.now()));
  const frontmatter = [
    "---",
    `name: ${yamlScalar(normalized.skill.id)}`,
    `description: ${yamlScalar(normalized.skill.description)}`,
  ];
  if (normalized.skill.license) frontmatter.push(`license: ${yamlScalar(normalized.skill.license)}`);
  if (normalized.skill.compatibility) frontmatter.push(`compatibility: ${yamlScalar(normalized.skill.compatibility)}`);
  frontmatter.push("---", "", normalized.skill.instructions.trim(), "");
  return frontmatter.join("\n");
}

export function emitSkillWorkspaceFiles(project) {
  const normalized = normalizeSkillProject(project, new Date(project.updatedAt || Date.now()));
  const files = [
    { path: "project.json", content: JSON.stringify(normalized, null, 2), encoding: "utf8", mediaType: "application/json" },
    { path: "skill/SKILL.md", content: renderSkillMarkdown(normalized), encoding: "utf8", mediaType: "text/markdown" },
    { path: "skill/ocp.skill.json", content: JSON.stringify(normalized.skill.capabilityManifest, null, 2), encoding: "utf8", mediaType: "application/json" },
  ];
  if (normalized.skill.toolDescriptor) {
    files.push({ path: "skill/ocp.tool.json", content: JSON.stringify(normalized.skill.toolDescriptor, null, 2), encoding: "utf8", mediaType: "application/json" });
  }
  for (const resource of normalized.skill.resources) files.push({ ...resource, path: `skill/${resource.path}` });
  return files;
}

export function serializeSkillProject(project) {
  const normalized = normalizeSkillProject(project, new Date(project.updatedAt || Date.now()));
  const result = JSON.stringify(normalized, null, 2);
  if (result.length > MAX_SKILL_PROJECT_CHARS) throw new TypeError("project.json exceeds the Creator Studio size limit");
  return result;
}

export function parseSkillProjectJson(content) {
  if (typeof content !== "string" || content.length < 2 || content.length > MAX_SKILL_PROJECT_CHARS) throw new TypeError("project.json content is invalid");
  let parsed;
  try { parsed = JSON.parse(content); } catch { throw new TypeError("project.json is not valid JSON"); }
  return normalizeSkillProject(parsed);
}

export function saveSkillProjectAutosave(project, storage = globalThis.localStorage) {
  if (!storage) return { status: "unavailable" };
  const content = serializeSkillProject(project);
  const previous = storage.getItem(SKILL_PROJECT_AUTOSAVE_KEY);
  if (previous && previous.length <= MAX_SKILL_PROJECT_CHARS) storage.setItem(SKILL_PROJECT_RECOVERY_KEY, previous);
  storage.setItem(SKILL_PROJECT_AUTOSAVE_KEY, content);
  return { status: "saved", chars: content.length };
}

export function loadSkillProjectAutosave(storage = globalThis.localStorage) {
  if (!storage) return null;
  const active = storage.getItem(SKILL_PROJECT_AUTOSAVE_KEY);
  if (active) {
    try { return { project: parseSkillProjectJson(active), source: "autosave" }; } catch { /* try recovery */ }
  }
  const recovery = storage.getItem(SKILL_PROJECT_RECOVERY_KEY);
  if (recovery) {
    try { return { project: parseSkillProjectJson(recovery), source: "recovery" }; } catch { return null; }
  }
  return null;
}

export function loadSkillProjectRecovery(storage = globalThis.localStorage) {
  if (!storage) return null;
  const recovery = storage.getItem(SKILL_PROJECT_RECOVERY_KEY);
  if (!recovery) return null;
  try { return parseSkillProjectJson(recovery); } catch { return null; }
}

export function clearSkillProjectAutosave(storage = globalThis.localStorage) {
  if (!storage) return;
  storage.removeItem(SKILL_PROJECT_AUTOSAVE_KEY);
  storage.removeItem(SKILL_PROJECT_RECOVERY_KEY);
}

function safeFolderPath(raw) {
  const normalized = String(raw || "").replace(/\\/g, "/").replace(/^\.\//, "");
  if (!normalized || normalized.startsWith("/") || /^[A-Za-z]:\//.test(normalized) || normalized.includes("\0")) return "";
  const segments = normalized.split("/");
  if (segments.some((segment) => !segment || segment === "." || segment === "..")) return "";
  return normalized;
}

function extractFrontmatter(markdown) {
  if (typeof markdown !== "string" || !markdown.startsWith("---\n")) throw new TypeError("SKILL.md must begin with YAML frontmatter");
  const end = markdown.indexOf("\n---", 4);
  if (end < 0 || end > 16384) throw new TypeError("SKILL.md frontmatter is invalid");
  const lines = markdown.slice(4, end).split(/\r?\n/);
  const data = {};
  for (const line of lines) {
    const match = line.match(/^([A-Za-z0-9_-]+):\s*(.*)$/);
    if (!match) continue;
    let value = match[2].trim();
    if ((value.startsWith('"') && value.endsWith('"')) || (value.startsWith("'") && value.endsWith("'"))) {
      try { value = value.startsWith('"') ? JSON.parse(value) : value.slice(1, -1); } catch { value = value.slice(1, -1); }
    }
    data[match[1]] = value;
  }
  return { data, body: markdown.slice(end + 4).replace(/^\r?\n/, "").trim() };
}

function bytesToBase64(bytes) {
  let binary = "";
  for (let offset = 0; offset < bytes.length; offset += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(offset, Math.min(offset + 0x8000, bytes.length)));
  }
  return btoa(binary);
}

function looksText(path, type) {
  return type.startsWith("text/") || /\.(?:md|txt|json|ya?ml|csv|tsv|js|mjs|cjs|ts|tsx|jsx|py|ps1|sh|html|css)$/i.test(path);
}

async function sha256Hex(value) {
  if (!globalThis.crypto?.subtle) return "";
  const bytes = new TextEncoder().encode(value);
  const digest = new Uint8Array(await globalThis.crypto.subtle.digest("SHA-256", bytes));
  return [...digest].map((item) => item.toString(16).padStart(2, "0")).join("");
}

export async function importSkillFolder(fileList, now = new Date()) {
  const files = Array.from(fileList || []);
  if (!files.length) throw new TypeError("Skill folder is empty");
  if (files.length > MAX_IMPORTED_FILES) throw new TypeError(`Skill folder exceeds ${MAX_IMPORTED_FILES} files`);

  const entries = [];
  let totalBytes = 0;
  for (const file of files) {
    const rawPath = file.webkitRelativePath || file.relativePath || file.name;
    const safePath = safeFolderPath(rawPath);
    if (!safePath) throw new TypeError(`unsafe imported path: ${rawPath || "<empty>"}`);
    const size = Number(file.size ?? 0);
    if (!Number.isFinite(size) || size < 0 || size > MAX_IMPORTED_FILE_BYTES) throw new TypeError(`imported file is too large: ${safePath}`);
    totalBytes += size;
    if (totalBytes > MAX_IMPORTED_RESOURCE_BYTES) throw new TypeError("Skill folder exceeds the bounded import size");
    entries.push({ file, path: safePath, parts: safePath.split("/") });
  }

  const skillEntries = entries.filter((entry) => entry.parts.at(-1) === "SKILL.md");
  if (skillEntries.length !== 1) throw new TypeError("Skill folder must contain exactly one SKILL.md");
  const skillEntry = skillEntries[0];
  const rootParts = skillEntry.parts.slice(0, -1);
  const rootName = rootParts.at(-1) || "";
  const skillMarkdown = await skillEntry.file.text();
  const { data, body } = extractFrontmatter(skillMarkdown);
  const skillId = text(data.name, 64);
  if (!validSkillName(skillId)) throw new TypeError("imported Agent Skill name is invalid");
  if (rootName && rootName !== skillId) throw new TypeError(`imported Skill name '${skillId}' does not match folder '${rootName}'`);
  const description = text(data.description, 1024);
  if (!description) throw new TypeError("imported Skill description is required");
  if (!body) throw new TypeError("imported Skill instructions are empty");

  const project = createSkillProject({
    skillId,
    name: skillId,
    description,
    instructions: body,
    license: text(data.license, 160),
    compatibility: text(data.compatibility, 500),
  }, now);
  project.source = { kind: "folder", label: "Imported Agent Skill folder", rootName: rootName || skillId, snapshotSha256: "" };
  const report = [];
  if (data["allowed-tools"] || data.allowed_tools) report.push({ level: "warning", code: "allowed-tools-untrusted", message: "Imported allowed-tools metadata did not grant OCP capabilities." });

  const resources = [];
  const snapshotParts = [`SKILL.md\0${skillMarkdown}`];
  const prefix = rootParts.length ? `${rootParts.join("/")}/` : "";
  for (const entry of entries.sort((left, right) => left.path.localeCompare(right.path))) {
    if (entry === skillEntry) continue;
    const relative = prefix && entry.path.startsWith(prefix) ? entry.path.slice(prefix.length) : entry.path;
    const bytes = new Uint8Array(await entry.file.arrayBuffer());
    const mediaType = text(entry.file.type, 120) || "application/octet-stream";
    const isText = looksText(relative, mediaType);
    const content = isText ? new TextDecoder().decode(bytes) : bytesToBase64(bytes);
    snapshotParts.push(`${relative}\0${isText ? content : `base64:${content}`}`);

    const base = relative.split("/").at(-1)?.toLowerCase() || "";
    if (AUTHORITY_FILES.has(base)) {
      report.push({ level: "warning", code: "authority-file-ignored", message: `${relative} was not trusted or imported as OCP authority. Creator Studio regenerated deny-by-default policy instead.` });
      continue;
    }
    if (relative === "ocp.tool.json" || relative === "plugin.json" || relative === "mcp.json") {
      report.push({ level: "info", code: "runtime-metadata-deferred", message: `${relative} was not activated during folder import. Runtime bindings are reviewed in later Creator Studio steps.` });
      continue;
    }
    if (!/^(references|assets|scripts)\//.test(relative)) {
      report.push({ level: "info", code: "unrecognized-file-skipped", message: `${relative} is outside references/, assets/ or scripts/ and was skipped.` });
      continue;
    }
    resources.push(normalizeResource({ path: relative, mediaType, encoding: isText ? "utf8" : "base64", content }));
  }
  project.skill.resources = resources;
  project.importReport = report;
  project.source.snapshotSha256 = await sha256Hex(snapshotParts.sort().join("\n"));
  project.updatedAt = nowIso(now);
  return normalizeSkillProject(project, now);
}
