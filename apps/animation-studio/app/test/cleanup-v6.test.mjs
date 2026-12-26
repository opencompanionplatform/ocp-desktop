import test from "node:test";
import assert from "node:assert/strict";
import { autoSolidBackgroundMatte, estimateEdgeBackgroundKey, isClassicGreenKey, isClassicBlueKey, isSampledKeySpill } from "../src/features/character/cleanup-v6.js";

function makeImage(width, height, fill = [213, 213, 213, 255]) {
  const data = new Uint8ClampedArray(width * height * 4);
  for (let pixel = 0; pixel < width * height; pixel += 1) data.set(fill, pixel * 4);
  return { width, height, data };
}

function setPixel(image, x, y, rgba) {
  image.data.set(rgba, (y * image.width + x) * 4);
}

function getPixel(image, x, y) {
  const index = (y * image.width + x) * 4;
  return Array.from(image.data.slice(index, index + 4));
}

const GRAY = { red: 213, green: 213, blue: 213 };
const PRESET = {
  presetName: "normal",
  preserveGlow: false,
  keyColor: GRAY,
  chromaSensitivity: 60,
  keyTolerance: 55,
  interiorCut: 100,
};

test("Cleanup V6 estimates dominant neutral background from image edges", () => {
  const image = makeImage(12, 12);
  for (let y = 4; y < 8; y += 1) {
    for (let x = 4; x < 8; x += 1) setPixel(image, x, y, [20, 15, 12, 255]);
  }
  const key = estimateEdgeBackgroundKey(image.data, image.width, image.height);
  assert.ok(key);
  assert.ok(Math.abs(key.red - 213) < 1);
  assert.ok(Math.abs(key.green - 213) < 1);
  assert.ok(Math.abs(key.blue - 213) < 1);
  assert.ok(key.confidence > 0.8);
  assert.equal(isClassicGreenKey(key), false);
});

test("Cleanup V6 removes flat gray background while preserving opaque black subject", () => {
  const image = makeImage(9, 9);
  for (let y = 3; y <= 5; y += 1) {
    for (let x = 3; x <= 5; x += 1) setPixel(image, x, y, [10, 8, 7, 255]);
  }
  autoSolidBackgroundMatte(image, PRESET);
  assert.equal(getPixel(image, 0, 0)[3], 0);
  assert.equal(getPixel(image, 4, 4)[3], 255);
});

test("Cleanup V6 reconstructs semi-transparent black hair over gray", () => {
  const image = makeImage(9, 9);
  // 50% black over RGB 213 gray ~= 106.5 per channel.
  setPixel(image, 2, 4, [106, 106, 106, 255]);
  setPixel(image, 3, 4, [20, 18, 18, 255]);
  autoSolidBackgroundMatte(image, PRESET);
  const edge = getPixel(image, 2, 4);
  assert.ok(edge[3] > 80 && edge[3] < 190, `expected partial alpha, got ${edge[3]}`);
  assert.ok(edge[0] < 40 && edge[1] < 40 && edge[2] < 40, `expected recovered dark hair, got ${edge}`);
  assert.equal(getPixel(image, 3, 4)[3], 255);
});

test("Cleanup V6 floods a large connected solid background beyond the edge-refine radius", () => {
  const image = makeImage(80, 60);
  for (let y = 20; y < 40; y += 1) {
    for (let x = 30; x < 50; x += 1) setPixel(image, x, y, [15, 12, 10, 255]);
  }
  autoSolidBackgroundMatte(image, PRESET);
  assert.equal(getPixel(image, 20, 30)[3], 0, "background far from canvas edge should still be removed");
  assert.equal(getPixel(image, 40, 30)[3], 255, "opaque center subject should remain");
});

test("Cleanup V6 recognizes classic green key separately", () => {
  assert.equal(isClassicGreenKey({ red: 20, green: 237, blue: 28 }), true);
  assert.equal(isClassicGreenKey({ red: 213, green: 213, blue: 213 }), false);
  assert.equal(isClassicGreenKey({ red: 20, green: 80, blue: 220 }), false);
});

test("Cleanup V6 removes neutral FX background while preserving bright glow", () => {
  const image = makeImage(7, 7);
  setPixel(image, 3, 3, [255, 245, 255, 255]);
  setPixel(image, 2, 3, [232, 220, 240, 255]);
  const result = autoSolidBackgroundMatte(image, {
    ...PRESET,
    presetName: "fx",
    preserveGlow: true,
    interiorCut: 0,
  });

  assert.equal(getPixel(image, 0, 0)[3], 0, "sampled neutral backdrop should become transparent");
  assert.equal(getPixel(image, 3, 3)[3], 255, "bright FX core should remain opaque");
  const glowEdgeAlpha = getPixel(image, 2, 3)[3];
  assert.ok(glowEdgeAlpha > 40 && glowEdgeAlpha < 240, `expected translucent glow edge, got alpha ${glowEdgeAlpha}`);
  assert.ok(result.removedPixels > 0);
  assert.ok(result.softenedPixels > 0);
});

const BLUE = { red: 1, green: 87, blue: 238 };
const BLUE_PRESET = {...PRESET, keyColor: BLUE, chromaSensitivity: 50, keyTolerance: 45, shadowCut: 50, despill: 100};

test("Adaptive blue removes exterior shadows and enclosed blue gaps, preserves Bible colors", () => {
  const image = makeImage(17,17,[1,87,238,255]);
  for (let y=3;y<14;y++) for (let x=3;x<14;x++) setPixel(image,x,y,[246,240,235,255]);
  for (let y=6;y<11;y++) for (let x=6;x<11;x++) setPixel(image,x,y,[1,42,130,255]);
  setPixel(image,8,8,[0,7,21,255]);
  setPixel(image,1,8,[0,7,21,255]);
  setPixel(image,4,4,[6,200,245,255]);
  setPixel(image,12,12,[94,27,153,255]);
  setPixel(image,4,12,[10,9,12,255]);
  autoSolidBackgroundMatte(image, BLUE_PRESET);
  for (const [x,y] of [[0,0],[1,8],[7,7],[8,8]]) assert.deepEqual(getPixel(image,x,y),[0,0,0,0]);
  assert.deepEqual(getPixel(image,4,4),[6,200,245,255]);
  assert.deepEqual(getPixel(image,12,12),[94,27,153,255]);
  assert.deepEqual(getPixel(image,4,12),[10,9,12,255]);
  assert.equal(getPixel(image,5,5)[3],255);
});

test("Dark blue-black face island remains opaque even at maximum shadow cut",()=>{
  const image=makeImage(25,25,[1,87,238,255]);
  for(let y=3;y<22;y++)for(let x=3;x<22;x++)setPixel(image,x,y,[246,240,235,255]);
  // The interior display contains genuinely dark blue reflections, bright cyan
  // eye details, and no actual saturated bright blue background seed.
  for(let y=6;y<15;y++)for(let x=6;x<19;x++)setPixel(image,x,y,[2,12,35,255]);
  setPixel(image,9,10,[4,195,244,255]);
  setPixel(image,15,10,[4,195,244,255]);
  // A separate genuine enclosed screen hole contains bright key evidence.
  for(let y=17;y<21;y++)for(let x=8;x<17;x++)setPixel(image,x,y,[1,45,130,255]);
  setPixel(image,12,18,[0,8,23,255]);
  autoSolidBackgroundMatte(image,{...BLUE_PRESET,shadowCut:100,keyTolerance:100,chromaSensitivity:100});
  assert.deepEqual(getPixel(image,10,11),[2,12,35,255]);
  assert.deepEqual(getPixel(image,9,10),[4,195,244,255]);
  assert.equal(getPixel(image,12,18)[3],0);
  assert.equal(getPixel(image,0,0)[3],0);
  assert.equal(isSampledKeySpill(2,12,35,255,BLUE),false);
});

test("Adaptive blue does not remove enclosed key when enclosed cut is disabled", () => {
  const image = makeImage(11,11,[1,87,238,255]);
  for (let y=2;y<9;y++) for (let x=2;x<9;x++) setPixel(image,x,y,[246,240,235,255]);
  setPixel(image,5,5,[1,42,130,255]);
  autoSolidBackgroundMatte(image,{...BLUE_PRESET,interiorCut:0});
  assert.equal(getPixel(image,5,5)[3],255);
});

test("Adaptive blue edge fit recovers white fur instead of introducing yellow fringe", () => {
  const image = makeImage(12,12,[1,87,238,255]);
  for(let y=3;y<9;y++) for(let x=5;x<10;x++) setPixel(image,x,y,[245,245,245,255]);
  setPixel(image,4,6,[123,166,242,255]);
  autoSolidBackgroundMatte(image,BLUE_PRESET);
  const edge=getPixel(image,4,6);
  assert.ok(edge[3]>100 && edge[3]<160, JSON.stringify(edge));
  assert.ok(edge.slice(0,3).every(c=>c>=240),JSON.stringify(edge));
});

test("Spill detector follows selected key, not the color of genuine cyan eyes or purple scarf", () => {
  assert.equal(isClassicBlueKey(BLUE),true);
  assert.equal(isClassicBlueKey({red:30,green:220,blue:235}),false);
  assert.equal(isSampledKeySpill(1,42,130,255,BLUE),true);
  assert.equal(isSampledKeySpill(2,200,245,255,BLUE),false);
  assert.equal(isSampledKeySpill(94,27,153,255,BLUE),false);
  assert.equal(isSampledKeySpill(1,87,238,0,BLUE),false);
  assert.equal(isSampledKeySpill(10,180,12,255,{red:10,green:180,blue:12}),true);
});

test("Blue FX illuminated backdrop is translucent without removing material and bright cyan", () => {
  const image=makeImage(25,25,[1,87,238,255]);
  for(let y=3;y<22;y++)for(let x=3;x<22;x++)setPixel(image,x,y,[43,125,236,255]);
  for(let y=9;y<16;y++)for(let x=9;x<16;x++)setPixel(image,x,y,[246,240,235,255]);
  setPixel(image,12,12,[4,195,244,255]);
  setPixel(image,13,12,[94,27,153,255]);
  setPixel(image,12,13,[10,9,12,255]);
  autoSolidBackgroundMatte(image,{...BLUE_PRESET,presetName:"fx",preserveGlow:true});
  assert.ok(getPixel(image,6,6)[3]>10 && getPixel(image,6,6)[3]<90);
  assert.equal(getPixel(image,0,0)[3],0);
  assert.deepEqual(getPixel(image,12,12),[4,195,244,255]);
  assert.deepEqual(getPixel(image,13,12),[94,27,153,255]);
  assert.deepEqual(getPixel(image,12,13),[10,9,12,255]);
  assert.equal(getPixel(image,11,11)[3],255);
});

test("Blue FX with preserveGlow stays on generic matte, not adaptive shadow removal", () => {
  const image=makeImage(11,11,[1,87,238,255]);
  for(let y=2;y<9;y++) for(let x=2;x<9;x++) setPixel(image,x,y,[246,240,235,255]);
  setPixel(image,5,5,[1,42,130,255]);
  autoSolidBackgroundMatte(image,{...BLUE_PRESET,presetName:"fx",preserveGlow:true});
  // Verified pre-change generic matte output for this exact fixture.
  assert.deepEqual(getPixel(image,5,5),[1,0,29,132]);
});
