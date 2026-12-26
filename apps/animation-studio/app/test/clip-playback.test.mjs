import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { frameSampleTime, reuseClimbUpSource, detachClipVideo, suppressAppearLead } from "../src/features/character/clip-playback.js";
import { inferAnimationName } from "../src/features/character/catalog.js";

test("numbered Bible filenames map by semantic name, not sequence", () => {
  const names = ["idle","appear","disappear","angry","happy","Sad","surprised","speak","think","wake","sleep","sit","jump","fall","land","climb_up","climb_down","hang","walk_left","walk_right","Wave","climb_top","drag_hold"];
  names.forEach((name,index)=>assert.equal(inferAnimationName(`${index+1} ${name}.mp4`),name.toLowerCase()));
  assert.equal(inferAnimationName("15 climb_up.mp4"),"climb_up");
  assert.equal(inferAnimationName("16 climb_up.mp4"),"climb_up");
  assert.equal(inferAnimationName("16 climb_up_left.mp4"),"climb_up_left");
  assert.equal(inferAnimationName("999 unrelated.mp4"),null);
  assert.equal(inferAnimationName("walk_right.mp4"),"walk_right");
});

test("Only an isolated full-character Appear lead flash is suppressed", () => {
  assert.equal(suppressAppearLead("appear",[.14,.001,.002,.14]),true);
  assert.equal(suppressAppearLead("appear",[.002,.003,.004,.14]),false);
  assert.equal(suppressAppearLead("appear",[.14,.13,.12,.14]),false);
  assert.equal(suppressAppearLead("disappear",[.14,.001,.002,.14]),false);
  assert.equal(suppressAppearLead("appear",[.14,.001,.002,.001]),false);
});

test("reverse samples exactly the forward frames in opposite order", () => {
  for (const count of [1, 3, 32, 48, 64]) {
    const forward = Array.from({ length: count }, (_, i) => frameSampleTime(i, count, 4));
    const backward = Array.from({ length: count }, (_, i) => frameSampleTime(i, count, 4, true));
    assert.deepEqual(backward, [...forward].reverse());
  }
});

test("reverse sampling clamps indices and never seeks past the clip", () => {
  assert.equal(frameSampleTime(-3, 48, 4, true), 3.999);
  assert.equal(frameSampleTime(900, 48, 4, true), 0);
  assert.equal(frameSampleTime(0, 1, 0.25, true), 0);
});

test("reuse produces a fresh reversed down clip without mutating up or target", () => {
  const source = { name: "climb_up", sourceFile: {}, sourceUrl: "blob:up", sourceDuration: 8,
    sourceWidth: 1280, sourceHeight: 720, duration: 4, targetFps: 12, targetFrames: 48,
    clean: { scale: 0.8, offsetY: 2 }, frames: ["a","b"], sheet: { sheetUrl: "blob:sheet" } };
  const target = { name: "climb_down", frames: ["old"], sheet: {}, audio: { mode: "source" }, status: "ready" };
  const next = reuseClimbUpSource(source, target, "blob:down");
  assert.equal(next.name, "climb_down");
  assert.equal(next.sourceFile, source.sourceFile);
  assert.equal(next.sourceUrl, "blob:down");
  assert.equal(next.reversePlayback, true);
  assert.equal(next.targetFrames, 48);
  assert.equal(next.loop, true);
  assert.deepEqual(next.frames, []);
  assert.equal(next.sheet, null);
  assert.equal(next.sourcePlacement, null);
  assert.equal(next.audio.mode, "none");
  assert.equal(next.audio.reviewed, true);
  assert.deepEqual(next.clean, source.clean);
  assert.notEqual(next.clean, source.clean);
  assert.deepEqual(source.frames, ["a","b"]);
  assert.deepEqual(target.frames, ["old"]);
  assert.equal(next.status, "imported");
});

test("missing source is rejected; separately attached SFX is preserved", () => {
  assert.throws(() => reuseClimbUpSource({}, {}, "blob:down"), /Import Climb Up/);
  const ext = { mode: "external", externalFile: {}, externalUrl: "blob:sfx" };
  const next = reuseClimbUpSource({ sourceFile: {}, clean: {} }, { audio: ext }, "blob:down");
  assert.deepEqual(next.audio, ext);
  assert.notEqual(next.audio, ext);
});

test("remove video detaches only that slot, resets derived state, and retains independent SFX", () => {
  const file = { name: "climb_up.mp4" };
  const source = { sourceFile: file, sourceUrl: "blob:one", frames: ["a"], sheet: { sheetUrl: "blob:sheet" }, reversePlayback: true,
    sourceDuration: 4, sourceWidth: 1280, sourceHeight: 720, duration: 4, targetFps: 12, targetFrames: 48,
    clean: { scale: 0.8, keyColorMode: "manual", keyColor: "#0000ff" }, sourceKeyColor: "#0000ff", subjectFit: {}, status: "ready",
    audio: { mode: "external", externalFile: { name: "effect.ogg" }, reviewed: true } };
  const result = detachClipVideo(source);
  assert.equal(result.sourceFile, null);
  assert.equal(result.sourceUrl, "");
  assert.equal(result.reversePlayback, false);
  assert.equal(result.sheet, null);
  assert.deepEqual(result.frames, []);
  assert.equal(result.status, "missing");
  assert.equal(result.targetFps, 12);
  assert.equal(result.clean.scale, 0.8);
  assert.deepEqual(result.audio, source.audio);
  assert.equal(source.sourceFile, file);
  assert.equal(source.frames.length, 1);
  const videoAudio = detachClipVideo({ ...source, audio: { mode: "source", reviewed: true } });
  assert.equal(videoAudio.audio.mode, "none");
  assert.equal(videoAudio.audio.reviewed, false);
});
test("Studio connects reverse order to sampling, cleanup preview, snapshot and UI", () => {
  const src = readFileSync(new URL("../src/main.jsx", import.meta.url), "utf8");
  assert.match(src, /clipFrameTime\(clip,index,targetFrames,video.duration\)/);
  assert.match(src, /clipFrameTime\(clip,safeFrameIndex,targetFrames,video.duration\)/);
  assert.match(src, /loopSampleTime\(index,count,window,clip.reversePlayback\)/);
  assert.match(src, /reversePlayback: clip.reversePlayback === true/);
  assert.match(src, /reversePlayback: saved.reversePlayback === true/);
  assert.match(src, /onReuseClimbUp=\{reuseClimbUpForDown\}/);
  assert.match(src, /Reverse frame order \(video only\)/);
  assert.match(src, /field === "reversePlayback"/);
});
