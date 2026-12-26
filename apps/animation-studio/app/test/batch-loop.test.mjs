import test from "node:test";
import assert from "node:assert/strict";
import {batchLoopGroups,detectBatchLoops,editLoopClip} from "../src/features/character/loop-window.js";
const source=(name)=>({name:name+".mp4",size:42,lastModified:1});
const make=(name,extra={})=>({name,sourceFile:source(name),sourceDuration:4,duration:4,targetFps:12,targetFrames:48,loop:true,frames:["old"],sheet:{sheetUrl:"blob:old"},...extra});
const result={start:1,end:2.25,mode:"auto",seamRatio:.9};
test("Batch detects a linked climb pair once and independent characters separately; one-shots never trimmed",async()=>{
 const shared=source("climb");
 const clips={climb_up:make("climb_up",{sourceFile:shared}),climb_down:make("climb_down",{sourceFile:{...shared},reversePlayback:true}),walk_left:make("walk_left"),appear:make("appear"),disappear:make("disappear"),jump:make("jump"),fall:make("fall"),custom:make("custom",{loop:false})};
 const names=Object.keys(clips).reverse(),calls=[],progress=[];
 assert.deepEqual(batchLoopGroups(clips,names),[["walk_left"],["climb_up","climb_down"]]);
 const out=await detectBatchLoops(clips,names,async c=>{calls.push(c.name);return c.name==="walk_left"?{...result,start:.4,end:1.4}:result;},p=>progress.push(p));
 assert.deepEqual(calls,["walk_left","climb_up"]);
 assert.equal(out.clips.walk_left.targetFrames,12);
 assert.equal(out.clips.climb_up.targetFrames,15);assert.deepEqual(out.clips.climb_up.loopWindow,out.clips.climb_down.loopWindow);
 assert.equal(out.clips.climb_down.reversePlayback,true);
 for(const n of ["appear","disappear","jump","fall","custom"])assert.equal(out.clips[n],clips[n]);
 assert.deepEqual(out.applied,["walk_left","climb_up","climb_down"]);assert.equal(progress.at(-1),100);
 assert.equal(clips.climb_up.frames[0],"old");
});
test("Manual selection, reset/full timing and already accepted automatic loops survive batch",async()=>{
 const manual=editLoopClip(make("walk_left"),{start:.5,end:1.75});
 const full=editLoopClip(make("idle"),null);
 const auto=editLoopClip(make("hang"),result);
 const shared=source("climb"),up=editLoopClip(make("climb_up",{sourceFile:shared}),result),down=make("climb_down",{sourceFile:shared,reversePlayback:true});
 const clips={walk_left:manual,idle:full,hang:auto,climb_up:up,climb_down:down};
 const out=await detectBatchLoops(clips,Object.keys(clips),()=>{throw Error("must not run")});
 assert.deepEqual(out.applied,[]);assert.deepEqual(out.review,[]);assert.deepEqual(out.clips,clips);assert.equal(full.loopBatchMode,"manual-full");
});
test("Weak and failed detections preserve timing and sampling input while other clips continue",async()=>{
 const clips={idle:make("idle"),hang:make("hang"),walk_left:make("walk_left")};
 const out=await detectBatchLoops(clips,Object.keys(clips),async c=>{if(c.name==="idle")return null;if(c.name==="hang")throw Error("unsupported duration");return result;});
 assert.deepEqual(out.review,["idle","hang"]);assert.deepEqual(out.applied,["walk_left"]);
 for(const n of out.review){assert.equal(out.clips[n].duration,4);assert.equal(out.clips[n].frames,clips[n].frames);assert.equal(out.clips[n].sheet,clips[n].sheet);assert.match(out.clips[n].loopBatchWarning,/Original timing kept/);}
 assert.equal(out.clips.walk_left.loopBatchWarning,"");
});
test("Pair application is atomic when a candidate cannot fit both source timelines",async()=>{
 const shared=source("climb");
 const clips={climb_up:make("climb_up",{sourceFile:shared}),climb_down:make("climb_down",{sourceFile:shared,sourceDuration:1,reversePlayback:true})};
 const out=await detectBatchLoops(clips,Object.keys(clips),async()=>result);
 assert.deepEqual(out.applied,[]);assert.deepEqual(out.review,Object.keys(clips));assert.equal(out.clips.climb_up.duration,4);
});
