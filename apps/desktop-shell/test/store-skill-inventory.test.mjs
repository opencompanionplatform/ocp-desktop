import assert from "node:assert/strict";
import test from "node:test";
import { selectInstalledStoreSkills } from "../src/contracts/store-skill-inventory.ts";

test("Store Skills dashboard handles no installed Skills and preserves Character isolation", () => {
  const empty = selectInstalledStoreSkills([{ packageId: "character.bible", version: "1.0.0" }], "", 0);
  assert.equal(empty.total, 0);
  assert.equal(empty.pages, 1);
  assert.deepEqual(empty.items, []);
});

test("Store Skills inventory shows 1 installed Skill without phantom pages", () => {
  const single = selectInstalledStoreSkills([{ packageId: "skill.thai-english-translator", version: "1.0.0" }], "", 0);
  assert.equal(single.total, 1);
  assert.equal(single.pages, 1);
  assert.deepEqual(single.items.map((item) => item.packageId), ["skill.thai-english-translator"]);
});

test("Store Skills remains page-bounded and searchable with 250 installed Skills", () => {
  const many = Array.from({ length: 250 }, (_, i) => ({
    packageId: `skill.qa-${String(i).padStart(3, "0")}`, version: "1.0.0",
  }));
  const first = selectInstalledStoreSkills(many, "", 0);
  assert.equal(first.total, 250);
  assert.equal(first.pages, 32);
  assert.equal(first.items.length, 8);
  const last = selectInstalledStoreSkills(many, "", 900);
  assert.equal(last.page, 31);
  assert.equal(last.items.length, 2);
  const filtered = selectInstalledStoreSkills(many, " QA-14 ", 0);
  assert.equal(filtered.total, 10);
  assert.equal(filtered.items.length, 8);
  assert.equal(selectInstalledStoreSkills(many, "unmatched", 9).items.length, 0);
});

test("Malformed page and excessive page size remain bounded", () => {
  const many = Array.from({ length: 500 }, (_, i) => ({packageId: `skill.${i}`, version: "1.0.0"}));
  assert.equal(selectInstalledStoreSkills(many, "", Number.NaN).page, 0);
  assert.equal(selectInstalledStoreSkills(many, "", 0, 100000).items.length, 100);
});
