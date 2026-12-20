import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const files = [
  "src/components/StudioModeNav.jsx",
  "src/features/skill/SkillStudio.jsx",
  "src/features/skill/SkillToolEditor.jsx",
  "src/features/skill/SkillCapabilityEditor.jsx",
  "src/features/skill/SkillRuntimeTestPanel.jsx",
  "src/features/skill/SkillPackageBuildPanel.jsx",
].map((relative) => readFileSync(new URL(`../${relative}`, import.meta.url), "utf8"));
const source = files.join("\n");

const selectors = [
  "studio-mode-skill",
  "skill-studio",
  "skill-new",
  "skill-id",
  "skill-name",
  "skill-version",
  "skill-description",
  "skill-license",
  "skill-instructions",
  "skill-add-tool",
  "skill-tool-name",
  "skill-tool-description",
  "skill-tool-schema",
  "skill-capability-filesystem-add",
  "skill-test-arguments",
  "skill-test-run",
  "skill-test-transcript",
  "skill-build-sign",
  "skill-install-local",
  "skill-publish-cloud",
  "skill-signed-sha256",
  "skill-signing-key-id",
  "skill-cloud-status",
];

test("PHASE7-7.10 keeps stable Creator Studio UI selectors for the production E2E path", () => {
  for (const selector of selectors) {
    assert.match(source, new RegExp(`(?:data-testid|testId)=(?:\\{[^}]*\\})?[\"'\\x60][^\"'\\x60]*${selector.replace(/[.*+?^${}()|[\\]\\]/g, "\\$&")}`));
  }
  assert.match(source, /data-testid=\{`skill-binding-\$\{kind\}`\}/);
});

test("PHASE7-7.10 selectors remain presentation-only and do not add authority hooks", () => {
  assert.doesNotMatch(source, /data-testid=.*(?:capabilityGrant|privateKey|signingKey|shellCommand|rawIpc)/i);
});
