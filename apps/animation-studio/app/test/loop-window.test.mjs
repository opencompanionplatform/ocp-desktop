import test from "node:test";
import assert from "node:assert/strict";
import {findSeamlessLoop,normalizeLoopWindow,loopSampleTime,editLoopClip,sheetFrames,climbReadyFrameIndex,sameVideoFile} from "../src/features/character/loop-window.js";
test("Find recurring pose in a clip with a slow start, without a hardcoded character range",()=>{
 const times=Array.from({length:96},(_,i)=>i/24);
 const frames=times.map(t=>{const p=2*Math.PI*(t<.5?t*t:.25+t-.5)/1.25;return Float32Array.of(.5+.4*Math.sin(p),.5+.4*Math.cos(p),.15+.1*Math.sin(2*p));});
 const w=findSeamlessLoop(frames,times,4,12,"climb_up");
 assert.ok(w,JSON.stringify(w));assert.ok(Math.abs(w.end-w.start-1.25)<.12,JSON.stringify(w));assert.ok(w.seamRatio<1.35);
 const different=times.map(t=>{const p=2*Math.PI*t/.85;return Float32Array.of(.5+.4*Math.sin(p),.5+.4*Math.cos(p));});
 const next=findSeamlessLoop(different,times,4,12,"walk_left");
 assert.ok(next);assert.ok(Math.abs((next.end-next.start)/.85-Math.round((next.end-next.start)/.85))<.1);
});
test("No false loop for non-repeating motion",()=>{
 const ts=Array.from({length:96},(_,i)=>i/24), frames=ts.map(t=>Float32Array.of(t/4,t/5,t/6));
 assert.equal(findSeamlessLoop(frames,ts,4,12,"walk_left"),null);
});
test("Half-open loop omits duplicate endpoint and reverse matches exact frames",()=>{
 const w=normalizeLoopWindow({start:1.625,end:2.875,mode:"auto"},4,12,"climb_up");assert.ok(w);
 const forward=Array.from({length:15},(_,i)=>loopSampleTime(i,15,w));assert.equal(forward[0],1.625);assert.ok(forward.at(-1)<2.875);
 assert.deepEqual(Array.from({length:15},(_,i)=>loopSampleTime(i,15,w,true)),forward.slice().reverse());
 assert.equal(normalizeLoopWindow({start:1,end:5},4,12,"climb_up"),null);
 assert.equal(normalizeLoopWindow({start:0,end:4},4,16,"climb_up"),null);
 assert.ok(normalizeLoopWindow({start:0,end:4},4,16,"walk_left"));
});
test("Manual edit preserves full duration for reset and invalidates only the edited clip",()=>{
 const clip={name:"climb_up",sourceFile:{name:"a.mp4",size:12,lastModified:3},sourceDuration:4.03,duration:4,targetFps:12,frames:["old"],readyFrame:"oldReady",sheet:{},clean:{scale:1}};
 const edited=editLoopClip(clip,{start:1.625,end:2.875},12);
 assert.equal(edited.targetFrames,15);assert.equal(edited.duration,1.25);assert.equal(edited.fullDuration,4);
 assert.equal(edited.sheet,null);assert.equal(edited.readyFrame,null);assert.deepEqual(edited.frames,[]);assert.deepEqual(clip.frames,["old"]);
 assert.equal(editLoopClip(edited,null).duration,4);
 assert.ok(sameVideoFile(clip.sourceFile,{...clip.sourceFile}));
 assert.equal(sameVideoFile(clip.sourceFile,{...clip.sourceFile,lastModified:5}),false);
});
test("A separately preserved Climb Ready cell never enters the looping frame list",()=>{
 const clip={frames:["a","b","c"],readyFrame:"ready"};
 assert.deepEqual(sheetFrames(clip),["a","b","c","ready"]);assert.equal(climbReadyFrameIndex(clip),3);
 assert.deepEqual(clip.frames,["a","b","c"]);assert.equal(climbReadyFrameIndex({frames:["a"]}),0);
});