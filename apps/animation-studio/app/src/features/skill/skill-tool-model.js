export const SKILL_TOOL_SCHEMA_V2 = "ocp.skill-tool/2";
export const MAX_TOOL_DESCRIPTION_BYTES = 2048;
export const MAX_TOOL_SCHEMA_BYTES = 32768;

const TOOL_NAME_PATTERN = /^[A-Za-z0-9_-]{1,64}$/;
const LOGICAL_ID_PATTERN = /^[A-Za-z0-9._-]{1,96}$/;
const EXPORT_PATTERN = /^[A-Za-z_][A-Za-z0-9_.-]{0,127}$/;
const WASM_MODULE_PATTERN = /^scripts\/[A-Za-z0-9][A-Za-z0-9._ +()-]*\.wasm$/i;

function clone(value) {
  return JSON.parse(JSON.stringify(value));
}

function exactKeys(value, allowed, label) {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new TypeError(`${label} must be an object`);
  for (const key of Object.keys(value)) if (!allowed.includes(key)) throw new TypeError(`${label} contains unsupported field '${key}'`);
}

function utf8Bytes(value) {
  return new TextEncoder().encode(value).byteLength;
}

function validateInputSchema(value) {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new TypeError("inputSchema must be a JSON object");
  const encoded = JSON.stringify(value);
  if (utf8Bytes(encoded) > MAX_TOOL_SCHEMA_BYTES) throw new TypeError("inputSchema exceeds the 32768-byte limit");
  return clone(value);
}

export function createDefaultToolDescriptor(skillId) {
  return {
    schema: SKILL_TOOL_SCHEMA_V2,
    skillId,
    toolName: `ocp_${skillId.replace(/-/g, "_")}`.slice(0, 64),
    description: "Describe the reviewed tool exposed by this Skill.",
    inputSchema: { type: "object", additionalProperties: false, properties: {} },
    binding: { kind: "prompt" },
  };
}

/** @param {Array<{path:string, encoding:string, mediaType?:string, content?:string}>} resources */
export function normalizeToolDescriptor(value, skillId, capabilityManifest, resources) {
  exactKeys(value, ["schema", "skillId", "toolName", "description", "inputSchema", "binding"], "ocp.tool.json");
  if (value.schema !== SKILL_TOOL_SCHEMA_V2) throw new TypeError(`tool schema must be ${SKILL_TOOL_SCHEMA_V2}`);
  if (value.skillId !== skillId) throw new TypeError("tool skillId does not match the Skill project");
  if (!TOOL_NAME_PATTERN.test(value.toolName || "")) throw new TypeError("toolName must contain only ASCII letters, digits, '_' or '-' and be at most 64 characters");
  const description = typeof value.description === "string" ? value.description.trim() : "";
  if (!description || utf8Bytes(description) > MAX_TOOL_DESCRIPTION_BYTES) throw new TypeError("tool description is required and must be 2048 UTF-8 bytes or fewer");
  const inputSchema = validateInputSchema(value.inputSchema);
  const binding = normalizeToolBinding(value.binding, capabilityManifest, resources);
  return {
    schema: SKILL_TOOL_SCHEMA_V2,
    skillId,
    toolName: value.toolName,
    description,
    inputSchema,
    binding,
  };
}

/** @param {Array<{path:string, encoding:string, mediaType?:string, content?:string}>} resources */
export function normalizeToolBinding(binding, capabilityManifest, resources) {
  if (!binding || typeof binding !== "object" || Array.isArray(binding)) throw new TypeError("tool binding must be an object");
  const backend = capabilityManifest?.execution?.backend || "prompt-only";
  if (binding.kind === "prompt") {
    exactKeys(binding, ["kind"], "prompt binding");
    if (backend !== "prompt-only") throw new TypeError("prompt binding requires execution.backend=prompt-only");
    return { kind: "prompt" };
  }
  if (binding.kind === "wasm") {
    exactKeys(binding, ["kind", "module", "export"], "WASM binding");
    if (backend !== "wasm") throw new TypeError("WASM binding requires execution.backend=wasm");
    const module = String(binding.module || "");
    const exportName = String(binding.export || "");
    if (!WASM_MODULE_PATTERN.test(module) || module.includes("..")) throw new TypeError("WASM module must be an exact scripts/*.wasm project resource");
    if (!EXPORT_PATTERN.test(exportName)) throw new TypeError("WASM export name is invalid");
    const resourceList = /** @type {any[]} */ (resources);
    if (!resourceList.some((/** @type {any} */ resource) => resource.path === module && resource.encoding === "base64")) throw new TypeError(`WASM module resource is missing: ${module}`);
    return { kind: "wasm", module, export: exportName };
  }
  if (binding.kind === "mcp") {
    exactKeys(binding, ["kind", "server", "tool"], "MCP binding");
    if (backend !== "prompt-only") throw new TypeError("MCP binding requires execution.backend=prompt-only");
    const server = String(binding.server || "");
    const tool = String(binding.tool || "");
    if (!LOGICAL_ID_PATTERN.test(server)) throw new TypeError("MCP server must be an exact logical server id");
    if (!tool.trim() || tool.length > 128 || /[*?\\]/.test(tool)) throw new TypeError("MCP tool must be one exact tool name without wildcards");
    const declared = (capabilityManifest?.capabilities?.mcp || []).some((grant) => grant.server === server && grant.tools?.includes(tool));
    if (!declared) throw new TypeError(`MCP binding ${server}/${tool} is outside the declared capability policy`);
    return { kind: "mcp", server, tool };
  }
  throw new TypeError(`unsupported tool binding kind: ${binding.kind || "<empty>"}`);
}

export function parseInputSchemaText(text) {
  let value;
  try { value = JSON.parse(text); } catch (error) { throw new TypeError(`inputSchema JSON is invalid: ${error.message}`); }
  return validateInputSchema(value);
}

export function toolBindingReadiness(descriptor, capabilityManifest, resources = []) {
  try {
    const normalized = normalizeToolDescriptor(descriptor, descriptor?.skillId || "", capabilityManifest, resources);
    const kind = normalized.binding.kind;
    return {
      valid: true,
      kind,
      runtime: kind === "wasm" ? "Lazy external Skill worker" : kind === "mcp" ? "Exact MCP broker binding" : "Host prompt workflow",
      authorization: kind === "mcp" ? "Exact MCP capability + per-action consent" : "Execution permit through Capability Broker",
    };
  } catch (error) {
    return { valid: false, error: error instanceof Error ? error.message : "Invalid tool binding" };
  }
}
