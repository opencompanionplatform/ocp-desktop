import { requiresPrivilegedReview, validateCapabilityManifest } from "./skill-capability-model.js";
import { emitSkillWorkspaceFiles, validateSkillEditorDraft } from "./skill-project-model.js";
import { normalizeToolDescriptor } from "./skill-tool-model.js";

const SHA256_PATTERN = /^[0-9a-f]{64}$/i;
const SEMVER_PATTERN = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;

function check(id, label, status, message, blocking = status === "error") {
  return { id, label, status, message, blocking };
}

/** @param {any[]} files */
function safeWorkspaceFiles(files) {
  const seen = new Set();
  for (const file of files) {
    if (!file?.path || typeof file.path !== "string" || file.path.includes("\\") || file.path.includes("..") || file.path.startsWith("/")) {
      throw new TypeError(`unsafe workspace path: ${file?.path || "<empty>"}`);
    }
    if (seen.has(file.path)) throw new TypeError(`duplicate workspace path: ${file.path}`);
    seen.add(file.path);
    if (!new Set(["utf8", "base64"]).has(file.encoding)) throw new TypeError(`unsupported workspace encoding: ${file.path}`);
  }
  if (!seen.has("skill/SKILL.md") || !seen.has("skill/ocp.skill.json")) throw new TypeError("portable workspace is missing required Skill files");
  return files;
}

export function runSkillStaticPreflight(project) {
  const checks = /** @type {Array<{id:string,label:string,status:string,message:string,blocking:boolean}>} */ ([]);
  const draft = {
    id: project?.skill?.id || "",
    name: project?.skill?.name || "",
    version: project?.skill?.version || "",
    description: project?.skill?.description || "",
    instructions: project?.skill?.instructions || "",
    license: project?.skill?.license || "",
    compatibility: project?.skill?.compatibility || "",
  };
  const editor = validateSkillEditorDraft(draft);
  checks.push(editor.valid
    ? check("metadata", "Agent Skills metadata", "pass", "Skill identity, description, version and instruction metadata are valid.")
    : check("metadata", "Agent Skills metadata", "error", editor.diagnostics.map((item) => item.message).join(" · ")));

  let files = /** @type {any[]} */ ([]);
  try {
    files = safeWorkspaceFiles(emitSkillWorkspaceFiles(project));
    checks.push(check("paths", "Safe paths / workspace", "pass", `${files.length} normalized files; traversal and duplicate paths are blocked.`));
  } catch (error) {
    checks.push(check("paths", "Safe paths / workspace", "error", error instanceof Error ? error.message : "Workspace paths are invalid."));
  }

  const capability = validateCapabilityManifest(project?.skill?.capabilityManifest, project?.skill?.id);
  checks.push(capability.valid
    ? check("capability", "Capability policy", "pass", `Exact policy valid; highest risk ${capability.highestRisk}; host ceilings enforced.`)
    : check("capability", "Capability policy", "error", capability.diagnostics.map((item) => item.message).join(" · ")));

  const descriptor = project?.skill?.toolDescriptor ?? null;
  if (!descriptor) {
    checks.push(check("tool", "Reviewed tool binding", "pass", "Instruction-only Skill; Runtime test will validate metadata without exposing an executable tool."));
  } else {
    try {
      normalizeToolDescriptor(descriptor, project.skill.id, project.skill.capabilityManifest, project.skill.resources || []);
      const suffix = descriptor.binding?.kind === "mcp"
        ? " Exact MCP authority is rechecked by Runtime; configured host MCP execution may still be unavailable in the local test host."
        : " Runtime will independently revalidate the same binding.";
      checks.push(check("tool", "Reviewed tool binding", descriptor.binding?.kind === "mcp" ? "warning" : "pass", `ocp.skill-tool/2 ${descriptor.binding?.kind || "unknown"} binding is consistent with the capability manifest.${suffix}`, false));
    } catch (error) {
      checks.push(check("tool", "Reviewed tool binding", "error", error instanceof Error ? error.message : "Tool binding is invalid."));
    }
  }

  const source = project?.source || {};
  if (source.kind === "folder") {
    checks.push(SHA256_PATTERN.test(source.snapshotSha256 || "")
      ? check("provenance", "Provenance readiness", "pass", "Imported source snapshot is pinned by SHA-256.")
      : check("provenance", "Provenance readiness", "error", "Imported source is missing its immutable SHA-256 snapshot."));
  } else {
    checks.push(check("provenance", "Provenance readiness", "pass", "Creator-owned/local project provenance is identifiable; signed provenance is finalized in build/sign phase."));
  }

  const license = String(project?.skill?.license || "").trim();
  checks.push(license
    ? check("license", "License readiness", "pass", `Declared license: ${license}. Store certification will still verify rights evidence.`)
    : check("license", "License readiness", "warning", "No license is declared. Local Runtime testing is allowed, but Store submission is not ready.", false));

  const identityValid = Boolean(project?.skill?.id) && SEMVER_PATTERN.test(String(project?.skill?.version || ""));
  checks.push(identityValid
    ? check("identity", "Package identity / version", "pass", `${project.skill.id} @ ${project.skill.version} is internally consistent.`)
    : check("identity", "Package identity / version", "error", "Skill identity or semantic version is invalid."));

  const privileged = capability.valid ? requiresPrivilegedReview(capability.manifest) : true;
  checks.push(check(
    "store-review",
    "Store review requirement",
    privileged ? "warning" : "pass",
    privileged ? "High/Critical capability policy requires privileged Store review." : "Standard Store review path applies.",
    false,
  ));

  return {
    valid: !checks.some((item) => item.blocking),
    checks,
    files,
    privilegedReview: privileged,
  };
}

export function buildSkillRuntimeTestInput(project, argumentsText = "{}") {
  const preflight = runSkillStaticPreflight(project);
  if (!preflight.valid) throw new TypeError("Static preflight must pass before Test in OCP.");
  let args;
  try {
    args = JSON.parse(argumentsText || "{}");
  } catch (error) {
    throw new TypeError(`Test arguments JSON is invalid: ${error instanceof Error ? error.message : "parse error"}`);
  }
  if (!args || typeof args !== "object" || Array.isArray(args)) throw new TypeError("Test arguments must be one JSON object.");
  const descriptor = project?.skill?.toolDescriptor ?? null;
  return {
    start: {
      skillId: project.skill.id,
      files: preflight.files
        .filter((file) => file.path.startsWith("skill/"))
        .map((file) => ({ path: file.path, encoding: file.encoding, content: file.content })),
      timeoutMs: Math.max(250, Math.min(30_000, Number(project.skill.capabilityManifest?.limits?.timeoutMs || 5_000))),
    },
    invocation: descriptor
      ? { toolName: descriptor.toolName, argumentsJson: JSON.stringify(args) }
      : null,
  };
}
