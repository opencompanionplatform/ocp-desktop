import assert from "node:assert/strict";
import test from "node:test";

import {
  createDefaultToolDescriptor,
  normalizeToolDescriptor,
  parseInputSchemaText,
  toolBindingReadiness,
} from "../src/features/skill/skill-tool-model.js";
import { createDefaultCapabilityManifest } from "../src/features/skill/skill-capability-model.js";

test("7.5 reviewed tool defaults to instruction-safe prompt binding", () => {
  const capability = createDefaultCapabilityManifest("hello-skill");
  const tool = normalizeToolDescriptor(createDefaultToolDescriptor("hello-skill"), "hello-skill", capability, []);
  assert.equal(tool.schema, "ocp.skill-tool/2");
  assert.deepEqual(tool.binding, { kind: "prompt" });
  assert.equal(toolBindingReadiness(tool, capability, []).valid, true);
});

test("7.5 generic WASM binding requires exact bounded project module and wasm backend", () => {
  const capability = createDefaultCapabilityManifest("wasm-skill");
  capability.execution.backend = "wasm";
  const resources = [{ path: "scripts/tool.wasm", encoding: "base64", mediaType: "application/wasm", content: "AGFzbQ==" }];
  const tool = {
    ...createDefaultToolDescriptor("wasm-skill"),
    binding: { kind: "wasm", module: "scripts/tool.wasm", export: "ocp_tool_call" },
  };
  const normalized = normalizeToolDescriptor(tool, "wasm-skill", capability, resources);
  assert.equal(normalized.binding.kind, "wasm");
  assert.throws(() => normalizeToolDescriptor({ ...tool, binding: { ...tool.binding, module: "../escape.wasm" } }, "wasm-skill", capability, resources), /scripts\/\*\.wasm/);
  assert.throws(() => normalizeToolDescriptor(tool, "wasm-skill", createDefaultCapabilityManifest("wasm-skill"), resources), /backend=wasm/);
});

test("7.5 MCP binding must stay inside exact declared capability ceiling", () => {
  const capability = createDefaultCapabilityManifest("mcp-skill");
  capability.capabilities = { mcp: [{ server: "serena", tools: ["find_symbol"] }] };
  const tool = {
    ...createDefaultToolDescriptor("mcp-skill"),
    binding: { kind: "mcp", server: "serena", tool: "find_symbol" },
  };
  assert.equal(normalizeToolDescriptor(tool, "mcp-skill", capability, []).binding.tool, "find_symbol");
  assert.throws(() => normalizeToolDescriptor({ ...tool, binding: { kind: "mcp", server: "serena", tool: "replace_symbol_body" } }, "mcp-skill", capability, []), /outside the declared capability policy/);
  assert.throws(() => normalizeToolDescriptor({ ...tool, binding: { kind: "mcp", server: "serena", tool: "*" } }, "mcp-skill", capability, []), /without wildcards/);
});

test("7.5 tool descriptor remains strict and input schema is a bounded JSON object", () => {
  const capability = createDefaultCapabilityManifest("strict-tool");
  const tool = createDefaultToolDescriptor("strict-tool");
  assert.deepEqual(parseInputSchemaText('{"type":"object","properties":{"value":{"type":"string"}}}').type, "object");
  assert.throws(() => parseInputSchemaText("[]"), /JSON object/);
  assert.throws(() => normalizeToolDescriptor({ ...tool, autoApprove: true }, "strict-tool", capability, []), /unsupported field 'autoApprove'/);
  assert.throws(() => normalizeToolDescriptor({ ...tool, toolName: "bad tool" }, "strict-tool", capability, []), /toolName/);
  assert.throws(() => normalizeToolDescriptor({ ...tool, description: "ก".repeat(700) }, "strict-tool", capability, []), /2048 UTF-8 bytes/);
  assert.throws(() => parseInputSchemaText(JSON.stringify({ type: "object", description: "ก".repeat(11000) })), /32768-byte limit/);
});
