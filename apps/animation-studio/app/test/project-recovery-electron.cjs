/* Isolated native Electron regression: actual IndexedDB across two processes.
 * Run from Studio app with native Node: node test/project-recovery-electron.cjs
 * Does not open or modify the user's regular Studio profile.
 */
const fs=require("node:fs"), path=require("node:path"), os=require("node:os"), assert=require("node:assert/strict");
const {spawnSync}=require("node:child_process");
const arg=name=>process.argv.find(x=>x.startsWith("--"+name+"="))?.split("=").slice(1).join("=");
if(!process.versions.electron){
  const dir=fs.mkdtempSync(path.join(os.tmpdir(),"ocp-studio-resume-qa-"));
  fs.writeFileSync(path.join(dir,"qa.html"),"<!doctype html><title>Local checkpoint QA</title>");
  const dist=path.resolve(__dirname,"../../../desktop-shell/node_modules/electron/dist");
  const exe=["electron.exe","OCP-Desktop-Dev.exe"].map(n=>path.join(dist,n)).find(p=>fs.existsSync(p));
  assert.ok(exe,"Electron executable missing");
  const env={...process.env};delete env.ELECTRON_RUN_AS_NODE;
  for(const phase of ["write","read"]){
    const ret=spawnSync(exe,[__filename,"--recovery-phase="+phase,"--qa-profile="+dir],{env,timeout:25000,windowsHide:true,encoding:"utf8"});
    if(ret.status!==0)throw Error("Electron "+phase+" failed: "+(ret.error?.message??ret.stderr??ret.status));
    const receipt=JSON.parse(fs.readFileSync(path.join(dir,phase+".json"),"utf8"));
    assert.equal(receipt.ok,true,JSON.stringify(receipt));console.log(JSON.stringify(receipt));
  }
  console.log("NATIVE_CHECKPOINT_RESTART=PASS "+dir);
}else{
  const {app,BrowserWindow}=require("electron");
  const dir=arg("qa-profile"),phase=arg("recovery-phase");
  if(!dir||!["write","read"].includes(phase)||!path.basename(dir).startsWith("ocp-studio-resume-qa-"))throw Error("Invalid isolated QA arguments");
  app.setPath("userData",dir);app.disableHardwareAcceleration();
  const source=fs.readFileSync(path.resolve(__dirname,"../src/features/character/project-recovery.js"),"utf8");
  const moduleUrl="data:text/javascript;base64,"+Buffer.from(source).toString("base64");
  app.whenReady().then(async()=>{
    const win=new BrowserWindow({show:false,webPreferences:{sandbox:true,contextIsolation:true,nodeIntegration:false,backgroundThrottling:false,partition:"persist:ocp-studio"}});
    await win.loadFile(path.join(dir,"qa.html"));
    const result=await win.webContents.executeJavaScript(`(async()=>{
      const m=await import(${JSON.stringify(moduleUrl)});
      const p={id:"character.bible",version:"1.0.1",name:"Bible",descriptionEn:"QA fixture"};
      const png="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a9xUAAAAASUVORK5CYII=";
      const mk=name=>({name,sourceFile:new File([new Uint8Array([1,2,3,4])],name+".mp4",{type:"video/mp4",lastModified:1234}),
        sourceUrl:"blob:stale",frames:[png],targetFrames:1,clean:{strength:1},sourcePlacement:{standardized:true,lockedReference:true},
        sheet:{blob:new Blob([new Uint8Array([5,6,7])],{type:"image/png"}),sheetUrl:"blob:stale",columns:4,rows:2},
        audio:{mode:"external",externalFile:new File([new Uint8Array([8,9])],"fx.ogg",{type:"audio/ogg"}),externalUrl:"blob:stale",reviewed:true}});
      if(${JSON.stringify(phase)}==="write"){
        const clips={idle:mk("idle"),walk_left:mk("walk_left")};
        let state={sessionId:"native-recovery-test",project:p,clips,step:5,activeName:"walk_left"};
        await m.writeWorkingCheckpoint(state);
        const next={...state,step:6};
        await m.writeWorkingCheckpoint(next,state);
        return {ok:true,phase:"write",step:7,storedClips:2};
      }
      const saved=await m.readWorkingCheckpoint();
      if(!saved||saved.header.step!==6||saved.header.activeName!=="walk_left")throw Error("Workflow not restored");
      const clips=Object.fromEntries(Object.entries(saved.clips).map(([k,v])=>[k,m.restoreCheckpointClip(v)]));
      const c=clips.idle;
      const check=await Promise.all([c.sourceFile.arrayBuffer(),c.sheet.blob.arrayBuffer(),c.audio.externalFile.arrayBuffer()]);
      const bytes=check.map(v=>Array.from(new Uint8Array(v)).join(","));
      if(bytes.join("|")!=="1,2,3,4|5,6,7|8,9"||c.frames[0]!==png||c.sourceFile.name!=="idle.mp4"||c.sourceFile.lastModified!==1234||!c.audio.reviewed)throw Error("Media or metadata changed");
      if(!c.sourceUrl.startsWith("blob:")||c.sourceUrl==="blob:stale"||m.recoverStep(saved.header,clips,["idle","walk_left"])!==6)throw Error("Recovery invalid");
      // A new project transaction replaces only the old active checkpoint.
      await m.writeWorkingCheckpoint({sessionId:"other",project:{...p,id:"character.other"},clips:{idle:mk("idle")},step:1,activeName:"idle"});
      const fresh=await m.readWorkingCheckpoint();
      if(fresh.header.sessionId!=="other"||Object.keys(fresh.clips).join(",")!=="idle")throw Error("Stale project leaked");
      return {ok:true,phase:"read",restoredStep:7,restoredAnimation:"walk_left",sourceBytes:4,sheetBytes:3,sfxBytes:2,staleProjectIsolation:"PASS"};
    })()`);
    fs.writeFileSync(path.join(dir,phase+".json"),JSON.stringify(result));
    win.destroy();app.exit(0);
  }).catch(err=>{fs.writeFileSync(path.join(dir,phase+".json"),JSON.stringify({ok:false,error:String(err)}));app.exit(1);});
}
