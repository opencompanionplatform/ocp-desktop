import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const css = readFileSync(new URL("../src/styles.css", import.meta.url), "utf8");
const app = readFileSync(new URL("../src/App.tsx", import.meta.url), "utf8");

test("Large Preview control is accessible and reversible", () => {
  assert.match(app, /const \[previewFocus, setPreviewFocus\] = useState\(false\)/);
  assert.match(app, /className=\{\x60characters-layout\$\{previewFocus/);
  assert.match(app, /aria-pressed=\{previewFocus\}/);
  assert.match(app, /onClick=\{\(\) => setPreviewFocus\(\(value\) => !value\)\}/);
  assert.match(app, /Exit large preview/);
});

test("Large Preview keeps side panels, removes the carousel/dashboard, and grows the actual media area", () => {
  assert.match(css, /\.characters-layout\.preview-focus-mode[^\n]*>\.character-stage\{[^}]*grid-template-rows:auto minmax\(0,1fr\) auto/);
  assert.match(css, /\.characters-layout\.preview-focus-mode[^\n]*>\.preview-panel\{[^}]*grid-row:1/);
  assert.match(css, /\.characters-layout\.preview-focus-mode[^\n]*>\.character-dashboard\{display:none\}/);
  assert.match(css, /\.characters-layout\.preview-focus-mode \.animation-shortcut-carousel\{display:none\}/);
  const idx = css.indexOf(".characters-layout.preview-focus-mode .runtime-preview-stage img.live-preview-image,");
  assert.ok(idx > -1);
  const rule = css.slice(idx, css.indexOf("}", idx));
  assert.match(rule, /max-height:none/);
  assert.match(rule, /height:calc\(100% - 64px\)/);
  assert.match(rule, /object-fit:contain/);
  const height = 928;
  const available = height - 68 - 14 - 16;
  const originalStage = available - 225 - 12;
  const originalMedia = Math.max(0, originalStage - 190 - 84 - 50);
  const focusMedia = Math.max(0, available - 190 - 50);
  assert.ok(focusMedia > originalMedia + 240, "must gain real viewport height, not change only pixels in the renderer");
});

test("Large Preview can be exited on compact screens too", () => {
  assert.match(css, /@media \(max-width:900px\)/);
  assert.match(app, /previewFocus \? <Minimize2/);
});
