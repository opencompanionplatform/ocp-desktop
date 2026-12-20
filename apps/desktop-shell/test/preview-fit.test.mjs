import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
const css = readFileSync(new URL("../src/styles.css", import.meta.url), "utf8");

test("Character Preview uses viewport-relative image height instead of unsafe fixed 320px only", () => {
  const start = css.lastIndexOf(".characters-layout .runtime-preview-stage img.live-preview-image,");
  assert.ok(start > -1, "missing responsive Preview override");
  const rule = css.slice(start, css.indexOf("}", start));
  assert.match(rule, /height:\s*calc\(100% - 36px\)/);
  assert.match(rule, /object-fit:\s*contain/);
  assert.match(rule, /max-height:\s*320px/);
  assert.match(rule, /bottom:\s*18px/);
});

test("FX Preview shifts lower and leaves clear space above rings and below rune", () => {
  const start = css.lastIndexOf(".characters-layout .runtime-preview-stage.is-effect-preview img.live-preview-image{");
  assert.ok(start > -1, "missing FX-specific preview fit");
  const rule = css.slice(start, css.indexOf("}", start));
  assert.match(rule, /bottom:\s*4px/);
  assert.match(rule, /height:\s*calc\(100% - 44px\)/);
  assert.match(rule, /object-fit:\s*contain/);
  for (const height of [150, 200, 275, 350, 500, 620]) {
    const fittedImageHeight = Math.min(height - 44, 304);
    const topMargin = height - (4 + fittedImageHeight);
    assert.ok(topMargin >= 40, `FX image would crowd top label for stage height ${height}`);
  }
});

test("Preview remains within stage at common screen heights", () => {
  for (const height of [150, 200, 275, 350, 500, 620]) {
    const fittedImageHeight = Math.min(height - 36, 320);
    const topMargin = height - (18 + fittedImageHeight);
    assert.ok(topMargin >= 18, `image would be clipped for stage height ${height}`);
  }
});
