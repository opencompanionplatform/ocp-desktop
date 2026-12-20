import assert from "node:assert/strict";
import { test } from "node:test";
import JSZip from "jszip";

import { createSkillProject, updateSkillProject } from "../src/features/skill/skill-project-model.js";
import { buildUnsignedSkillPackage, sha256Hex } from "../src/features/skill/skill-package-model.js";

const identity = { publisherId: "creator.example", keyId: "ed25519:creator-example", publicKeyHex: "11".repeat(32) };

function validProject() {
  return updateSkillProject(createSkillProject(new Date("2026-10-02T00:00:00Z")), {
    id: "demo-skill",
    name: "Demo Skill",
    version: "1.2.3",
    description: "Deterministic local build fixture.",
    instructions: "Return a concise local test result.",
    license: "Apache-2.0",
  }, new Date("2026-10-02T00:00:01Z"));
}

test("7.7 unsigned Skill candidate is byte deterministic and package-shaped", async () => {
  const first = await buildUnsignedSkillPackage(validProject(), identity);
  const second = await buildUnsignedSkillPackage(validProject(), identity);
  assert.deepEqual(first.bytes, second.bytes);
  assert.equal(first.packageId, "skill.demo-skill");
  assert.equal(first.fileName, "skill.demo-skill-1.2.3.ocp");
  assert.equal(first.unsignedSha256, await sha256Hex(first.bytes));

  const zip = await JSZip.loadAsync(first.bytes);
  const manifest = JSON.parse(await zip.file("manifest.json").async("text"));
  assert.equal(manifest.type, "skill");
  assert.equal(manifest.entry, "assets/skill/SKILL.md");
  assert.equal(manifest.publisher.id, identity.publisherId);
  assert.equal(manifest.publisher.keyId, identity.keyId);
  assert.ok(zip.file("assets/skill/ocp.skill.json"));
  assert.ok(zip.file("assets/SECURITY_REPORT.json"));
  assert.ok(zip.file("assets/STORE_METADATA.json"));
});

test("7.7 local build requires a Desktop signing identity", async () => {
  await assert.rejects(() => buildUnsignedSkillPackage(validProject(), null), /signing identity/i);
});
