import assert from "node:assert/strict";
import test from "node:test";

import {
  CAPABILITY_LIMITS,
  addCapabilityGrant,
  capabilityEntries,
  createDefaultCapabilityManifest,
  highestCapabilityRisk,
  normalizeCapabilityManifest,
  removeCapabilityEntry,
  requiresPrivilegedReview,
  setBooleanCapability,
  updateExecutionLimits,
  validateCapabilityManifest,
} from "../src/features/skill/skill-capability-model.js";

test("7.4 capability policy defaults mirror Phase 6 host ceilings", () => {
  const manifest = createDefaultCapabilityManifest("creator-skill");
  assert.equal(manifest.schema, "ocp.skill/1");
  assert.equal(manifest.execution.backend, "prompt-only");
  assert.deepEqual(manifest.capabilities, {});
  assert.deepEqual(manifest.limits, {
    memoryMb: 64,
    timeoutMs: 5000,
    maxOutputBytes: 262144,
    maxConcurrency: 1,
    maxEventsPerSecond: 20,
  });
  assert.equal(CAPABILITY_LIMITS.memoryMb.max, 256);
  assert.equal(CAPABILITY_LIMITS.timeoutMs.max, 30000);
  assert.equal(CAPABILITY_LIMITS.maxOutputBytes.max, 1048576);
  assert.equal(CAPABILITY_LIMITS.maxConcurrency.max, 4);
  assert.equal(CAPABILITY_LIMITS.maxEventsPerSecond.max, 60);
});

test("7.4 capability editor covers every Phase 6 capability domain with exact grants", () => {
  let manifest = createDefaultCapabilityManifest("all-domains");
  manifest = addCapabilityGrant(manifest, "network", { host: "api.example.com", port: 443, protocol: "https" });
  manifest = addCapabilityGrant(manifest, "filesystem", { scope: "user-selected", access: "read" });
  manifest = addCapabilityGrant(manifest, "memory", { scope: "companion:current", access: "read-write" });
  manifest = setBooleanCapability(manifest, "clipboard", "read", true);
  manifest = addCapabilityGrant(manifest, "browser", { origin: "https://example.com", access: "automate" });
  manifest = setBooleanCapability(manifest, "computer", "observeScreen", true);
  manifest = addCapabilityGrant(manifest, "process", { command: "git.status" });
  manifest = addCapabilityGrant(manifest, "mcp", { server: "serena", tool: "find_symbol" });
  manifest = addCapabilityGrant(manifest, "credentials", { provider: "github" });

  const domains = new Set(capabilityEntries(manifest).map((entry) => entry.domain));
  assert.deepEqual(domains, new Set(["execution", "network", "filesystem", "memory", "clipboard", "browser", "computer", "process", "mcp", "credentials"]));
  assert.equal(validateCapabilityManifest(manifest).valid, true);
  assert.equal(highestCapabilityRisk(manifest), "critical");
  assert.equal(requiresPrivilegedReview(manifest), true);
});

test("7.4 risk and consent are policy-derived and not creator-selected", () => {
  let manifest = createDefaultCapabilityManifest("risk-skill");
  manifest = addCapabilityGrant(manifest, "filesystem", { scope: "plugin-data", access: "read" });
  manifest = addCapabilityGrant(manifest, "network", { host: "api.example.com", port: 443, protocol: "https" });
  manifest = addCapabilityGrant(manifest, "mcp", { server: "serena", tool: "find_symbol" });
  manifest = setBooleanCapability(manifest, "computer", "controlInput", true);

  const byDomain = new Map(capabilityEntries(manifest).map((entry) => [entry.key, entry]));
  assert.equal([...byDomain.values()].find((entry) => entry.domain === "filesystem").risk, "low");
  assert.equal([...byDomain.values()].find((entry) => entry.domain === "network").consent.mode, "user-choice");
  assert.equal([...byDomain.values()].find((entry) => entry.domain === "mcp").consent.mode, "every-action");
  assert.equal([...byDomain.values()].find((entry) => entry.key === "computer:control-input").risk, "critical");
});

test("7.4 exact-value validation rejects wildcard authority and duplicate grants", () => {
  const manifest = createDefaultCapabilityManifest("strict-skill");
  assert.throws(() => addCapabilityGrant(manifest, "network", { host: "*.example.com", port: 443, protocol: "https" }), /invalid network grant/);
  assert.throws(() => addCapabilityGrant(manifest, "browser", { origin: "https:\/\/example.com\/path", access: "open" }), /invalid browser grant/);
  assert.throws(() => addCapabilityGrant(manifest, "mcp", { server: "serena", tool: "*" }), /invalid MCP tool/);

  const once = addCapabilityGrant(manifest, "process", { command: "git.status" });
  assert.throws(() => addCapabilityGrant(once, "process", { command: "git.status" }), /duplicate process grant/);
});

test("7.4 execution limits cannot exceed the Phase 6 host ceiling", () => {
  const manifest = createDefaultCapabilityManifest("limit-skill");
  const bounded = updateExecutionLimits(manifest, {
    memoryMb: 256,
    timeoutMs: 30000,
    maxOutputBytes: 1048576,
    maxConcurrency: 4,
    maxEventsPerSecond: 60,
  });
  assert.equal(bounded.limits.memoryMb, 256);
  assert.throws(() => updateExecutionLimits(manifest, { memoryMb: 257 }), /memoryMb must be 1\.\.=256/);
  assert.throws(() => updateExecutionLimits(manifest, { maxConcurrency: 5 }), /maxConcurrency must be 1\.\.=4/);
});

test("7.4 capability removal preserves unrelated exact grants", () => {
  let manifest = createDefaultCapabilityManifest("remove-skill");
  manifest = addCapabilityGrant(manifest, "mcp", { server: "serena", tool: "find_symbol" });
  manifest = addCapabilityGrant(manifest, "mcp", { server: "serena", tool: "get_symbols_overview" });
  manifest = addCapabilityGrant(manifest, "credentials", { provider: "github" });

  const target = capabilityEntries(manifest).find((entry) => entry.domain === "mcp" && entry.tool === "find_symbol");
  const removed = removeCapabilityEntry(manifest, target.key);
  assert.deepEqual(removed.capabilities.mcp, [{ server: "serena", tools: ["get_symbols_overview"] }]);
  assert.deepEqual(removed.capabilities.credentials, [{ provider: "github" }]);
});

test("7.4 capability manifest rejects unsupported fields like autoApprove", () => {
  const manifest = createDefaultCapabilityManifest("unknown-field");
  assert.throws(() => normalizeCapabilityManifest({ ...manifest, autoApprove: true }, "unknown-field"), /unsupported field 'autoApprove'/);
});
