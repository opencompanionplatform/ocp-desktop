/* Isolated native QA: actual Bible climb source and Nene walk source, no live user profile. */
const fs=require("node:fs"),path=require("node:path"),os=require("node:os"),assert=require("node:assert/strict"),{spawnSync}=require("node:child_process");
const arg=k=>process.argv.find(x=>x.startsWith("--"+k+"="))?.slice(k.length+3);
if(!process.versions.electron){
 const index=path.resolve(process.argv[2]),root=path.resolve(process.argv[3]);
 const dir=fs.mkdtempSync(path.join(os.tmpdir(),"ocp-studio-loop-qa-"));
 const dist=path.resolve(__dirname,"../../../desktop-shell/node_modules/electron/dist");
 const exe=["electron.exe","OCP-Desktop-Dev.exe"].map(n=>path.join(dist,n)).find(p=>fs.existsSync(p));
 const env={...process.env};delete env.ELECTRON_RUN_AS_NODE;
 const ret=spawnSync(exe,[__filename,"--qa-profile="+dir,"--index="+index,"--root="+root],{env,timeout:240000,windowsHide:true,encoding:"utf8"});
 const receipt=fs.existsSync(path.join(dir,"result.json"))?JSON.parse(fs.readFileSync(path.join(dir,"result.json"),"utf8")):{ok:false,error:String(ret.error??ret.stderr)};
 console.log(JSON.stringify(receipt));console.log("Evidence "+dir);
 assert.equal(ret.status,0,JSON.stringify(receipt));assert.equal(receipt.ok,true);
}else{
 const {app,BrowserWindow}=require("electron");
 const dir=arg("qa-profile"),index=arg("index"),root=arg("root");
 if(!dir||!path.basename(dir).startsWith("ocp-studio-loop-qa-")||!index||!root)throw Error("Invalid isolated QA args");
 app.setPath("userData",dir);app.disableHardwareAcceleration();
 const moduleUrl=file=>"data:text/javascript;base64,"+fs.readFileSync(path.resolve(__dirname,"../src/features/character/"+file),"base64");
 const recovery=moduleUrl("project-recovery.js"),fit=moduleUrl("subject-fit.js");
 let phase="startup";const results={};
 const save=value=>fs.writeFileSync(path.join(dir,"result.json"),JSON.stringify(value));
 app.whenReady().then(async()=>{
  const win=new BrowserWindow({show:false,width:1600,height:1000,webPreferences:{sandbox:true,contextIsolation:true,nodeIntegration:false,backgroundThrottling:false,partition:"persist:ocp-studio"}});
  const js=code=>win.webContents.executeJavaScript(code);
  const wait=async(check,ms=45000)=>{const until=Date.now()+ms;while(Date.now()<until){if(await js(check))return;await new Promise(r=>setTimeout(r,200));}throw Error("Timeout "+phase+" — "+(await js("document.body.innerText.slice(0,3000)")));};
  const has=t=>"Array.from(document.querySelectorAll('button')).some(b=>b.textContent.trim()==="+JSON.stringify(t)+"&&!b.disabled)";
  const click=t=>js("Array.from(document.querySelectorAll('button')).find(b=>b.textContent.trim()==="+JSON.stringify(t)+"&&!b.disabled)?.click()");
  const restart=()=>new Promise(resolve=>{win.webContents.once("did-finish-load",resolve);win.webContents.reload()});
  const checkpoint=code=>js("(async()=>{const m=await import("+JSON.stringify(recovery)+"),r=await m.readWorkingCheckpoint();"+code+"})()");
  const file=async(name,relative)=>{
   const data=fs.readFileSync(path.join(root,relative),"base64");
   await js("window.qaFiles["+JSON.stringify(name)+"]=new File([Uint8Array.from(atob("+JSON.stringify(data)+"),c=>c.charCodeAt(0))],"+JSON.stringify(path.basename(relative))+",{type:'video/mp4',lastModified:123});");
  };
  await win.loadFile(index);await wait('document.body.innerText.includes("Local checkpoint saved")');
  phase="seed Bible source";
  await js("window.qaFiles={}");
  await file("climb_up",path.join("Bible","16 climb_up.mp4"));await file("idle",path.join("Bible","1 idle.mp4"));
  await js("(async()=>{const m=await import("+JSON.stringify(recovery)+"),f=await import("+JSON.stringify(fit)+");const prev=await m.readWorkingCheckpoint();const ref={x:.226,y:0,width:683/1280,height:692/720,aspect:16/9,fitMode:'auto-standard'};const project={...prev.header.project,id:'character.bible-loop-qa',name:'Bible Loop QA',version:'1.0.1',descriptionEn:'Isolated QA',standardizationProfile:{enabled:true,referenceAnimation:'idle',placementMode:'locked-reference',lockedReference:ref,master:f.createLockedReferenceMaster(ref)}};const clips={...prev.clips};for(const n of ['idle','climb_up','climb_down']){const sourceFile=window.qaFiles[n==='climb_down'?'climb_up':n];clips[n]={...clips[n],sourceFile,sourceDuration:4.03,sourceWidth:1280,sourceHeight:720,duration:4,frames:[],targetFrames:48,targetFps:12,loop:true,reversePlayback:n==='climb_down',sheet:null,status:'imported',audio:{mode:'none'}};}await m.writeWorkingCheckpoint({sessionId:'loop-bible-qa',project,clips,step:2,activeName:'climb_up'});localStorage.setItem('ocp.animation-studio.project.v1',JSON.stringify({projectFileVersion:13,project,animations:{},recoverySessionId:'loop-bible-qa'}));})()");
  await restart();
  phase="Bible Auto Detect Loop";await wait(has("Auto Detect Loop"));await click("Auto Detect Loop");
  await wait(has("Auto Detect Loop")+'&&document.body.innerText.includes("Auto loop candidate")&&document.body.innerText.includes("Local checkpoint saved")',85000);
  results.bible=await checkpoint("const a=r.clips.climb_up,b=r.clips.climb_down;if(!a.loopWindow||!b.loopWindow||a.targetFrames!==b.targetFrames||JSON.stringify(a.loopWindow)!==JSON.stringify(b.loopWindow)||!b.reversePlayback||a.targetFrames>=48||a.targetFrames<8||a.loopWindow.seamRatio>1.35)throw Error(JSON.stringify({a:a.loopWindow,b:b.loopWindow}));return {window:a.loopWindow,frames:a.targetFrames,fps:a.targetFps,downLinked:true};");
  save({ok:false,phase,results});
  phase="Bible native loop preview";await click("Play Loop Preview");await wait('!!document.querySelector("img[alt=\\\"Loop timing preview\\\"]")',40000);await click("Stop Loop Preview");
  phase="Bake Climb Up";await click("Sample selected");
  await wait('document.body.innerText.includes("Sampled and composed climb_up as")&&document.body.innerText.includes("Local checkpoint saved")',85000);
  results.bible.bake=await checkpoint("const a=r.clips.climb_up;if(!a.readyFrame||a.frames.length!==a.targetFrames||a.sheet.columns*a.sheet.rows<a.frames.length+1||a.readyFrame===a.frames[0])throw Error('Missing independent ready pose');const im=await createImageBitmap(a.sheet.blob);const c=document.createElement('canvas');c.width=c.height=512;const ctx=c.getContext('2d');const i=a.frames.length;ctx.drawImage(im,i%a.sheet.columns*512,Math.floor(i/a.sheet.columns)*512,512,512,0,0,512,512);const actual=ctx.getImageData(0,0,512,512).data,ref=new Image();ref.src=a.readyFrame;await ref.decode();ctx.clearRect(0,0,512,512);ctx.drawImage(ref,0,0);const expected=ctx.getImageData(0,0,512,512).data;let mismatch=0;for(let q=0;q<actual.length;q++)if(actual[q]!==expected[q])mismatch++;if(mismatch)throw Error('Ready cell mismatch '+mismatch);return {frames:a.frames.length,readyCell:i,readyCellPixelMatch:true,sheetBytes:a.sheet.blob.size,scale:a.sourcePlacement.scale};");
  phase="Bake Climb Down";await js("(()=>{const s=Array.from(document.querySelectorAll('.studio-panel-heading select')).find(s=>Array.from(s.options).some(o=>o.value==='climb_down'));s.value='climb_down';s.dispatchEvent(new Event('change',{bubbles:true}));})()");
  await wait(has("Apply Selected"));await click("Apply Selected");
  await wait('document.body.innerText.includes("Sampled and composed climb_down as")&&document.body.innerText.includes("Local checkpoint saved")',85000);
  results.bible.reverse=await checkpoint("const a=r.clips.climb_up,b=r.clips.climb_down;if(a.frames.length!==b.frames.length||b.readyFrame||Math.abs(a.sourcePlacement.scale-b.sourcePlacement.scale)>1e-8)throw Error('Reverse count/scale');let exact=0;for(let i=0;i<a.frames.length;i++)if(a.frames[i]===b.frames[a.frames.length-1-i])exact++;if(exact!==a.frames.length)throw Error('Reverse frame bytes differ: '+exact+'/'+a.frames.length);return {frames:b.frames.length,exactReverse:exact,sheetBytes:b.sheet.blob.size};");
  phase="Checkpoint restart";await restart();await wait('document.body.innerText.includes("Local checkpoint saved")');
  results.bible.resumed=await checkpoint("const a=r.clips.climb_up,b=r.clips.climb_down;return Boolean(a.loopWindow&&a.readyFrame&&a.sheet&&b.sheet&&a.targetFrames===b.targetFrames);");if(!results.bible.resumed)throw Error("Loop checkpoint not restored");
  save({ok:false,phase,results});
  phase="Seed independent Nene source";await js("window.qaFiles={}");await file("walk_left",path.join("Nene","walking_left.mp4"));
  await js("(async()=>{const m=await import("+JSON.stringify(recovery)+"),prev=await m.readWorkingCheckpoint();const project={...prev.header.project,id:'character.nene-loop-qa',name:'Nene Loop QA',standardizationProfile:{enabled:false,placementMode:'auto-fit'}};const clips=Object.fromEntries(Object.entries(prev.clips).map(([n,c])=>[n,{...c,sourceFile:null,sourceDuration:0,frames:[],sheet:null,readyFrame:null,loopWindow:null,fullDuration:null,status:'missing'}]));clips.walk_left={...clips.walk_left,sourceFile:window.qaFiles.walk_left,sourceDuration:4.03,duration:4,targetFps:12,targetFrames:48,loop:true,reversePlayback:false,status:'imported'};await m.writeWorkingCheckpoint({sessionId:'loop-nene-qa',project,clips,step:2,activeName:'walk_left'});localStorage.setItem('ocp.animation-studio.project.v1',JSON.stringify({projectFileVersion:13,project,animations:{},recoverySessionId:'loop-nene-qa'}));})()");
  await restart();phase="Nene Auto Detect Loop";await wait(has("Auto Detect Loop"));await click("Auto Detect Loop");
  await wait(has("Auto Detect Loop")+'&&(document.body.innerText.includes("Auto loop candidate")||document.body.innerText.includes("No reliable seamless loop detected"))&&document.body.innerText.includes("Local checkpoint saved")',85000);
  results.nene=await checkpoint("const a=r.clips.walk_left;return {window:a.loopWindow??null,frames:a.targetFrames,source:a.sourceFile.name,unchangedIfWeak:!a.loopWindow?a.targetFrames===48:true};");if(!results.nene.unchangedIfWeak)throw Error("Weak detection altered Nene");
  phase="Nene manual range and reset";
  if(results.nene.window){await click("Reset Loop Range");await wait('document.body.innerText.includes("No loop range selected")&&document.body.innerText.includes("Local checkpoint saved")');}
  await js("(()=>{const labels=Array.from(document.querySelectorAll('label'));for(const [label,value] of [['Loop Start (s)','0.5'],['Loop End (s)','1.75']]){const el=labels.find(x=>x.textContent.trim()===label)?.querySelector('input');if(!el)throw Error('Loop input missing '+label);Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(el,value);el.dispatchEvent(new Event('input',{bubbles:true}));}})()");
  await wait(has("Apply Loop Range"));await click("Apply Loop Range");
  await wait('document.body.innerText.includes("Manual range")&&document.body.innerText.includes("Local checkpoint saved")');
  results.nene.manual=await checkpoint("const a=r.clips.walk_left;if(a.loopWindow?.start!==.5||a.loopWindow?.end!==1.75||a.targetFrames!==15)throw Error('Manual range mismatch '+JSON.stringify(a.loopWindow));return true;");
  await click("Reset Loop Range");
  await wait('document.body.innerText.includes("No loop range selected")&&document.body.innerText.includes("Local checkpoint saved")');
  results.nene.reset=await checkpoint("const a=r.clips.walk_left;if(a.loopWindow||a.duration!==4||a.targetFrames!==48)throw Error('Full range not restored');return true;");
  save({ok:true,results});win.destroy();app.exit(0);
 }).catch(err=>{save({ok:false,phase,error:String(err),results});app.exit(1)});
}