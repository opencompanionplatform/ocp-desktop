export const CAPABILITY_POLICY_SCHEMA = "ocp.skill/1";

export const CAPABILITY_LIMITS = Object.freeze({
  memoryMb: Object.freeze({ min: 1, max: 256, defaultValue: 64 }),
  timeoutMs: Object.freeze({ min: 1, max: 30_000, defaultValue: 5_000 }),
  maxOutputBytes: Object.freeze({ min: 1, max: 1_048_576, defaultValue: 262_144 }),
  maxConcurrency: Object.freeze({ min: 1, max: 4, defaultValue: 1 }),
  maxEventsPerSecond: Object.freeze({ min: 1, max: 60, defaultValue: 20 }),
});

export const RISK_CLASSES = Object.freeze(["low", "medium", "high", "critical"]);

const EXECUTION_BACKENDS = new Set(["prompt-only", "wasm", "privileged-worker"]);
const NETWORK_PROTOCOLS = new Set(["http", "https"]);
const FILESYSTEM_SCOPES = new Set(["plugin-data", "user-selected"]);
const ACCESS_LEVELS = new Set(["read", "read-write"]);
const BROWSER_ACCESS = new Set(["open", "automate"]);
const CAPABILITY_DOMAINS = new Set([
  "network",
  "filesystem",
  "memory",
  "clipboard",
  "browser",
  "computer",
  "process",
  "mcp",
  "credentials",
]);

function clone(value) {
  return JSON.parse(JSON.stringify(value));
}

function plainObject(value) {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function assertAllowedKeys(value, allowed, label) {
  if (!plainObject(value)) throw new TypeError(`${label} must be an object`);
  for (const key of Object.keys(value)) {
    if (!allowed.has(key)) throw new TypeError(`${label} contains unsupported field '${key}'`);
  }
}

function validSkillId(value) {
  if (typeof value !== "string" || !value || value.length > 64 || value.startsWith("-") || value.endsWith("-") || value.includes("--")) return false;
  return /^[a-z0-9-]+$/.test(value);
}

function validHost(value) {
  if (typeof value !== "string" || !value || value.length > 253) return false;
  if (/[*?/\\@\s]/.test(value) || value.startsWith(".") || value.endsWith(".")) return false;
  return /^[a-z0-9.:-]+$/.test(value);
}

function validOrigin(value) {
  if (typeof value !== "string") return false;
  const match = value.match(/^(https?):\/\/([^/?#@*\\\s]+)$/);
  if (!match) return false;
  const authority = match[2];
  if (!authority) return false;
  const colon = authority.lastIndexOf(":");
  if (colon > -1) {
    const host = authority.slice(0, colon);
    const portText = authority.slice(colon + 1);
    if (!host || host.includes(":") || !validHost(host) || !/^\d+$/.test(portText)) return false;
    const port = Number(portText);
    return Number.isInteger(port) && port > 0 && port <= 65535;
  }
  return validHost(authority);
}

function validLogicalId(value, maxLength, allowColon = false) {
  if (typeof value !== "string" || !value || value.length > maxLength || /[*?/\\\s]/.test(value)) return false;
  return allowColon ? /^[A-Za-z0-9._:-]+$/.test(value) : /^[A-Za-z0-9._-]+$/.test(value);
}

function validToolId(value) {
  if (typeof value !== "string" || !value.trim() || value.length > 128 || /[*?\\]/.test(value)) return false;
  return !Array.from(value).some((character) => character.charCodeAt(0) < 32 || character.charCodeAt(0) === 127);
}

function integerInRange(value, minimum, maximum) {
  return Number.isInteger(value) && value >= minimum && value <= maximum;
}

function normalizeLimits(source = {}) {
  assertAllowedKeys(source, new Set(Object.keys(CAPABILITY_LIMITS)), "execution limits");
  const result = {};
  for (const [key, ceiling] of Object.entries(CAPABILITY_LIMITS)) {
    const value = source[key] == null ? ceiling.defaultValue : Number(source[key]);
    if (!integerInRange(value, ceiling.min, ceiling.max)) {
      throw new TypeError(`${key} must be ${ceiling.min}..=${ceiling.max}`);
    }
    result[key] = value;
  }
  return result;
}

function normalizeNetwork(grants) {
  if (!Array.isArray(grants)) throw new TypeError("network capabilities must be an array");
  const seen = new Set();
  return grants.map((grant) => {
    assertAllowedKeys(grant, new Set(["host", "port", "protocol"]), "network grant");
    const host = String(grant.host || "").trim();
    const port = Number(grant.port);
    const protocol = String(grant.protocol || "").trim();
    if (!validHost(host) || !integerInRange(port, 1, 65535) || !NETWORK_PROTOCOLS.has(protocol)) throw new TypeError(`invalid network grant: ${protocol}://${host}:${grant.port}`);
    const key = `${protocol}:${host}:${port}`;
    if (seen.has(key)) throw new TypeError(`duplicate network grant: ${key}`);
    seen.add(key);
    return { host, port, protocol };
  });
}

function normalizeFilesystem(grants) {
  if (!Array.isArray(grants)) throw new TypeError("filesystem capabilities must be an array");
  const seen = new Set();
  return grants.map((grant) => {
    assertAllowedKeys(grant, new Set(["scope", "access"]), "filesystem grant");
    const scope = String(grant.scope || "");
    const access = String(grant.access || "");
    if (!FILESYSTEM_SCOPES.has(scope) || !ACCESS_LEVELS.has(access)) throw new TypeError("filesystem grants must use an OCP scope and exact access level");
    const key = `${scope}:${access}`;
    if (seen.has(key)) throw new TypeError(`duplicate filesystem grant: ${key}`);
    seen.add(key);
    return { scope, access };
  });
}

function normalizeMemory(grants) {
  if (!Array.isArray(grants)) throw new TypeError("memory capabilities must be an array");
  const seen = new Set();
  return grants.map((grant) => {
    assertAllowedKeys(grant, new Set(["scope", "access"]), "memory grant");
    const scope = String(grant.scope || "").trim();
    const access = String(grant.access || "");
    if (!validLogicalId(scope, 128, true) || !ACCESS_LEVELS.has(access)) throw new TypeError(`invalid memory grant: ${scope || "<empty>"}`);
    const key = `${scope}:${access}`;
    if (seen.has(key)) throw new TypeError(`duplicate memory grant: ${key}`);
    seen.add(key);
    return { scope, access };
  });
}

function normalizeClipboard(value) {
  assertAllowedKeys(value, new Set(["read", "write"]), "clipboard capabilities");
  return { read: value.read === true, write: value.write === true };
}

function normalizeBrowser(grants) {
  if (!Array.isArray(grants)) throw new TypeError("browser capabilities must be an array");
  const seen = new Set();
  return grants.map((grant) => {
    assertAllowedKeys(grant, new Set(["origin", "access"]), "browser grant");
    const origin = String(grant.origin || "").trim();
    const access = String(grant.access || "");
    if (!validOrigin(origin) || !BROWSER_ACCESS.has(access)) throw new TypeError(`invalid browser grant: ${origin || "<empty>"}`);
    const key = `${origin}:${access}`;
    if (seen.has(key)) throw new TypeError(`duplicate browser grant: ${key}`);
    seen.add(key);
    return { origin, access };
  });
}

function normalizeComputer(value) {
  assertAllowedKeys(value, new Set(["observeScreen", "controlInput"]), "computer capabilities");
  return { observeScreen: value.observeScreen === true, controlInput: value.controlInput === true };
}

function normalizeProcess(grants) {
  if (!Array.isArray(grants)) throw new TypeError("process capabilities must be an array");
  const seen = new Set();
  return grants.map((grant) => {
    assertAllowedKeys(grant, new Set(["command"]), "process grant");
    const command = String(grant.command || "").trim();
    if (!validLogicalId(command, 96, false)) throw new TypeError(`invalid process command id: ${command || "<empty>"}`);
    if (seen.has(command)) throw new TypeError(`duplicate process grant: ${command}`);
    seen.add(command);
    return { command };
  });
}

function normalizeMcp(grants) {
  if (!Array.isArray(grants)) throw new TypeError("MCP capabilities must be an array");
  const seenServers = new Set();
  return grants.map((grant) => {
    assertAllowedKeys(grant, new Set(["server", "tools"]), "MCP grant");
    const server = String(grant.server || "").trim();
    if (!validLogicalId(server, 96, false)) throw new TypeError(`invalid MCP server id: ${server || "<empty>"}`);
    if (seenServers.has(server)) throw new TypeError(`duplicate MCP server grant: ${server}`);
    seenServers.add(server);
    if (!Array.isArray(grant.tools) || grant.tools.length === 0) throw new TypeError(`MCP server '${server}' must declare at least one exact tool`);
    const seenTools = new Set();
    const tools = grant.tools.map((toolValue) => {
      const tool = String(toolValue || "").trim();
      if (!validToolId(tool)) throw new TypeError(`invalid MCP tool id: ${tool || "<empty>"}`);
      if (seenTools.has(tool)) throw new TypeError(`duplicate MCP tool grant: ${server}/${tool}`);
      seenTools.add(tool);
      return tool;
    });
    return { server, tools };
  });
}

function normalizeCredentials(grants) {
  if (!Array.isArray(grants)) throw new TypeError("credential capabilities must be an array");
  const seen = new Set();
  return grants.map((grant) => {
    assertAllowedKeys(grant, new Set(["provider"]), "credential grant");
    const provider = String(grant.provider || "").trim();
    if (!validLogicalId(provider, 96, false)) throw new TypeError(`invalid credential provider id: ${provider || "<empty>"}`);
    if (seen.has(provider)) throw new TypeError(`duplicate credential grant: ${provider}`);
    seen.add(provider);
    return { provider };
  });
}

function normalizeCapabilities(source = {}) {
  assertAllowedKeys(source, CAPABILITY_DOMAINS, "capabilities");
  const capabilities = {};
  if (source.network != null) {
    const grants = normalizeNetwork(source.network);
    if (grants.length) capabilities.network = grants;
  }
  if (source.filesystem != null) {
    const grants = normalizeFilesystem(source.filesystem);
    if (grants.length) capabilities.filesystem = grants;
  }
  if (source.memory != null) {
    const grants = normalizeMemory(source.memory);
    if (grants.length) capabilities.memory = grants;
  }
  if (source.clipboard != null) {
    const clipboard = normalizeClipboard(source.clipboard);
    if (clipboard.read || clipboard.write) capabilities.clipboard = clipboard;
  }
  if (source.browser != null) {
    const grants = normalizeBrowser(source.browser);
    if (grants.length) capabilities.browser = grants;
  }
  if (source.computer != null) {
    const computer = normalizeComputer(source.computer);
    if (computer.observeScreen || computer.controlInput) capabilities.computer = computer;
  }
  if (source.process != null) {
    const grants = normalizeProcess(source.process);
    if (grants.length) capabilities.process = grants;
  }
  if (source.mcp != null) {
    const grants = normalizeMcp(source.mcp);
    if (grants.length) capabilities.mcp = grants;
  }
  if (source.credentials != null) {
    const grants = normalizeCredentials(source.credentials);
    if (grants.length) capabilities.credentials = grants;
  }
  return capabilities;
}

export function createDefaultCapabilityManifest(skillId) {
  if (!validSkillId(skillId)) throw new TypeError("skill id is invalid for capability policy");
  return {
    schema: CAPABILITY_POLICY_SCHEMA,
    skillId,
    execution: { backend: "prompt-only" },
    capabilities: {},
    limits: Object.fromEntries(Object.entries(CAPABILITY_LIMITS).map(([key, value]) => [key, value.defaultValue])),
  };
}

export function normalizeCapabilityManifest(candidate, expectedSkillId) {
  assertAllowedKeys(candidate, new Set(["schema", "skillId", "execution", "capabilities", "limits"]), "capability manifest");
  if (candidate.schema !== CAPABILITY_POLICY_SCHEMA) throw new TypeError(`unsupported capability schema: ${candidate.schema || "<empty>"}`);
  const skillId = String(candidate.skillId || "");
  if (!validSkillId(skillId)) throw new TypeError("capability manifest skill id is invalid");
  if (skillId !== expectedSkillId) throw new TypeError(`capability manifest skill id '${skillId}' does not match '${expectedSkillId}'`);
  assertAllowedKeys(candidate.execution, new Set(["backend"]), "execution policy");
  const backend = String(candidate.execution.backend || "");
  if (!EXECUTION_BACKENDS.has(backend)) throw new TypeError(`unsupported execution backend: ${backend || "<empty>"}`);
  return {
    schema: CAPABILITY_POLICY_SCHEMA,
    skillId,
    execution: { backend },
    capabilities: normalizeCapabilities(candidate.capabilities || {}),
    limits: normalizeLimits(candidate.limits || {}),
  };
}

export function riskForCapability(entry) {
  if (!entry || typeof entry !== "object") return "low";
  switch (entry.domain) {
    case "execution": return entry.backend === "privileged-worker" ? "critical" : "low";
    case "filesystem":
      if (entry.scope === "plugin-data" && entry.access === "read") return "low";
      if (entry.scope === "plugin-data" && entry.access === "read-write") return "medium";
      if (entry.scope === "user-selected" && entry.access === "read") return "medium";
      return "high";
    case "network": return "medium";
    case "memory": return entry.access === "read" ? "medium" : "high";
    case "clipboard": return entry.access === "read" ? "medium" : "high";
    case "browser": return entry.access === "open" ? "medium" : "high";
    case "computer": return entry.access === "observe-screen" ? "high" : "critical";
    case "process": return "critical";
    case "mcp": return "high";
    case "credentials": return "high";
    default: return "low";
  }
}

export function consentForRisk(risk) {
  if (risk === "low") return { mode: "none", label: "No runtime consent prompt expected" };
  if (risk === "medium") return { mode: "user-choice", label: "Runtime consent: Allow once or Allow session" };
  return { mode: "every-action", label: "Runtime consent: Allow once for every action" };
}

export function capabilityEntries(candidate) {
  const manifest = normalizeCapabilityManifest(candidate, candidate?.skillId);
  const entries = [{
    key: `execution:${manifest.execution.backend}`,
    domain: "execution",
    title: "Execution",
    summary: manifest.execution.backend,
    backend: manifest.execution.backend,
  }];
  const capabilities = manifest.capabilities;
  for (const grant of capabilities.network || []) entries.push({ key: `network:${grant.protocol}:${grant.host}:${grant.port}`, domain: "network", title: "Network", summary: `${grant.protocol}://${grant.host}:${grant.port}`, ...grant });
  for (const grant of capabilities.filesystem || []) entries.push({ key: `filesystem:${grant.scope}:${grant.access}`, domain: "filesystem", title: "Files", summary: `${grant.scope} · ${grant.access}`, ...grant });
  for (const grant of capabilities.memory || []) entries.push({ key: `memory:${grant.scope}:${grant.access}`, domain: "memory", title: "Memory", summary: `${grant.scope} · ${grant.access}`, ...grant });
  if (capabilities.clipboard?.read) entries.push({ key: "clipboard:read", domain: "clipboard", title: "Clipboard", summary: "read", access: "read" });
  if (capabilities.clipboard?.write) entries.push({ key: "clipboard:write", domain: "clipboard", title: "Clipboard", summary: "write", access: "write" });
  for (const grant of capabilities.browser || []) entries.push({ key: `browser:${grant.origin}:${grant.access}`, domain: "browser", title: "Browser", summary: `${grant.origin} · ${grant.access}`, ...grant });
  if (capabilities.computer?.observeScreen) entries.push({ key: "computer:observe-screen", domain: "computer", title: "Computer", summary: "observe screen", access: "observe-screen" });
  if (capabilities.computer?.controlInput) entries.push({ key: "computer:control-input", domain: "computer", title: "Computer", summary: "control input", access: "control-input" });
  for (const grant of capabilities.process || []) entries.push({ key: `process:${grant.command}`, domain: "process", title: "Process", summary: grant.command, ...grant });
  for (const grant of capabilities.mcp || []) {
    for (const tool of grant.tools) entries.push({ key: `mcp:${grant.server}:${tool}`, domain: "mcp", title: "MCP", summary: `${grant.server} / ${tool}`, server: grant.server, tool });
  }
  for (const grant of capabilities.credentials || []) entries.push({ key: `credentials:${grant.provider}`, domain: "credentials", title: "Credentials", summary: grant.provider, ...grant });
  return entries.map((entry) => {
    const risk = riskForCapability(entry);
    return { ...entry, risk, consent: consentForRisk(risk) };
  });
}

export function highestCapabilityRisk(candidate) {
  const entries = capabilityEntries(candidate);
  return entries.reduce((highest, entry) => RISK_CLASSES.indexOf(entry.risk) > RISK_CLASSES.indexOf(highest) ? entry.risk : highest, "low");
}

export function requiresPrivilegedReview(candidate) {
  const manifest = normalizeCapabilityManifest(candidate, candidate?.skillId);
  return manifest.execution.backend === "privileged-worker" || ["high", "critical"].includes(highestCapabilityRisk(manifest));
}

export function validateCapabilityManifest(candidate, expectedSkillId = candidate?.skillId) {
  try {
    const manifest = normalizeCapabilityManifest(candidate, expectedSkillId);
    return {
      valid: true,
      diagnostics: [],
      manifest,
      highestRisk: highestCapabilityRisk(manifest),
      privilegedReview: requiresPrivilegedReview(manifest),
    };
  } catch (error) {
    return {
      valid: false,
      diagnostics: [{ level: "error", message: error instanceof Error ? error.message : "Invalid capability policy" }],
      manifest: null,
      highestRisk: "critical",
      privilegedReview: true,
    };
  }
}

export function addCapabilityGrant(candidate, domain, grant) {
  const manifest = normalizeCapabilityManifest(candidate, candidate?.skillId);
  const capabilities = clone(manifest.capabilities);
  switch (domain) {
    case "network": capabilities.network = [...(capabilities.network || []), grant]; break;
    case "filesystem": capabilities.filesystem = [...(capabilities.filesystem || []), grant]; break;
    case "memory": capabilities.memory = [...(capabilities.memory || []), grant]; break;
    case "browser": capabilities.browser = [...(capabilities.browser || []), grant]; break;
    case "process": capabilities.process = [...(capabilities.process || []), grant]; break;
    case "credentials": capabilities.credentials = [...(capabilities.credentials || []), grant]; break;
    case "mcp": {
      const server = String(grant?.server || "").trim();
      const tool = String(grant?.tool || "").trim();
      const existing = (capabilities.mcp || []).find((item) => item.server === server);
      if (existing) existing.tools = [...existing.tools, tool];
      else capabilities.mcp = [...(capabilities.mcp || []), { server, tools: [tool] }];
      break;
    }
    default: throw new TypeError(`unsupported capability domain: ${domain}`);
  }
  return normalizeCapabilityManifest({ ...manifest, capabilities }, manifest.skillId);
}

export function setBooleanCapability(candidate, domain, field, enabled) {
  const manifest = normalizeCapabilityManifest(candidate, candidate?.skillId);
  const capabilities = clone(manifest.capabilities);
  if (domain === "clipboard" && new Set(["read", "write"]).has(field)) {
    capabilities.clipboard = { read: capabilities.clipboard?.read === true, write: capabilities.clipboard?.write === true, [field]: enabled === true };
  } else if (domain === "computer" && new Set(["observeScreen", "controlInput"]).has(field)) {
    capabilities.computer = { observeScreen: capabilities.computer?.observeScreen === true, controlInput: capabilities.computer?.controlInput === true, [field]: enabled === true };
  } else {
    throw new TypeError(`unsupported boolean capability: ${domain}.${field}`);
  }
  return normalizeCapabilityManifest({ ...manifest, capabilities }, manifest.skillId);
}

export function removeCapabilityEntry(candidate, entryKey) {
  const manifest = normalizeCapabilityManifest(candidate, candidate?.skillId);
  const capabilities = clone(manifest.capabilities);
  const target = capabilityEntries(manifest).find((entry) => entry.key === entryKey);
  if (!target || target.domain === "execution") return manifest;
  switch (target.domain) {
    case "network": capabilities.network = (capabilities.network || []).filter((grant) => !(grant.protocol === target.protocol && grant.host === target.host && grant.port === target.port)); break;
    case "filesystem": capabilities.filesystem = (capabilities.filesystem || []).filter((grant) => !(grant.scope === target.scope && grant.access === target.access)); break;
    case "memory": capabilities.memory = (capabilities.memory || []).filter((grant) => !(grant.scope === target.scope && grant.access === target.access)); break;
    case "clipboard": capabilities.clipboard = { read: capabilities.clipboard?.read === true, write: capabilities.clipboard?.write === true, [target.access]: false }; break;
    case "browser": capabilities.browser = (capabilities.browser || []).filter((grant) => !(grant.origin === target.origin && grant.access === target.access)); break;
    case "computer": capabilities.computer = { observeScreen: capabilities.computer?.observeScreen === true, controlInput: capabilities.computer?.controlInput === true, [target.access === "observe-screen" ? "observeScreen" : "controlInput"]: false }; break;
    case "process": capabilities.process = (capabilities.process || []).filter((grant) => grant.command !== target.command); break;
    case "mcp": {
      capabilities.mcp = (capabilities.mcp || []).map((grant) => grant.server === target.server ? { ...grant, tools: grant.tools.filter((tool) => tool !== target.tool) } : grant).filter((grant) => grant.tools.length > 0);
      break;
    }
    case "credentials": capabilities.credentials = (capabilities.credentials || []).filter((grant) => grant.provider !== target.provider); break;
    default: break;
  }
  return normalizeCapabilityManifest({ ...manifest, capabilities }, manifest.skillId);
}

export function updateExecutionLimits(candidate, patch) {
  const manifest = normalizeCapabilityManifest(candidate, candidate?.skillId);
  return normalizeCapabilityManifest({ ...manifest, limits: { ...manifest.limits, ...patch } }, manifest.skillId);
}
