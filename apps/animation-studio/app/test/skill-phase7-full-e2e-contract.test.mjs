import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const harness = readFileSync(new URL("../../../../tools/staging/studio_skill_phase7_e2e.cjs", import.meta.url), "utf8");

const requiredUiSelectors = [
  "studio-mode-skill",
  "skill-new",
  "skill-id",
  "skill-name",
  "skill-add-tool",
  "skill-capability-filesystem-add",
  "skill-test-run",
  "skill-build-sign",
  "skill-publish-cloud",
  "skill-signed-sha256",
];

test("PHASE7-7.10 E2E creates and validates the Skill through Creator Studio UI controls", () => {
  for (const selector of requiredUiSelectors) assert.match(harness, new RegExp(selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")));
  assert.match(harness, /window\.ocpShell\.openAnimationStudio\(\)/);
  assert.match(harness, /window\.ocpStudio\?\.getEnvironment/);
  assert.match(harness, /Test in OCP=PASS/);
  assert.match(harness, /Build\+Sign=PASS/);
});

test("PHASE7-7.10 E2E uses production Cloud, C8 and one-time Store handoff boundaries", () => {
  assert.match(harness, /\/v1\/moderation\/submissions\/\$\{submissionId\}\/publish/);
  assert.match(harness, /\/v1\/catalog\/assets\?type=skill/);
  assert.match(harness, /\/v1\/downloads\/handoff/);
  assert.match(harness, /\/v1\/downloads\/redeem/);
  assert.match(harness, /expected 403 for consumed grant/);
  assert.match(harness, /downloadedSha256 !== signedSha256/);
});

test("PHASE7-7.10 E2E installs with the native verifier and invokes through production SkillRuntime", () => {
  assert.match(harness, /phase7_skill_store_install/);
  assert.match(harness, /phase7_character_skill_invoke/);
  assert.match(harness, /verifiedStoreManaged/);
  assert.match(harness, /permitIssued/);
  assert.match(harness, /permitConsumed/);
  assert.match(harness, /untrustedResultObserved/);
});

test("PHASE7-7.10 E2E contains no SQL, backfill or manual package patch shortcut", () => {
  assert.doesNotMatch(harness, /\b(?:insert|update|delete)\s+(?:into\s+)?(?:public\.)?[a-z_]+/i);
  assert.doesNotMatch(harness, /backfill|psql|supabase\s+db|exec(?:ute)?\s+sql/i);
  assert.doesNotMatch(harness, /adm-zip|jszip|zip\.file|ocp\.skill\.json.*writeFile/i);
});

