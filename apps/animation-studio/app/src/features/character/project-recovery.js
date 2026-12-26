// Local-only working recovery; exported .ocp-project.json remains a portable settings file.
// One atomic checkpoint per browser origin / Desktop profile. Blob/File bytes never leave the device.
const DB_NAME = "ocp-studio-character-recovery-v1";
const STORE = "checkpoint";
const HEADER = "header";
const CLIP_PREFIX = "clip:";
const SCHEMA = 1;

function requestValue(request) {
  return new Promise((resolve,reject)=>{
    request.onsuccess=()=>resolve(request.result);
    request.onerror=()=>reject(request.error??new Error("Checkpoint request failed"));
  });
}
function transactionDone(tx) {
  return new Promise((resolve,reject)=>{
    tx.oncomplete=()=>resolve();
    tx.onabort=()=>reject(tx.error??new Error("Checkpoint transaction aborted"));
    tx.onerror=()=>reject(tx.error??new Error("Checkpoint transaction failed"));
  });
}
async function openDb(factory=globalThis.indexedDB) {
  if(!factory) throw new Error("Local checkpoint storage is unavailable");
  const request=factory.open(DB_NAME,1);
  request.onupgradeneeded=()=>{if(!request.result.objectStoreNames.contains(STORE))request.result.createObjectStore(STORE);};
  return await requestValue(request);
}
export function createRecoverySessionId() {
  return globalThis.crypto?.randomUUID?.()??`studio-${Date.now()}-${Math.random().toString(36).slice(2)}`;
}
function isFile(value) {return value instanceof Blob&&value.size>0&&typeof value.name==="string";}
function isBlob(value) {return value instanceof Blob&&value.size>0;}
function isFrame(value) {return typeof value==="string"&&/^data:image\/(?:png|webp|jpeg);base64,/.test(value);}
export function clipForCheckpoint(clip) {
  const {sourceUrl, sheet, audio, ...data}=clip;
  return {...data,sourceFile:isFile(clip.sourceFile)?clip.sourceFile:null,
    audio:audio?{...audio,externalFile:isFile(audio.externalFile)?audio.externalFile:null,externalUrl:""}:null,
    sheet:sheet?{blob:sheet.blob,columns:sheet.columns,rows:sheet.rows}:null};
}
export function restoreCheckpointClip(record, makeUrl=blob=>URL.createObjectURL(blob)) {
  if(!record||typeof record.name!=="string"||!Array.isArray(record.frames)||record.frames.length>64||!record.frames.every(isFrame)||(record.readyFrame!=null&&(!isFrame(record.readyFrame)||record.frames.length>=64)))
    throw new Error("Invalid saved animation checkpoint");
  const sourceFile=isFile(record.sourceFile)?record.sourceFile:null;
  const audio=record.audio?{...record.audio,externalFile:isFile(record.audio.externalFile)?record.audio.externalFile:null,externalUrl:""}:null;
  if(audio?.externalFile)audio.externalUrl=makeUrl(audio.externalFile);
  const sheet=record.sheet&&isBlob(record.sheet.blob)&&Number.isInteger(record.sheet.columns)&&Number.isInteger(record.sheet.rows)&&
    record.sheet.columns>0&&record.sheet.rows>0&&record.sheet.columns*record.sheet.rows>=record.frames.length+(record.readyFrame?1:0)&&record.frames.length
    ?{...record.sheet,sheetUrl:makeUrl(record.sheet.blob)}:null;
  return {...record,sourceFile,sourceUrl:sourceFile?makeUrl(sourceFile):"",audio,sheet,
    status:sheet?"ready":record.frames.length?"sampled":sourceFile?"imported":"missing"};
}
export function validateCheckpointHeader(header) {
  return Boolean(header?.schema===SCHEMA&&typeof header.sessionId==="string"&&header.sessionId&&
    typeof header.project?.id==="string"&&typeof header.project?.version==="string"&&
    typeof header.project?.name==="string"&&Array.isArray(header.clipNames)&&header.clipNames.length<=256&&
    new Set(header.clipNames).size===header.clipNames.length&&header.clipNames.includes("idle")&&
    header.clipNames.every(n=>typeof n==="string"&&/^[a-z0-9_]{1,64}$/.test(n))&&
    Number.isInteger(header.step)&&header.step>=0&&header.step<=6);
}
export function checkpointMatchesLocal(header, metadata) {
  if(!metadata)return true;
  if(metadata.recoverySessionId)return header.sessionId===metadata.recoverySessionId;
  return header.project.id===metadata.project?.id&&header.project.version===metadata.project?.version;
}
export function recoverStep(header, clips, standardNames) {
  const requested=header.step, p=header.project;
  if(!/^character\.[a-z0-9]+(?:-[a-z0-9]+)*$/.test(p.id)||!/^\d+\.\d+\.\d+$/.test(p.version)||
     !p.name.trim()||!String(p.descriptionEn??"").trim()&&!String(p.descriptionTh??"").trim())return 0;
  const all=Object.values(clips), started=all.filter(c=>c.sourceFile||c.frames.length||c.sheet);
  if(requested<=1)return requested;
  if(!started.some(c=>c.sourceFile))return 1;
  if(requested>=3&&!started.some(c=>c.frames.length))return 2;
  if(requested>=5&&started.some(c=>c.frames.length&&!c.sheet))return 4;
  if(requested>=6&&(standardNames.some(n=>!clips[n]?.sourceFile||!clips[n]?.sheet||
     clips[n].frames.length!==clips[n].targetFrames)||started.some(c=>c.cleanupDirty||!c.sourceFile||!c.sheet||c.sourcePlacement?.lockedOverflow)))return 5;
  return requested;
}
export async function readWorkingCheckpoint(factory=globalThis.indexedDB) {
  const db=await openDb(factory);
  try {
    const tx=db.transaction(STORE,"readonly");
    const done=transactionDone(tx);
    let rows;
    try{rows=await requestValue(tx.objectStore(STORE).getAll());await done;}
    catch(error){await done.catch(()=>{});throw error;}
    const header=rows.find(r=>r?.kind==="header");
    if(!header)return null;
    if(!validateCheckpointHeader(header))throw new Error("Local checkpoint header is invalid");
    const table=new Map(rows.filter(r=>r?.kind==="clip").map(r=>[r.name,r]));
    const clips=Object.create(null);
    for(const name of header.clipNames){
      const row=table.get(name);
      if(!row||row.sessionId!==header.sessionId||row.clip?.name!==name)throw new Error("Local checkpoint is incomplete");
      clips[name]=row.clip;
    }
    return {header,clips};
  } finally {db.close();}
}
export async function writeWorkingCheckpoint(state, previous=null, factory=globalThis.indexedDB) {
  const header={kind:"header",schema:SCHEMA,sessionId:state.sessionId,savedAt:new Date().toISOString(),
    project:state.project,step:state.step,activeName:state.activeName,clipNames:Object.keys(state.clips)};
  if(!validateCheckpointHeader(header))throw new Error("Invalid checkpoint state");
  const db=await openDb(factory);
  try {
    const tx=db.transaction(STORE,"readwrite"), done=transactionDone(tx), store=tx.objectStore(STORE);
    const same=previous?.sessionId===state.sessionId;
    try {
      if(!same)store.clear();
      else for(const name of Object.keys(previous.clips))if(!Object.hasOwn(state.clips,name))store.delete(CLIP_PREFIX+name);
      for(const [name,clip] of Object.entries(state.clips)){
        if(!same||previous.clips[name]!==clip)store.put({kind:"clip",sessionId:state.sessionId,name,clip:clipForCheckpoint(clip)},CLIP_PREFIX+name);
      }
      store.put(header,HEADER);
    } catch(error){tx.abort();await done.catch(()=>{});throw error;}
    await done;
    return header;
  } finally {db.close();}
}
// Serialize transactions and coalesce incoming React updates. A previous commit is
// kept usable even if the app closes or the next write runs out of disk space.
export function createCheckpointWriter(write=writeWorkingCheckpoint,onStatus=()=>{}) {
  let pending=null,running=null,previous=null;
  async function drain(){
    let result;
    try{
      while(pending){
        const state=pending;pending=null;
        try{result=await write(state,previous);previous=state;}
        catch(error){previous=null;if(!pending)throw error;}
      }
      running=null;onStatus("saved",result);return result;
    }catch(error){running=null;onStatus("error",error);throw error;}
  }
  return {
    seed(state){previous=state;},
    isSaving(){return Boolean(running||pending);},
    save(state){
      pending=state;
      if(!running){
        onStatus("saving");
        running=drain();
      }
      return running;
    }
  };
}
