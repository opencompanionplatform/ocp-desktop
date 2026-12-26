import test from "node:test";
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {clipForCheckpoint,restoreCheckpointClip,recoverStep,createCheckpointWriter,checkpointMatchesLocal,validateCheckpointHeader} from "../src/features/character/project-recovery.js";

const project={id:"character.bible",version:"1.0.1",name:"Bible",descriptionEn:"A cat"};
const header={schema:1,sessionId:"test-session",project,step:6,activeName:"idle",clipNames:["idle","walk_left"]};
const source=new File([new Uint8Array([1,2,3])],"idle.mp4",{type:"video/mp4"});
const sfx=new File([new Uint8Array([4,5])],"idle.ogg",{type:"audio/ogg"});
const frame="data:image/png;base64,AAAA";
const clip=(name="idle")=>({name,sourceFile:source,sourceUrl:"blob:stale",frames:[frame],targetFrames:1,
  sourcePlacement:{standardized:true,lockedReference:true},cleanupDirty:false,status:"ready",
  sheet:{blob:new Blob([new Uint8Array([6,7])],{type:"image/png"}),sheetUrl:"blob:stale-sheet",columns:4,rows:2},
  audio:{mode:"external",externalFile:sfx,externalUrl:"blob:stale-sfx",reviewed:true},clean:{strength:1,anchorOverride:{x:.2,y:.1,width:.5,height:.8,aspect:16/9},anchorScale:1.15}});

test("checkpoint preserves exact local media, authored settings and recreates URLs",async()=>{
  const saved=clipForCheckpoint(clip());
  assert.equal(saved.sourceUrl,undefined);assert.equal(saved.sheet.sheetUrl,undefined);assert.equal(saved.audio.externalUrl,"");
  const restored=restoreCheckpointClip(saved,blob=>"blob:new/"+(blob.name??"sheet"));
  assert.equal(restored.sourceUrl,"blob:new/idle.mp4");
  assert.equal(restored.sheet.sheetUrl,"blob:new/sheet");
  assert.equal(restored.audio.externalUrl,"blob:new/idle.ogg");
  assert.equal(restored.audio.reviewed,true);
  assert.deepEqual(restored.frames,[frame]);
  assert.deepEqual([...new Uint8Array(await restored.sourceFile.arrayBuffer())],[1,2,3]);
  assert.deepEqual([...new Uint8Array(await restored.sheet.blob.arrayBuffer())],[6,7]);
  assert.deepEqual(restored.sourcePlacement,{standardized:true,lockedReference:true});
  assert.equal(restored.clean.anchorScale,1.15);
  assert.equal(restored.clean.anchorOverride.width,.5);
});
test("resume at step 6 or 7 only when saved media is actually available",()=>{
  const clips={idle:clip(),walk_left:clip("walk_left")}, required=["idle","walk_left"];
  assert.equal(recoverStep(header,clips,required),6);
  assert.equal(recoverStep({...header,step:5},clips,required),5);
  assert.equal(recoverStep(header,{...clips,walk_left:{...clips.walk_left,sheet:null}},required),4);
  assert.equal(recoverStep(header,{...clips,walk_left:{...clips.walk_left,cleanupDirty:true}},required),5);
  assert.equal(recoverStep(header,{...clips,walk_left:{...clips.walk_left,sourcePlacement:{lockedOverflow:true}}},required),5);
  assert.equal(recoverStep(header,{idle:{...clip(),sourceFile:null,frames:[],sheet:null}},required),1);
  assert.equal(recoverStep(header,{idle:{...clip(),frames:[],sheet:null}},required),2);
});
test("session and validation prevent resurrecting stale or different project data",()=>{
  assert.equal(validateCheckpointHeader(header),true);
  assert.equal(validateCheckpointHeader({...header,clipNames:["idle","idle"]}),false);
  assert.equal(checkpointMatchesLocal(header,{project,recoverySessionId:"other"}),false);
  assert.equal(checkpointMatchesLocal(header,{project,recoverySessionId:"test-session"}),true);
  assert.equal(checkpointMatchesLocal(header,{project:{...project,id:"character.other"}}),false);
  assert.throws(()=>restoreCheckpointClip({...clip(),frames:["blob:dead"]},()=>""),/invalid/i);
});
test("writer serializes commits and coalesces intermediate edits",async()=>{
  let release;
  const states=[],status=[];
  const writer=createCheckpointWriter(async(state,previous)=>{
    states.push([state.step,previous?.step]);
    if(state.step===4)await new Promise(resolve=>{release=resolve;});
    return state;
  },s=>status.push(s));
  const state=step=>({sessionId:"test",project,clips:{idle:clip()},activeName:"idle",step});
  const first=writer.save(state(4));
  assert.equal(writer.isSaving(),true);
  writer.save(state(5));writer.save(state(6));
  release();
  await first;
  assert.deepEqual(states,[[4,undefined],[6,4]]);
  assert.deepEqual(status,["saving","saved"]);
  assert.equal(writer.isSaving(),false);
});
test("writer reports a failed commit and a later retry uses full rebuild",async()=>{
  const statuses=[],prev=[];
  let fail=false;
  const writer=createCheckpointWriter(async(state,previous)=>{prev.push(previous?.step);if(fail)throw Error("quota");return state;},s=>statuses.push(s));
  const state=step=>({sessionId:"test",project,clips:{idle:clip()},activeName:"idle",step});
  await writer.save(state(4));fail=true;await assert.rejects(writer.save(state(5)),/quota/);
  assert.equal(writer.isSaving(),false);
  fail=false;await writer.save(state(6));
  assert.deepEqual(prev,[undefined,4,undefined]);assert.ok(statuses.includes("error"));
});
test("application restores before autosave, persists step and rechecks QC",()=>{
  const src=readFileSync(new URL("../src/main.jsx",import.meta.url),"utf8");
  assert.match(src,/readWorkingCheckpoint\(\)\.then/);
  assert.match(src,/if\(!recoveryReady\|\|!recoveryWriteAllowedRef\.current\)return/);
  assert.match(src,/setStepState\(resume\)/);
  assert.match(src,/if\(step===6&&qcIssues\.length\)/);
  assert.match(src,/\[recoveryReady,project,clips,step,activeName\]/);
  assert.match(src,/window\.addEventListener\("beforeunload",guard\)/);
});
