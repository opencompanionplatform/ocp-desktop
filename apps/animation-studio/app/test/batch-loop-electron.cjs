/* Native verification of the Sample all imported UI using original local videos.
   Never opens or modifies the live user's project/profile. */
const fs=require("node:fs"),path=require("node:path"),os=require("node:os"),assert=require("node:assert/strict"),{spawnSync}=require("node:child_process");
const arg=k=>process.argv.find(x=>x.startsWith("--"+k+"="))?.slice(k.length+3);
if(!process.versions.electron){
 const index=path.resolve(process.argv[2]),root=path.resolve(process.argv[3]);
 const dir=fs.mkdtempSync(path.join(os.tmpdir(),"ocp-studio-batch-loop-qa-"));
 const dist=path.resolve(__dirname,"../../../desktop-shell/node_modules/electron/dist");
 const exe=["electron.exe","OCP-Desktop-Dev.exe"].map(n=>path.join(dist,n)).find(p=>fs.existsSync(p));
 const env={...process.env};delete env.ELECTRON_RUN_AS_NODE;
 const ret=spawnSync(exe,[__filename,"--qa-profile="+dir,"--index="+index,"--root="+root],{env,timeout:300000,windowsHide:true,encoding:"utf8"});
 const receipt=fs.existsSync(path.join(dir,"result.json"))?JSON.parse(fs.readFileSync(path.join(dir,"result.json"),"utf8")):{ok:false,error:String(ret.error??ret.stderr)};
 console.log(JSON.stringify(receipt));console.log("Evidence "+dir);
 assert.equal(ret.status,0,JSON.stringify(receipt));assert.equal(receipt.ok,true);
}else{
 const {app,BrowserWindow}=require("electron"),dir=arg("qa-profile"),index=arg("index"),root=arg("root");
 if(!dir||!path.basename(dir).startsWith("ocp-studio-batch-loop-qa-")||!index||!root)throw Error("Invalid isolated QA args");
 app.setPath("userData",dir);app.disableHardwareAcceleration();
 const moduleUrl=file=>"data:text/javascript;base64,"+fs.readFileSync(path.resolve(__dirname,"../src/features/character/"+file),"base64");
 const recovery=moduleUrl("project-recovery.js"),fit=moduleUrl("subject-fit.js");
 let phase="startup";const results={};
 const save=value=>fs.writeFileSync(path.join(dir,"result.json"),JSON.stringify(value));
 app.whenReady().then(async()=>{
  const win=new BrowserWindow({show:false,width:1600,height:1000,webPreferences:{sandbox:true,contextIsolation:true,nodeIntegration:false,backgroundThrottling:false,partition:"persist:ocp-studio"}});
  const js=code=>win.webContents.executeJavaScript(code);
  const wait=async(check,ms=45000)=>{const until=Date.now()+ms;while(Date.now()<until){if(await js(check))return;await new Promise(r=>setTimeout(r,200));}throw Error("Timeout "+phase+" — "+(await js("document.body.innerText.slice(0,2500)")));};
  const button=t=>"Array.from(document.querySelectorAll('button')).find(b=>b.textContent.trim()==="+JSON.stringify(t)+")";
  const click=t=>js(button(t)+"?.click()");
  const restart=()=>new Promise(resolve=>{win.webContents.once("did-finish-load",resolve);win.webContents.reload()});
  const checkpoint=code=>js("(async()=>{const m=await import("+JSON.stringify(recovery)+"),r=await m.readWorkingCheckpoint();"+code+"})()");
  const file=async(name,relative)=>{
   const data=fs.readFileSync(path.join(root,relative),"base64");
   await js("window.qaFiles["+JSON.stringify(name)+"]=new File([Uint8Array.from(atob("+JSON.stringify(data)+"),c=>c.charCodeAt(0))],"+JSON.stringify(path.basename(relative))+",{type:'video/mp4',lastModified:123});");
  };
  await win.loadFile(index);await wait('document.body.innerText.includes("Local checkpoint saved")');
  phase="Seed Bible";
  await js("window.qaFiles={}");
  await file("climb_up",path.join("Bible","16 climb_up.mp4"));await file("idle",path.join("Bible","1 idle.mp4"));await file("appear",path.join("Bible","2 appear.mp4"));
  await js("(async()=>{const m=await import("+JSON.stringify(recovery)+"),f=await import("+JSON.stringify(fit)+");const prev=await m.readWorkingCheckpoint();const ref={x:.226,y:0,width:683/1280,height:692/720,aspect:16/9,fitMode:'auto-standard'};const project={...prev.header.project,id:'character.bible-batch-qa',name:'Bible Batch QA',version:'1.0.1',descriptionEn:'Isolated QA',standardizationProfile:{enabled:true,referenceAnimation:'idle',placementMode:'locked-reference',lockedReference:ref,master:f.createLockedReferenceMaster(ref)}};const clips={...prev.clips};for(const n of ['idle','climb_up','climb_down','appear']){const sourceFile=window.qaFiles[n==='climb_down'?'climb_up':n];clips[n]={...clips[n],sourceFile,sourceDuration:4.03,sourceWidth:1280,sourceHeight:720,duration:4,frames:[],targetFrames:n==='idle'?32:48,targetFps:n==='idle'?8:12,loop:n!=='appear',reversePlayback:n==='climb_down',sheet:null,loopWindow:null,loopBatchMode:n==='idle'?'manual-full':null,status:'imported',audio:{mode:'none',reviewed:true}};}await m.writeWorkingCheckpoint({sessionId:'batch-bible-qa',project,clips,step:2,activeName:'climb_up'});localStorage.setItem('ocp.animation-studio.project.v1',JSON.stringify({projectFileVersion:13,project,animations:{},recoverySessionId:'batch-bible-qa'}));})()");
  await restart();
  phase="Bible Sample all imported";
  await wait(button("Sample all imported")+"&&!"+button("Sample all imported")+".disabled");await click("Sample all imported");
  await wait('document.body.innerText.includes("Sampled and composed 4/4 animation sheet(s).")&&document.body.innerText.includes("Local checkpoint saved")',165000);
  results.bible=await checkpoint("const a=r.clips.climb_up,b=r.clips.climb_down,c=r.clips.appear,d=r.clips.idle;if(!a.sheet||!b.sheet||!c.sheet||!d.sheet||!a.loopWindow||!b.loopWindow||!a.readyFrame||b.readyFrame||a.frames.length!==b.frames.length||a.frames.length>=48||JSON.stringify(a.loopWindow)!==JSON.stringify(b.loopWindow)||c.loopWindow||c.targetFrames!==48||d.loopWindow||d.targetFrames!==32||d.loopBatchMode!=='manual-full')throw Error('Batch output invalid');let exact=0;for(let i=0;i<a.frames.length;i++)if(a.frames[i]===b.frames[a.frames.length-1-i])exact++;if(exact!==a.frames.length)throw Error('Reverse frame bytes differ: '+exact);return {autoRange:a.loopWindow,frames:a.frames.length,exactReverse:exact,readyCell:a.frames.length,oneShotFrames:c.frames.length,manualFullFrames:d.frames.length,sheets:4};");
  save({ok:false,phase,results});
  await restart();await wait('document.body.innerText.includes("Local checkpoint saved")');
  results.bible.resumed=await checkpoint("return Boolean(r.clips.climb_up.loopWindow&&r.clips.climb_up.readyFrame&&r.clips.climb_down.sheet&&r.clips.appear.sheet&&r.clips.idle.loopBatchMode==='manual-full');");
  if(!results.bible.resumed)throw Error("Batch checkpoint not restored");
  phase="Seed independent Nene";
  await js("window.qaFiles={}");await file("walk_left",path.join("Nene","walking_left.mp4"));await file("walk_right",path.join("Nene","walking_right.mp4"));
  await js("(async()=>{const m=await import("+JSON.stringify(recovery)+"),prev=await m.readWorkingCheckpoint();const project={...prev.header.project,id:'character.nene-batch-qa',name:'Nene Batch QA',standardizationProfile:{enabled:false,placementMode:'auto-fit'}};const clips=Object.fromEntries(Object.entries(prev.clips).map(([n,c])=>[n,{...c,sourceFile:null,sourceDuration:0,frames:[],sheet:null,readyFrame:null,loopWindow:null,fullDuration:null,loopBatchMode:null,loopBatchWarning:'',status:'missing'}]));for(const n of ['walk_left','walk_right'])clips[n]={...clips[n],sourceFile:window.qaFiles[n],sourceDuration:4.03,duration:n==='walk_right'?1.25:4,targetFps:12,targetFrames:n==='walk_right'?15:48,loop:true,reversePlayback:false,loopWindow:n==='walk_right'?{start:.5,end:1.75,mode:'manual'}:null,fullDuration:n==='walk_right'?4:null,status:'imported',audio:{mode:'none',reviewed:true}};await m.writeWorkingCheckpoint({sessionId:'batch-nene-qa',project,clips,step:2,activeName:'walk_left'});localStorage.setItem('ocp.animation-studio.project.v1',JSON.stringify({projectFileVersion:13,project,animations:{},recoverySessionId:'batch-nene-qa'}));})()");
  await restart();phase="Nene Sample all imported";await wait(button("Sample all imported")+"&&!"+button("Sample all imported")+".disabled");await click("Sample all imported");
  await wait('document.body.innerText.includes("Sampled and composed 2/2 animation sheet(s).")&&document.body.innerText.includes("Local checkpoint saved")',110000);
  results.nene=await checkpoint("const a=r.clips.walk_left,b=r.clips.walk_right;if(!a.sheet||!b.sheet||!a.loopWindow||a.loopWindow.mode!=='auto'||b.loopWindow?.mode!=='manual'||b.loopWindow.start!==.5||b.loopWindow.end!==1.75||b.frames.length!==15)throw Error('Nene batch output invalid '+JSON.stringify([a.loopWindow,b.loopWindow]));return {autoRange:a.loopWindow,autoFrames:a.frames.length,manualRange:b.loopWindow,manualFrames:b.frames.length,sheets:2};");
  save({ok:true,results});win.destroy();app.exit(0);
 }).catch(err=>{save({ok:false,phase,error:String(err),results});app.exit(1)});
}
