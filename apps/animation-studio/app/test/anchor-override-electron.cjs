/* Isolated Studio renderer smoke using authorized local Bible MP4s.
 * Native Node: node test/anchor-override-electron.cjs <isolated built index.html> <Bible folder>
 */
const fs=require("node:fs"),path=require("node:path"),os=require("node:os"),assert=require("node:assert/strict");
const {spawnSync}=require("node:child_process");
const arg=k=>process.argv.find(x=>x.startsWith("--"+k+"="))?.slice(k.length+3);
if(!process.versions.electron){
  const index=path.resolve(process.argv[2]),bible=path.resolve(process.argv[3]);
  assert.ok(fs.existsSync(index)&&fs.existsSync(path.join(bible,"2 appear.mp4")));
  const dir=fs.mkdtempSync(path.join(os.tmpdir(),"ocp-studio-anchor-qa-"));
  const dist=path.resolve(__dirname,"../../../desktop-shell/node_modules/electron/dist");
  const exe=["electron.exe","OCP-Desktop-Dev.exe"].map(n=>path.join(dist,n)).find(p=>fs.existsSync(p));
  const env={...process.env};delete env.ELECTRON_RUN_AS_NODE;
  const ret=spawnSync(exe,[__filename,"--qa-profile="+dir,"--index="+index,"--bible="+bible],{env,timeout:48000,windowsHide:true,encoding:"utf8"});
  const receipt=fs.existsSync(path.join(dir,"result.json"))?JSON.parse(fs.readFileSync(path.join(dir,"result.json"),"utf8")):{ok:false,error:String(ret.error??ret.stderr)};
  console.log(JSON.stringify(receipt));console.log("Evidence "+dir);
  assert.equal(ret.status,0,JSON.stringify(receipt));assert.equal(receipt.ok,true);
}else{
  const {app,BrowserWindow}=require("electron");
  const dir=arg("qa-profile"),index=arg("index"),bible=arg("bible");
  if(!dir||!path.basename(dir).startsWith("ocp-studio-anchor-qa-")||!index||!bible)throw Error("Invalid isolated QA args");
  app.setPath("userData",dir);app.disableHardwareAcceleration();
  const mod=source=>"data:text/javascript;base64,"+fs.readFileSync(path.resolve(__dirname,"../src/features/character/"+source),"base64");
  const recovery=mod("project-recovery.js"),fit=mod("subject-fit.js");
  const idle=fs.readFileSync(path.join(bible,"1 idle.mp4"),"base64"),appear=fs.readFileSync(path.join(bible,"2 appear.mp4"),"base64");
  let phase="startup";
  app.whenReady().then(async()=>{
    const win=new BrowserWindow({show:false,width:1600,height:1000,webPreferences:{sandbox:true,contextIsolation:true,nodeIntegration:false,backgroundThrottling:false,partition:"persist:ocp-studio"}});
    const js=code=>win.webContents.executeJavaScript(code);
    const waitUntil=async(check,ms=12000)=>{const end=Date.now()+ms;while(Date.now()<end){if(await js(check))return;await new Promise(r=>setTimeout(r,150));}throw Error("Timeout: "+phase);};
    await win.loadFile(index);
    phase="initial local checkpoint";
    await waitUntil('document.body.innerText.includes("Local checkpoint saved")||document.body.innerText.includes("บันทึกความคืบหน้าแล้ว")');
    phase="seed real source files";
    await js(`(async()=>{
      const m=await import(${JSON.stringify(recovery)}),f=await import(${JSON.stringify(fit)});
      const prev=await m.readWorkingCheckpoint();if(!prev)throw Error("No initial checkpoint");
      const master={x:.224,y:0,width:.536,height:.966,aspect:16/9,fitMode:"auto-standard"};
      const project={...prev.header.project,id:"character.bible-qa",name:"Bible QA",version:"1.0.1",descriptionEn:"Isolated QA",
        standardizationProfile:{enabled:true,referenceAnimation:"idle",placementMode:"locked-reference",lockedReference:master,master:f.createLockedReferenceMaster(master)}};
      const makeFile=(data,name)=>new File([Uint8Array.from(atob(data),c=>c.charCodeAt(0))],name,{type:"video/mp4"});
      const png="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a9xUAAAAASUVORK5CYII=";
      const blob=await (await fetch(png)).blob();
      const clips={...prev.clips};
      clips.idle={...clips.idle,sourceFile:makeFile(${JSON.stringify(idle)},"1 idle.mp4"),sourceDuration:4,sourceWidth:1280,sourceHeight:720,duration:4,frames:[png],targetFrames:8,sheet:{blob,columns:4,rows:2},status:"ready"};
      clips.appear={...clips.appear,sourceFile:makeFile(${JSON.stringify(appear)},"2 appear.mp4"),sourceDuration:4,sourceWidth:1280,sourceHeight:720,duration:4,frames:[png],targetFrames:8,targetFps:12,sheet:null,status:"sampled"};
      await m.writeWorkingCheckpoint({sessionId:"anchor-qa",project,clips,step:3,activeName:"appear"});
      localStorage.setItem("ocp.animation-studio.project.v1",JSON.stringify({projectFileVersion:13,project,animations:{},recoverySessionId:"anchor-qa"}));
    })()`);
    phase="restore real Appear video";
    await new Promise(resolve=>{win.webContents.once("did-finish-load",resolve);win.webContents.reload();});
    const hasButton=text=>`Array.from(document.querySelectorAll("button")).some(b=>b.textContent.trim()===${JSON.stringify(text)}&&!b.disabled)`;
    const click=text=>js(`Array.from(document.querySelectorAll("button")).find(b=>b.textContent.trim()===${JSON.stringify(text)}&&!b.disabled)?.click()`);
    await waitUntil(hasButton("Adjust this animation border"));
    phase="adjust selected border";
    await click("Adjust this animation border");
    await waitUntil('document.querySelectorAll("[data-resize-handle]").length===8');
    // Move via renderer user input, not by calling React internals.
    await js('document.querySelector("[data-resize-handle=se]").scrollIntoView({block:"center"})');
    const pt=await js('(()=>{const r=document.querySelector("[data-resize-handle=se]").getBoundingClientRect();return {x:Math.round(r.x+r.width/2),y:Math.round(r.y+r.height/2)}})()');
    if(pt.x>0&&pt.y>0){
      win.webContents.debugger.attach("1.3");
      const mouse=(type,x,y,buttons,button="none")=>win.webContents.debugger.sendCommand("Input.dispatchMouseEvent",{type,x,y,buttons,button,clickCount:1});
      await mouse("mousePressed",pt.x,pt.y,1,"left");
      await mouse("mouseMoved",pt.x-7,pt.y-7,1);
      await mouse("mouseReleased",pt.x-7,pt.y-7,0,"left");
      win.webContents.debugger.detach();
    }
    phase="apply selected real clip";
    await click("Apply Selected");
    await waitUntil('document.body.innerText.includes("Applied selected animation:")&&document.body.innerText.includes("Local checkpoint saved")',25000);
    phase="validate committed selected override";
    const receipt=await js(`(async()=>{
      const m=await import(${JSON.stringify(recovery)}),r=await m.readWorkingCheckpoint();
      const i=r.clips.idle,a=r.clips.appear;const ref=r.header.project.standardizationProfile.lockedReference;
      if(ref.width!==.536||ref.height!==.966||i.frames.length!==1||!i.sheet||i.clean.anchorOverride)throw Error("Master or Idle was modified");
      if(!a.clean.anchorOverride||!a.sourcePlacement.animationOverride||a.frames.length!==8||!a.sheet?.blob?.size)throw Error("Selected clip did not persist");
      if(Math.abs(a.clean.anchorOverride.width-ref.width)<.0001&&Math.abs(a.clean.anchorOverride.height-ref.height)<.0001)throw Error("Resize did not change the local border");
      return {ok:true,masterUnchanged:true,idleUnchanged:true,appearanceFrames:a.frames.length,sheetBytes:a.sheet.blob.size,localReference:a.clean.anchorOverride,checkpointRestored:true};
    })()`);
    phase="reset only selected clip to master";
    await click("Reset to Master");
    await waitUntil('document.body.innerText.includes("Reset to Master:")&&document.body.innerText.includes("Local checkpoint saved")',20000);
    const reset=await js(`(async()=>{
      const m=await import(${JSON.stringify(recovery)}),r=await m.readWorkingCheckpoint(),a=r.clips.appear,i=r.clips.idle;
      if(a.clean.anchorOverride!==null||a.clean.anchorScale!==1||a.clean.offsetX!==0||a.clean.offsetY!==0||a.sourcePlacement.animationOverride||a.frames.length!==8||!a.sheet?.blob?.size||i.frames.length!==1||!i.sheet||r.header.project.standardizationProfile.lockedReference.width!==.536)throw Error("Reset failed or modified another clip");
      return true;
    })()`);
    receipt.resetToMaster=reset;
    fs.writeFileSync(path.join(dir,"result.json"),JSON.stringify(receipt));win.destroy();app.exit(0);
  }).catch(err=>{fs.writeFileSync(path.join(dir,"result.json"),JSON.stringify({ok:false,phase,error:String(err)}));app.exit(1);});
}
