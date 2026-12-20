import assert from "node:assert/strict";
import test from "node:test";

import { createDefaultToolDescriptor } from "../src/features/skill/skill-tool-model.js";
import {
  addSkillWasmModule,
  createSkillProject,
  updateSkillProject,
} from "../src/features/skill/skill-project-model.js";
import {
  buildSkillRuntimeTestInput,
  runSkillStaticPreflight,
} from "../src/features/skill/skill-preflight-model.js";

function mockFile(name, bytes, type = "application/wasm") {
  const buffer = Buffer.isBuffer(bytes) ? bytes : Buffer.from(bytes);
  return {
    name,
    size: buffer.length,
    type,
    async arrayBuffer() { return buffer.buffer.slice(buffer.byteOffset, buffer.byteOffset + buffer.byteLength); },
  };
}

test("7.6 static preflight validates metadata, paths, policy, provenance, license readiness and Store review", () => {
  const project = createSkillProject({ skillId: "preflight-skill", name: "Preflight Skill", version: "1.2.3" });
  const result = runSkillStaticPreflight(project);
  assert.equal(result.valid, true);
  assert.equal(result.checks.some((item) => item.id === "metadata" && item.status === "pass"), true);
  assert.equal(result.checks.some((item) => item.id === "paths" && item.status === "pass"), true);
  assert.equal(result.checks.some((item) => item.id === "capability" && item.status === "pass"), true);
  assert.equal(result.checks.some((item) => item.id === "license" && item.status === "warning"), true);
  assert.equal(result.files.some((file) => file.path === "skill/SKILL.md"), true);
  assert.equal(result.files.some((file) => file.path === "skill/ocp.skill.json"), true);
});

test("7.6 imported source without immutable snapshot blocks local Runtime test", () => {
  const project = createSkillProject({ skillId: "imported-skill", version: "1.0.0" });
  project.source = { ...project.source, kind: "folder", snapshotSha256: "" };
  const result = runSkillStaticPreflight(project);
  assert.equal(result.valid, false);
  assert.equal(result.checks.find((item) => item.id === "provenance")?.status, "error");
  assert.throws(() => buildSkillRuntimeTestInput(project, "{}"), /Static preflight must pass/);
});

test("7.6 Runtime test draft stages exact reviewed WASM files and host-enforced timeout", async () => {
  let project = createSkillProject({ skillId: "runtime-wasm", version: "1.0.0", license: "MIT" });
  project = await addSkillWasmModule(project, mockFile("tool.wasm", Buffer.from([0, 97, 115, 109, 1, 0, 0, 0])));
  const capabilityManifest = structuredClone(project.skill.capabilityManifest);
  capabilityManifest.execution.backend = "wasm";
  capabilityManifest.limits.timeoutMs = 7_500;
  const toolDescriptor = {
    ...createDefaultToolDescriptor("runtime-wasm"),
    toolName: "runtime_wasm_tool",
    binding: { kind: "wasm", module: "scripts/tool.wasm", export: "ocp_tool_call" },
  };
  project = updateSkillProject(project, { capabilityManifest, toolDescriptor });

  const draft = buildSkillRuntimeTestInput(project, '{"value":7}');
  assert.equal(draft.start.skillId, "runtime-wasm");
  assert.equal(draft.start.timeoutMs, 7_500);
  assert.equal(draft.start.files.some((file) => file.path === "skill/scripts/tool.wasm" && file.encoding === "base64"), true);
  assert.deepEqual(draft.invocation, { toolName: "runtime_wasm_tool", argumentsJson: '{"value":7}' });
});

test("7.6 Runtime test arguments must be a JSON object and never become capability authority", () => {
  const project = createSkillProject({ skillId: "args-skill", version: "1.0.0" });
  assert.throws(() => buildSkillRuntimeTestInput(project, "[]"), /one JSON object/);
  assert.throws(() => buildSkillRuntimeTestInput(project, "{"), /Test arguments JSON is invalid/);
  const draft = buildSkillRuntimeTestInput(project, '{"autoApprove":true}');
  assert.equal(draft.invocation, null);
  assert.equal(JSON.parse(draft.start.files.find((file) => file.path === "skill/ocp.skill.json").content).autoApprove, undefined);
});
