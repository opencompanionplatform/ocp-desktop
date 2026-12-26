import test from "node:test";
import assert from "node:assert/strict";

import {
  computeStandardizedSourcePlacement,
  computeLockedReferencePlacement,
  computeLockedAnimationPlacement,
  resolveLockedAnimationReference,
  createLockedReferenceMaster,
  normalizeLockedReference,
  lockedReferenceFromPoints,
  translateLockedReference,
  resizeLockedReference,
  autoStandardLockedReference,
  computeLockedFxDrawRegions,
  measureCharacterCoreAlphaBounds,
  measurementWindowForAnimation,
  selectCharacterMeasurementBounds,
  unionSubjectBounds,
  usesCharacterCoreMeasurement,
} from "../src/features/character/subject-fit.js";

function makeImage(width, height) {
  return { width, height, data: new Uint8ClampedArray(width * height * 4) };
}

function fillRect(image, left, top, right, bottom, rgba) {
  for (let y = top; y < bottom; y += 1) {
    for (let x = left; x < right; x += 1) {
      const index = (y * image.width + x) * 4;
      image.data[index] = rgba[0];
      image.data[index + 1] = rgba[1];
      image.data[index + 2] = rgba[2];
      image.data[index + 3] = rgba[3];
    }
  }
}

test("FX character-core measurement ignores bright beam and ground-ring overflow", () => {
  const image = makeImage(40, 40);

  // Render-like FX survives cleanup and intentionally reaches the canvas edges.
  fillRect(image, 18, 0, 22, 40, [245, 250, 255, 120]);
  fillRect(image, 2, 34, 38, 36, [245, 250, 255, 150]);

  // The actual character is the dense, opaque central silhouette.
  fillRect(image, 14, 7, 26, 32, [72, 48, 36, 255]);

  const bounds = measureCharacterCoreAlphaBounds(image);
  assert.ok(bounds);
  assert.ok(bounds.x >= 12 && bounds.x <= 14, `unexpected x=${bounds.x}`);
  assert.ok(bounds.y >= 5 && bounds.y <= 7, `unexpected y=${bounds.y}`);
  assert.ok(bounds.x + bounds.width <= 28, `unexpected right=${bounds.x + bounds.width}`);
  assert.ok(bounds.y + bounds.height <= 34, `unexpected bottom=${bounds.y + bounds.height}`);
});

test("Appear and Disappear choose a representative full-character frame instead of unioning transition FX", () => {
  const samples = [
    { x: 205, y: 170, width: 102, height: 180 },
    { x: 164, y: 76, width: 188, height: 356 },
    { x: 160, y: 72, width: 194, height: 362 },
    { x: 198, y: 158, width: 116, height: 196 },
  ];

  const union = unionSubjectBounds(samples);
  assert.deepEqual(union, { x: 160, y: 72, width: 194, height: 362 });

  for (const name of ["appear", "disappear"]) {
    assert.equal(usesCharacterCoreMeasurement(name), true);
    assert.deepEqual(selectCharacterMeasurementBounds(samples, name), { x: 160, y: 72, width: 194, height: 362 });
  }
});

test("Disappear measures only the early stable portion of the transition", () => {
  assert.deepEqual(measurementWindowForAnimation("disappear"), { startRatio: 0.10, endRatio: 0.40 });
  assert.deepEqual(measurementWindowForAnimation("appear"), { startRatio: 0, endRatio: 1 });
});

test("Disappear rejects dissolved cores and prefers the Idle-height match", () => {
  const samples = [
    { x: 161, y: 74, width: 190, height: 360 },
    { x: 164, y: 78, width: 186, height: 352 },
    { x: 196, y: 156, width: 116, height: 194 },
    { x: 154, y: 96, width: 205, height: 300 },
  ];

  assert.deepEqual(
    selectCharacterMeasurementBounds(samples, "disappear", {
      sourceHeight: 512,
      referenceHeightRatio: 360 / 512,
    }),
    { x: 161, y: 74, width: 190, height: 360 },
  );
});

test("Disappear applies Idle master height correction while other air poses remain pose-aware", () => {
  const master = {
    referenceAnimation: "idle",
    referenceHeightRatio: 360 / 512,
    normalizedSourceScale: 0.8,
    baselineRatio: 0.985,
    centerXRatio: 0.5,
    standingHeightTolerance: 0.035,
    minScaleCorrection: 0.78,
    maxScaleCorrection: 1.28,
    overflowAllowanceRatio: 0.04,
  };
  const bounds = { x: 180, y: 120, width: 150, height: 300 };

  const disappear = computeStandardizedSourcePlacement(bounds, 512, 512, 512, 512, master, "disappear");
  const jump = computeStandardizedSourcePlacement(bounds, 512, 512, 512, 512, master, "jump");

  assert.ok(disappear.correction > 1, `expected disappear correction > 1, got ${disappear.correction}`);
  assert.equal(jump.correction, 1);
  assert.ok(disappear.scale > jump.scale, `expected corrected disappear scale ${disappear.scale} > jump ${jump.scale}`);
});

test("Normal character clips retain stable union measurement behavior", () => {
  const samples = [
    { x: 180, y: 130, width: 150, height: 250 },
    { x: 168, y: 118, width: 178, height: 266 },
    { x: 174, y: 124, width: 166, height: 258 },
  ];

  assert.equal(usesCharacterCoreMeasurement("idle"), false);
  assert.deepEqual(
    selectCharacterMeasurementBounds(samples, "idle"),
    { x: 168, y: 118, width: 178, height: 266 },
  );
});

test("paired drag placement can lock release scale to the hold reference", () => {
  const master = {
    referenceAnimation: "idle",
    referenceHeightRatio: 360 / 512,
    normalizedSourceScale: 0.8,
    baselineRatio: 0.985,
    centerXRatio: 0.5,
    standingHeightTolerance: 0.035,
    minScaleCorrection: 0.78,
    maxScaleCorrection: 1.28,
    overflowAllowanceRatio: 0.04,
  };
  const releaseBounds = { x: 170, y: 150, width: 172, height: 270 };
  const lockedNormalizedSourceScale = 0.72;

  const release = computeStandardizedSourcePlacement(
    releaseBounds,
    512,
    512,
    512,
    512,
    master,
    "drag_release",
    { lockedNormalizedSourceScale },
  );

  assert.equal(release.pairScaleLocked, true);
  assert.equal(release.correction, 1);
  assert.equal(release.scale, lockedNormalizedSourceScale);
  assert.equal(release.drawX + (releaseBounds.x + releaseBounds.width / 2) * release.scale, 256);
  assert.equal(release.drawY + (releaseBounds.y + releaseBounds.height) * release.scale, 512 * master.baselineRatio);
});

const IDLE_REFERENCE={x:.35,y:.22,width:.30,height:.62,aspect:16/9};

test("Auto Standard fits the shared pose envelope and excludes transient FX",()=>{
  const sample=(name,bounds,sourceWidth=1280,sourceHeight=720)=>({name,bounds,sourceWidth,sourceHeight});
  const poses=[sample("idle",{x:450,y:140,width:400,height:510}),
    sample("climb_up",{x:420,y:35,width:440,height:620}),
    sample("fall",{x:332,y:37,width:612,height:618}),
    sample("drag_hold",{x:465,y:25,width:390,height:620}),
    sample("appear",{x:0,y:0,width:1280,height:720})];
  const ref=autoStandardLockedReference(poses);
  assert.ok(ref && ref.height<1 && ref.width<1);
  const old=computeLockedReferencePlacement({x:.30,y:0,width:.4,height:1,aspect:16/9},1280,720);
  const fitted=computeLockedReferencePlacement(ref,1280,720);
  assert.ok(fitted.scale>old.scale);
  for(const p of poses.slice(0,-1)) {
    const placement=computeLockedReferencePlacement(ref,p.sourceWidth,p.sourceHeight,512,512,{subjectBounds:p.bounds});
    assert.equal(placement.lockedOverflow,false,p.name);
    assert.equal(placement.scale,fitted.scale);
    assert.equal(placement.drawX,fitted.drawX);
    assert.equal(placement.drawY,fitted.drawY);
  }
  assert.deepEqual(ref,autoStandardLockedReference(poses.slice(0,-1)));
  assert.equal(ref.fitMode,"auto-standard");
  assert.equal(resizeLockedReference(ref,"se",.01,.01).fitMode,"auto-standard");
  assert.equal(translateLockedReference(ref,0,0).fitMode,"auto-standard");
  // Bible 1280x720 source envelope from the actual 20 non-FX MP4s.
  const bible=[
    ["idle",442,130,920,646],["wake",424,122,848,648],["sleep",444,132,844,648],
    ["sit",400,118,856,646],["jump",420,12,854,646],["fall",314,18,954,662],
    ["land",358,32,896,646],["climb_up",428,28,850,682],["hang",412,22,916,666],
    ["walk_left",382,114,960,654],["walk_right",300,100,898,654],["wave",374,122,850,646],
    ["climb_top",408,0,876,680],["drag_hold",438,16,914,688],["angry",326,146,946,648],
    ["happy",418,110,894,648],["sad",408,144,854,648],["surprised",326,102,912,648],
    ["speak",444,134,898,646],["think",420,120,866,646],
  ].map(([name,x,y,r,b])=>sample(name,{x,y,width:r-x,height:b-y}));
  const bibleRef=autoStandardLockedReference(bible);
  const biblePlacement=computeLockedReferencePlacement(bibleRef,1280,720);
  assert.ok(biblePlacement.scale>.66 && biblePlacement.scale<.72);
  for(const p of bible)assert.equal(computeLockedReferencePlacement(bibleRef,1280,720,512,512,{subjectBounds:p.bounds}).lockedOverflow,false);
  const fit=computeLockedFxDrawRegions(biblePlacement);
  assert.ok(fit);
  assert.ok(Math.abs(fit.regions.reduce((sum,r)=>sum+r.sw*r.sh,0)-1280*720)<1e-5);
  assert.equal(autoStandardLockedReference([...poses,sample("walk",{x:10,y:10,width:50,height:50},500,500)]),null);
  assert.equal(autoStandardLockedReference([poses[0],sample("walk",null)]),null);
  assert.equal(autoStandardLockedReference(poses.slice(1)),null);
});

test("Resize handles preserve opposite anchors and clamp to the source",()=>{
  const r=resizeLockedReference(IDLE_REFERENCE,"nw",-.1,-.1);
  assert.ok(Math.abs(r.x-.25)<1e-9 && Math.abs(r.y-.12)<1e-9);
  assert.ok(Math.abs(r.x+r.width-IDLE_REFERENCE.x-IDLE_REFERENCE.width)<1e-9);
  assert.ok(Math.abs(r.y+r.height-IDLE_REFERENCE.y-IDLE_REFERENCE.height)<1e-9);
  const e=resizeLockedReference(IDLE_REFERENCE,"e",1,0);
  assert.equal(e.x,IDLE_REFERENCE.x);assert.ok(Math.abs(e.x+e.width-1)<1e-9);
  assert.ok(resizeLockedReference(IDLE_REFERENCE,"sw",1,-1).width>=.02);
  assert.equal(resizeLockedReference(IDLE_REFERENCE,"invalid",0,0),null);
});

test("Appear FX region fit retains the source and exact character scale",()=>{
  const p=computeLockedReferencePlacement(IDLE_REFERENCE,1280,720);
  const f=computeLockedFxDrawRegions(p);
  assert.ok(f);
  assert.equal(f.regions.length,9);
  assert.ok(Math.abs(f.regions.reduce((sum,r)=>sum+r.sw*r.sh,0)-1280*720)<1e-5);
  const core=f.regions.find(r=>Math.abs(r.sx-p.referenceRect.x)<1e-8 && Math.abs(r.sy-p.referenceRect.y)<1e-8);
  assert.ok(core);
  assert.ok(Math.abs(core.dw/core.sw-p.scale)<1e-9);
  assert.ok(Math.abs(core.dh/core.sh-p.scale)<1e-9);
  assert.ok(Math.abs(core.dx-(p.drawX+p.referenceRect.x*p.scale))<1e-9);
  for(const r of f.regions) {
    assert.ok(r.dx>=0 && r.dy>=0 && r.dx+r.dw<=512+1e-8 && r.dy+r.dh<=512+1e-8);
    assert.ok(r.sw>0&&r.sh>0&&r.dw>0&&r.dh>0);
  }
  assert.equal(computeLockedFxDrawRegions(null),null);
});

test("Locked Idle rectangle normalizes drag direction, rejects invalid/tiny borders",()=>{
  const a=lockedReferenceFromPoints({x:.65,y:.84},{x:.35,y:.22},16/9);
  assert.ok(Math.abs(a.x-.35)<1e-9 && Math.abs(a.height-.62)<1e-9);
  assert.equal(lockedReferenceFromPoints({x:.5,y:.5},{x:.501,y:.501},16/9),null);
  assert.equal(normalizeLockedReference({...IDLE_REFERENCE,width:1}),null);
  assert.equal(normalizeLockedReference({...IDLE_REFERENCE,aspect:Infinity}),null);
});

test("Locked reference is one constant full-video transform across idle, walk, sit, climb and jump",()=>{
  const poses=[
    {x:448,y:158,width:384,height:446},
    {x:380,y:265,width:520,height:339},
    {x:445,y:340,width:400,height:265},
    {x:450,y:100,width:320,height:490},
    {x:415,y:20,width:460,height:440}
  ];
  const placements=poses.map(subjectBounds=>computeLockedReferencePlacement(IDLE_REFERENCE,1280,720,512,512,{subjectBounds}));
  for(const p of placements){
    assert.equal(p.scale,placements[0].scale);
    assert.equal(p.drawX,placements[0].drawX);
    assert.equal(p.drawY,placements[0].drawY);
    assert.equal(p.cropWidth,1280);
    assert.equal(p.cropHeight,720);
    assert.equal(p.correction,1);
  }
  assert.equal(placements[0].lockedReference,true);
  assert.ok(Math.abs(placements[0].drawX+(IDLE_REFERENCE.x+IDLE_REFERENCE.width/2)*1280*placements[0].scale-256)<1e-8);
  assert.ok(Math.abs(placements[0].drawY+(IDLE_REFERENCE.y+IDLE_REFERENCE.height)*720*placements[0].scale-512*.985)<1e-8);
});

test("Locked source resolution is normalized and mismatched aspect is rejected",()=>{
  const p=computeLockedReferencePlacement(IDLE_REFERENCE,1280,720);
  const p2=computeLockedReferencePlacement(IDLE_REFERENCE,1920,1080);
  assert.ok(Math.abs(p.drawX-p2.drawX)<1e-8);
  assert.ok(Math.abs(p.drawY-p2.drawY)<1e-8);
  assert.ok(Math.abs(p.drawWidth-p2.drawWidth)<1e-8);
  assert.ok(Math.abs(p.scale*720-p2.scale*1080)<1e-8);
  assert.equal(computeLockedReferencePlacement(IDLE_REFERENCE,512,512),null);
  assert.ok(Math.abs(createLockedReferenceMaster(IDLE_REFERENCE).normalizedSourceScale-p.scale*720/512)<1e-8);
});

test("Click and hold translates the selected border without resizing, clamped to source",()=>{
  const moved=translateLockedReference(IDLE_REFERENCE,.15,-.10);
  assert.ok(Math.abs(moved.x-.50)<1e-9);
  assert.ok(Math.abs(moved.y-.12)<1e-9);
  assert.equal(moved.width,IDLE_REFERENCE.width);
  assert.equal(moved.height,IDLE_REFERENCE.height);
  const clamped=translateLockedReference(IDLE_REFERENCE,1,-1);
  assert.equal(clamped.x,1-IDLE_REFERENCE.width);
  assert.equal(clamped.y,0);
  assert.equal(clamped.width,IDLE_REFERENCE.width);
});

test("Locked FX selects reference-sized body instead of full-canvas glow",()=>{
  const ref={x:.30,y:0,width:.395,height:1,aspect:16/9};
  const body={x:175,y:48,width:158,height:222};
  const glow={x:0,y:0,width:512,height:288};
  const body2={x:171,y:45,width:166,height:225};
  const options={sourceWidth:512,sourceHeight:288,referenceWidthRatio:ref.width,referenceHeightRatio:ref.height,lockedFxReference:true};
  for(const name of ["appear","disappear"]){
    const chosen=selectCharacterMeasurementBounds([body,glow,body2],name,options);
    assert.ok(chosen.width<200);
    assert.equal(computeLockedReferencePlacement(ref,512,288,512,512,{subjectBounds:chosen}).lockedOverflow,false);
    // No convincing intact body: retain the conservative result and fail overflow.
    const ambiguous=selectCharacterMeasurementBounds([glow,glow],name,options);
    assert.deepEqual(ambiguous,glow);
    assert.equal(computeLockedReferencePlacement(ref,512,288,512,512,{subjectBounds:ambiguous}).lockedOverflow,true);
  }
  assert.deepEqual(selectCharacterMeasurementBounds([body,glow,body2],"appear"),glow);
});

test("Per-animation anchor overrides leave other clips and master untouched",()=>{
  const master={x:.23,y:0,width:.54,height:.96,aspect:16/9,fitMode:"auto-standard"};
  const snapshot=JSON.stringify(master);
  const body={x:450,y:140,width:400,height:510};
  const base=computeLockedAnimationPlacement(master,1280,720,512,512,{},body);
  const overridden=computeLockedAnimationPlacement(master,1280,720,512,512,
    {anchorOverride:{x:.33,y:.15,width:.36,height:.77,aspect:16/9},anchorScale:.9,offsetX:14,offsetY:-6},body);
  assert.ok(base&&overridden);
  assert.equal(base.animationOverride,false);
  assert.equal(overridden.animationOverride,true);
  assert.notEqual(overridden.scale,base.scale);
  assert.notEqual(overridden.drawX,base.drawX);
  assert.notEqual(overridden.drawY,base.drawY);
  assert.equal(JSON.stringify(master),snapshot);
  assert.deepEqual(computeLockedAnimationPlacement(master,1280,720,512,512,{scale:2,anchorScale:2},body),base);
  assert.deepEqual(computeLockedAnimationPlacement(master,1280,720,512,512,{anchorOverride:null,anchorScale:1,offsetX:0,offsetY:0},body),base);
  assert.ok(computeLockedAnimationPlacement(master,1280,720,512,512,
    {anchorOverride:{x:.33,y:.15,width:.36,height:.77,aspect:16/9},anchorScale:2.5},body).lockedOverflow);
  // Differing aspect is accepted only with an explicit matching local border.
  assert.equal(computeLockedAnimationPlacement(master,720,720),null);
  assert.ok(computeLockedAnimationPlacement(master,720,720,512,512,
    {anchorOverride:{x:.1,y:.1,width:.8,height:.8,aspect:1}}));
  assert.equal(resolveLockedAnimationReference(master,{anchorOverride:{x:-1,y:0,width:1,height:1,aspect:1}}),null);
  const normal=computeLockedAnimationPlacement(master,1280,720,512,512,{anchorOverride:{...master},anchorScale:1});
  assert.equal(normal.scale,computeLockedReferencePlacement(master,1280,720).scale);
});

test("Locked offset only translates and overflow is reported without changing scale",()=>{
  const p=computeLockedReferencePlacement(IDLE_REFERENCE,1280,720);
  const q=computeLockedReferencePlacement(IDLE_REFERENCE,1280,720,512,512,{offsetX:12,offsetY:-8,subjectBounds:{x:0,y:0,width:1280,height:720}});
  assert.equal(q.scale,p.scale);
  assert.equal(q.drawX,p.drawX+12);
  assert.equal(q.drawY,p.drawY-8);
  assert.equal(q.lockedOverflow,true);
  assert.equal(q.safetyLimited,false);
});

test("Auto Standard uses one scale and aligns Hang / directional climb to contact edges",()=>{
  const sample=(name,bounds)=>({name,bounds,sourceWidth:1280,sourceHeight:720});
  const idle={x:460,y:150,width:356,height:500}, hang={x:430,y:35,width:420,height:625};
  const left={x:310,y:50,width:400,height:590}, right={x:570,y:50,width:400,height:590};
  const master=autoStandardLockedReference([sample("idle",idle),sample("hang",hang),sample("climb_up_left",left),sample("climb_up_right",right)]);
  const base=computeLockedAnimationPlacement(master,1280,720,512,512,{},idle,"idle");
  for(const [name,bounds] of [["hang",hang],["climb_up_left",left],["climb_up_right",right]]){
    const p=computeLockedAnimationPlacement(master,1280,720,512,512,{},bounds,name);
    const preview=computeLockedAnimationPlacement(master,1280,720,512,512,{},null,name);
    assert.equal(p.scale,base.scale);
    assert.equal(p.drawX,preview.drawX);assert.equal(p.drawY,preview.drawY);
    assert.equal(p.lockedOverflow,false);
    if(name==="hang")assert.ok(Math.abs(p.drawY+bounds.y*p.scale-6)<1e-8);
    if(name.endsWith("_left"))assert.ok(Math.abs(p.drawX+bounds.x*p.scale-6)<1e-8);
    if(name.endsWith("_right"))assert.ok(Math.abs(p.drawX+(bounds.x+bounds.width)*p.scale-506)<1e-8);
  }
  const changed=computeLockedAnimationPlacement(master,1280,720,512,512,{anchorOverride:{x:.3,y:.1,width:.4,height:.8,aspect:16/9},anchorScale:1},null,"hang");
  assert.equal(changed.scale,base.scale);
  assert.ok(Math.abs(computeLockedAnimationPlacement(master,1280,720,512,512,{anchorOverride:{x:.3,y:.1,width:.4,height:.8,aspect:16/9},anchorScale:0.9},null,"hang").scale-base.scale*.9)<1e-8);
  for(const name of ["walk_left","jump","fall","drag_hold"]){
    const p=computeLockedAnimationPlacement(master,1280,720,512,512,{},null,name);
    assert.equal(p.drawX,base.drawX);assert.equal(p.drawY,base.drawY);assert.equal(p.scale,base.scale);
  }
  const saved=normalizeLockedReference(JSON.parse(JSON.stringify(master)));
  assert.deepEqual(saved.poseReferences,master.poseReferences);
  assert.deepEqual(resizeLockedReference(saved,"e",.02,0).poseReferences,master.poseReferences);
});

test("Appear and Disappear both map every source pixel and retain the exact Idle body transform",()=>{
  const sample=(name,bounds)=>({name,bounds,sourceWidth:1280,sourceHeight:720});
  const idle={x:460,y:150,width:356,height:500}, hang={x:425,y:10,width:430,height:685};
  const master=autoStandardLockedReference([sample("idle",idle),sample("hang",hang)]);
  const base=computeLockedAnimationPlacement(master,1280,720,512,512,{},idle,"idle");
  assert.ok(master.poseReferences.idle.height<master.height);
  for(const name of ["appear","disappear"]){
    const p=computeLockedAnimationPlacement(master,1280,720,512,512,{},idle,name);
    assert.equal(p.scale,base.scale);assert.equal(p.drawX,base.drawX);assert.equal(p.drawY,base.drawY);
    assert.equal(p.fxOverflow,false);
    const result=computeLockedFxDrawRegions(p);
    assert.ok(result);
    assert.ok(Math.abs(result.regions.reduce((s,r)=>s+r.sw*r.sh,0)-1280*720)<1e-5);
    const c=p.fxCoreRect,r=result.regions.find(r=>r.sx===c.x&&r.sy===c.y);
    assert.ok(r);
    assert.ok(Math.abs(r.dw/r.sw-p.scale)<1e-9&&Math.abs(r.dh/r.sh-p.scale)<1e-9);
    assert.ok(Math.abs(r.dx-(base.drawX+c.x*base.scale))<1e-9);
    assert.ok(Math.abs(r.dy-(base.drawY+c.y*base.scale))<1e-9);
    for(const g of result.regions)assert.ok(g.dx>=0&&g.dy>=0&&g.dx+g.dw<=512+1e-8&&g.dy+g.dh<=512+1e-8);
    const invalid=computeLockedAnimationPlacement(master,1280,720,512,512,{offsetY:128},idle,name);
    assert.equal(invalid.fxOverflow,true);assert.equal(invalid.lockedOverflow,true);
  }
});
