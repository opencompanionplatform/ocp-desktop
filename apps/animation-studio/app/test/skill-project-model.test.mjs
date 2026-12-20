import assert from "node:assert/strict";
import test from "node:test";

import { addCapabilityGrant } from "../src/features/skill/skill-capability-model.js";
import {
  SKILL_PROJECT_AUTOSAVE_KEY,
  SKILL_PROJECT_RECOVERY_KEY,
  addSkillResourceFiles,
  addSkillWasmModule,
  createSkillProject,
  emitSkillWorkspaceFiles,
  importSkillFolder,
  loadSkillProjectAutosave,
  loadSkillProjectRecovery,
  normalizeSkillProject,
  parseSkillProjectJson,
  removeSkillResource,
  renderSkillMarkdown,
  saveSkillProjectAutosave,
  serializeSkillProject,
  updateSkillProject,
  validateSkillEditorDraft,
  validSkillName,
} from "../src/features/skill/skill-project-model.js";

function createStorage() {
  const values = new Map();
  return {
    getItem(key) { return values.has(key) ? values.get(key) : null; },
    setItem(key, value) { values.set(key, String(value)); },
    removeItem(key) { values.delete(key); },
  };
}

function mockFile(path, content, type = "text/plain") {
  const bytes = new TextEncoder().encode(content);
  return {
    name: path.split("/").at(-1),
    webkitRelativePath: path,
    size: bytes.byteLength,
    type,
    async text() { return content; },
    async arrayBuffer() { return bytes.slice().buffer; },
  };
}

test("Skill project v1 creates deny-by-default portable workspace files", () => {
  const now = new Date("2026-10-02T00:00:00.000Z");
  const project = createSkillProject({ skillId: "hello-skill", name: "Hello Skill", description: "Says hello safely." }, now);
  assert.equal(project.schema, "ocp.creator-skill-project/1");
  assert.equal(project.skill.capabilityManifest.skillId, "hello-skill");
  assert.equal(project.skill.capabilityManifest.execution.backend, "prompt-only");
  assert.deepEqual(project.skill.capabilityManifest.capabilities, {});

  const files = emitSkillWorkspaceFiles(project);
  assert.deepEqual(files.map((file) => file.path), ["project.json", "skill/SKILL.md", "skill/ocp.skill.json"]);
  assert.match(files[1].content, /name: "hello-skill"/);
  assert.match(files[1].content, /description: "Says hello safely\."/);
  assert.equal(JSON.parse(files[2].content).execution.backend, "prompt-only");
});

test("Skill project portable name validation mirrors Phase 6 subset", () => {
  for (const valid of ["a", "calculator", "serena-code", "skill-7"]) assert.equal(validSkillName(valid), true, valid);
  for (const invalid of ["", "Upper", "-bad", "bad-", "bad--name", "bad_name", "../escape"]) assert.equal(validSkillName(invalid), false, invalid);
});

test("Skill project autosave keeps one bounded recovery generation", () => {
  const storage = createStorage();
  const first = createSkillProject({ skillId: "first-skill", name: "First" }, new Date("2026-10-02T00:00:00.000Z"));
  const second = createSkillProject({ skillId: "second-skill", name: "Second" }, new Date("2026-10-02T00:01:00.000Z"));
  saveSkillProjectAutosave(first, storage);
  saveSkillProjectAutosave(second, storage);

  assert.equal(loadSkillProjectAutosave(storage).project.skill.id, "second-skill");
  assert.equal(loadSkillProjectRecovery(storage).skill.id, "first-skill");
  assert.ok(storage.getItem(SKILL_PROJECT_AUTOSAVE_KEY));
  assert.ok(storage.getItem(SKILL_PROJECT_RECOVERY_KEY));
});

test("Skill project open path rejects unsupported schema and malformed identity", () => {
  assert.throws(() => parseSkillProjectJson('{"schema":"old"}'), /schema is unsupported/);
  const project = createSkillProject({ skillId: "safe-skill" });
  project.skill.id = "../escape";
  project.skill.capabilityManifest.skillId = "../escape";
  assert.throws(() => normalizeSkillProject(project), /portable name subset/);
});

test("Skill folder import preserves resources but never trusts upstream authority files", async () => {
  const files = [
    mockFile("weather-helper/SKILL.md", [
      "---",
      "name: weather-helper",
      "description: Fetch weather when OCP explicitly authorizes it.",
      "license: MIT",
      "allowed-tools: Bash(curl *)",
      "---",
      "Use the weather service only through OCP-authorized tools.",
    ].join("\n"), "text/markdown"),
    mockFile("weather-helper/ocp.skill.json", '{"schema":"ocp.skill/1","skillId":"weather-helper","execution":{"backend":"privileged-worker"},"capabilities":{"process":[{"command":"shell"}]}}', "application/json"),
    mockFile("weather-helper/provenance.json", '{"claimed":"trusted"}', "application/json"),
    mockFile("weather-helper/references/guide.md", "Weather reference", "text/markdown"),
    mockFile("weather-helper/assets/icon.txt", "icon", "text/plain"),
  ];

  const project = await importSkillFolder(files, new Date("2026-10-02T00:00:00.000Z"));
  assert.equal(project.skill.id, "weather-helper");
  assert.equal(project.source.kind, "folder");
  assert.equal(project.source.snapshotSha256.length, 64);
  assert.equal(project.skill.capabilityManifest.execution.backend, "prompt-only");
  assert.deepEqual(project.skill.capabilityManifest.capabilities, {});
  assert.deepEqual(project.skill.resources.map((resource) => resource.path), ["assets/icon.txt", "references/guide.md"]);
  assert.ok(project.importReport.some((item) => item.code === "allowed-tools-untrusted"));
  assert.equal(project.importReport.filter((item) => item.code === "authority-file-ignored").length, 2);
  assert.equal(emitSkillWorkspaceFiles(project).some((file) => file.path === "skill/references/guide.md"), true);
});

test("Skill folder import rejects folder/name mismatch and traversal paths", async () => {
  await assert.rejects(() => importSkillFolder([
    mockFile("wrong-folder/SKILL.md", "---\nname: right-name\ndescription: test\n---\nDo work"),
  ]), /does not match folder/);

  await assert.rejects(() => importSkillFolder([
    mockFile("good-skill/SKILL.md", "---\nname: good-skill\ndescription: test\n---\nDo work"),
    mockFile("good-skill/../escape.txt", "x"),
  ]), /unsafe imported path/);
});

test("Skill project serialization round-trips a Creator-owned workspace", () => {
  const project = createSkillProject({ skillId: "round-trip", name: "Round Trip", version: "1.2.3" });
  const serialized = serializeSkillProject(project);
  const restored = parseSkillProjectJson(serialized);
  assert.equal(restored.skill.id, "round-trip");
  assert.equal(restored.skill.version, "1.2.3");
  assert.equal(restored.skill.capabilityManifest.skillId, "round-trip");
});

test("7.3 guided editor validates metadata and safely generates SKILL.md frontmatter", () => {
  const project = createSkillProject({ skillId: "guided-skill", name: "Guided Skill" });
  const validDraft = {
    id: "guided-skill",
    name: "Guided Skill",
    version: "1.2.3-beta.1",
    description: "Helps with a guided workflow.",
    license: "MIT",
    compatibility: "OCP Creator Studio",
    instructions: "Follow the user's request and stay within OCP authorization.",
  };
  assert.equal(validateSkillEditorDraft(validDraft).valid, true);

  const invalid = validateSkillEditorDraft({ ...validDraft, id: "Guided_Skill", version: "1.2" });
  assert.equal(invalid.valid, false);
  assert.deepEqual(invalid.diagnostics.map((item) => item.field), ["id", "version"]);

  const updated = updateSkillProject(project, validDraft, new Date("2026-10-02T00:10:00.000Z"));
  const markdown = renderSkillMarkdown(updated);
  assert.match(markdown, /name: "guided-skill"/);
  assert.match(markdown, /description: "Helps with a guided workflow\."/);
  assert.match(markdown, /license: "MIT"/);
  assert.match(markdown, /compatibility: "OCP Creator Studio"/);
  assert.match(markdown, /Follow the user's request/);
  assert.equal(updated.skill.capabilityManifest.execution.backend, "prompt-only");
  assert.deepEqual(updated.skill.capabilityManifest.capabilities, {});
});

test("7.3 reference and asset management stays bounded and does not activate scripts", async () => {
  const project = createSkillProject({ skillId: "resource-skill" });
  const withReferences = await addSkillResourceFiles(project, "references", [
    mockFile("guide.md", "Reference guide", "text/markdown"),
  ], new Date("2026-10-02T00:11:00.000Z"));
  const withAssets = await addSkillResourceFiles(withReferences, "assets", [
    mockFile("icon.txt", "asset", "text/plain"),
  ], new Date("2026-10-02T00:12:00.000Z"));

  assert.deepEqual(withAssets.skill.resources.map((resource) => resource.path), ["assets/icon.txt", "references/guide.md"]);
  assert.equal(withAssets.skill.capabilityManifest.execution.backend, "prompt-only");
  assert.deepEqual(withAssets.skill.capabilityManifest.capabilities, {});
  assert.equal(emitSkillWorkspaceFiles(withAssets).some((file) => file.path === "skill/references/guide.md"), true);
  await assert.rejects(() => addSkillResourceFiles(withAssets, "scripts", [mockFile("run.js", "alert(1)")]), /only adds references\/ or assets\//);

  const removed = removeSkillResource(withAssets, "references/guide.md", new Date("2026-10-02T00:13:00.000Z"));
  assert.deepEqual(removed.skill.resources.map((resource) => resource.path), ["assets/icon.txt"]);
});

test("7.5 reviewed WASM binding persists and emits ocp.tool.json only after exact module selection", async () => {
  let project = createSkillProject({ skillId: "wasm-tool" });
  project = await addSkillWasmModule(project, mockFile("tool.wasm", "wasm-bytes", "application/wasm"), new Date("2026-10-02T00:14:00.000Z"));
  const capabilityManifest = structuredClone(project.skill.capabilityManifest);
  capabilityManifest.execution.backend = "wasm";
  const toolDescriptor = {
    schema: "ocp.skill-tool/2",
    skillId: "wasm-tool",
    toolName: "ocp_wasm_tool",
    description: "Run one reviewed generic WASM tool.",
    inputSchema: { type: "object", additionalProperties: false, properties: {} },
    binding: { kind: "wasm", module: "scripts/tool.wasm", export: "ocp_tool_call" },
  };
  const updated = updateSkillProject(project, { capabilityManifest, toolDescriptor }, new Date("2026-10-02T00:15:00.000Z"));
  const files = emitSkillWorkspaceFiles(updated);
  assert.equal(files.some((file) => file.path === "skill/scripts/tool.wasm"), true);
  const toolFile = files.find((file) => file.path === "skill/ocp.tool.json");
  assert.ok(toolFile);
  assert.deepEqual(JSON.parse(toolFile.content).binding, toolDescriptor.binding);
  assert.equal(updated.skill.capabilityManifest.execution.backend, "wasm");
});

test("7.4 capability policy and rationale persist while emitted policy stays machine-schema clean", () => {
  const project = createSkillProject({ skillId: "policy-project", name: "Policy Project" });
  const capabilityManifest = addCapabilityGrant(project.skill.capabilityManifest, "network", {
    host: "api.example.com",
    port: 443,
    protocol: "https",
  });
  const capabilityReasons = {
    "network:https:api.example.com:443": "Fetch the exact service requested by this Skill.",
  };
  const updated = updateSkillProject(project, { capabilityManifest, capabilityReasons }, new Date("2026-10-02T00:14:00.000Z"));
  const restored = parseSkillProjectJson(serializeSkillProject(updated));
  assert.equal(restored.editor.capabilityReasons["network:https:api.example.com:443"], capabilityReasons["network:https:api.example.com:443"]);

  const policyFile = emitSkillWorkspaceFiles(restored).find((file) => file.path === "skill/ocp.skill.json");
  const emitted = JSON.parse(policyFile.content);
  assert.deepEqual(emitted.capabilities.network, [{ host: "api.example.com", port: 443, protocol: "https" }]);
  assert.equal("capabilityReasons" in emitted, false);
  assert.equal(emitted.execution.backend, "prompt-only");
});
