/* Native Electron regression. Reads only local authorized Bible MP4s and writes an isolated QA checkpoint.
 * node test/auto-anchor-fx-electron.cjs <isolated index.html> <Bible folder>
 */
const fs=require("node:fs"),path=require("node:path"),os=require("node:os"),assert=require("node:assert/strict");
const {spawnSync}=require("node:child_process");
const arg=k=>process.argv.find(x=>x.startsWith("--"+k+"="))?.slice(k.length+3);
const names={idle:"1 idle.mp4",hang:"18 hang.mp4",appear:"2 appear.mp4",disappear:"3 disappear.mp4"};
if(!process.versions.electron){
  const index=path.resolve(process.argv[2]),bible=path.resolve(process.argv[3]);
  assert.ok(fs.existsSync(index)&&Object.values(names).every(n=>fs.existsSync(path.join(bible,n))));
  const dir=fs.mkdtempSync(path.join(os.tmpdir(),"ocp-studio-auto-anchor-qa-"));
  const dist=path.resolve(__dirname,"../../../desktop-shell/node_modules/electron/dist");
  const exe=["electron.exe","OCP-Desktop-Dev.exe"].map(n=>path.join(dist,n)).find(p=>fs.existsSync(p));
  const env={...process.env};delete env.ELECTRON_RUN_AS_NODE;
  const ret=spawnSync(exe,[__filename,"--qa-profile="+dir,"--index="+index,"--bible="+bible],{env,timeout:180000,windowsHide:true,encoding:"utf8"});
  const receipt=fs.existsSync(path.join(dir,"result.json"))?JSON.parse(fs.readFileSync(path.join(dir,"result.json"),"utf8")):{ok:false,error:String(ret.error??ret.stderr)};
  console.log(JSON.stringify(receipt));console.log("Evidence "+dir);
  assert.equal(ret.status,0,JSON.stringify(receipt));assert.equal(receipt.ok,true);
}else{
  const {app,BrowserWindow}=require("electron");
  const dir=arg("qa-profile"),index=arg("index"),bible=arg("bible");
  if(!dir||!path.basename(dir).startsWith("ocp-studio-auto-anchor-qa-")||!index||!bible)throw Error("Invalid isolated QA args");
  app.setPath("userData",dir);app.disableHardwareAcceleration();
  const mod=file=>"data:text/javascript;base64,"+fs.readFileSync(path.resolve(__dirname,"../src/features/character/"+file),"base64");
  const recovery=mod("project-recovery.js"),fit=mod("subject-fit.js");
  let phase="startup";const results={};
  const save=(value)=>fs.writeFileSync(path.join(dir,"result.json"),JSON.stringify(value));
  app.whenReady().then(async()=>{
    const win=new BrowserWindow({show:false,width:1600,height:1000,webPreferences:{sandbox:true,contextIsolation:true,nodeIntegration:false,backgroundThrottling:false,partition:"persist:ocp-studio"}});
    const js=code=>win.webContents.executeJavaScript(code);
    const wait=async(check,ms=30000)=>{const until=Date.now()+ms;while(Date.now()<until){if(await js(check))return;await new Promise(r=>setTimeout(r,200));}throw Error("Timeout "+phase+" — "+(await js("document.body.innerText.slice(0,1400)")));};
    const has=t=>"Array.from(document.querySelectorAll('button')).some(b=>b.textContent.trim()==="+JSON.stringify(t)+"&&!b.disabled)";
    const click=t=>js("Array.from(document.querySelectorAll('button')).find(b=>b.textContent.trim()==="+JSON.stringify(t)+"&&!b.disabled)?.click()");
    await win.loadFile(index);
    await wait('document.body.innerText.includes("Local checkpoint saved")');
    phase="seed four real videos";
    await js("window.qaFiles={}");
    for(const [name,file] of Object.entries(names)){
      const data=fs.readFileSync(path.join(bible,file),"base64");
      await js("window.qaFiles["+JSON.stringify(name)+"]=new File([Uint8Array.from(atob("+JSON.stringify(data)+"),c=>c.charCodeAt(0))],"+JSON.stringify(file)+",{type:'video/mp4'});");
    }
    await js("(async()=>{const m=await import("+JSON.stringify(recovery)+"),f=await import("+JSON.stringify(fit)+");const prev=await m.readWorkingCheckpoint();const master={x:.31,y:.17,width:.37,height:.73,aspect:16/9};const project={...prev.header.project,id:'character.bible-qa',name:'Bible QA',version:'1.0.1',descriptionEn:'Isolated QA',standardizationProfile:{enabled:true,referenceAnimation:'idle',placementMode:'locked-reference',lockedReference:master,master:f.createLockedReferenceMaster(master)}};const clips={...prev.clips};for(const [name,file] of Object.entries(window.qaFiles)){clips[name]={...clips[name],sourceFile:file,sourceDuration:4,sourceWidth:1280,sourceHeight:720,duration:4,frames:name==='idle'?['data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a9xUAAAAASUVORK5CYII=']:[],targetFrames:name==='hang'?8:name==='idle'?32:48,targetFps:12,sheet:null,status:'imported'};}await m.writeWorkingCheckpoint({sessionId:'auto-anchor-qa',project,clips,step:3,activeName:'idle'});localStorage.setItem('ocp.animation-studio.project.v1',JSON.stringify({projectFileVersion:13,project,animations:{},recoverySessionId:'auto-anchor-qa'}));})()");
    await new Promise(resolve=>{win.webContents.once("did-finish-load",resolve);win.webContents.reload()});
    phase="Use detected bounds -> Auto Standard";
    await wait(has("Select Idle reference border"));
    await click("Select Idle reference border");
    await wait(has("Use detected bounds (Auto Standard)"));
    await click("Use detected bounds (Auto Standard)");
    await wait('document.body.innerText.includes("Auto Standard measured 2 animations")&&'+has("Apply Reference to All Animations"),45000);
    await click("Apply Reference to All Animations");
    await wait('document.body.innerText.includes("Idle reference locked for every animation")&&document.body.innerText.includes("Local checkpoint saved")');
    results.master=await js("(async()=>{const m=await import("+JSON.stringify(recovery)+"),r=await m.readWorkingCheckpoint();const ref=r.header.project.standardizationProfile.lockedReference;if(ref.fitMode!=='auto-standard'||!ref.poseReferences?.idle||!ref.poseReferences?.hang||ref.poseReferences.appear||ref.poseReferences.disappear)throw Error('Wrong Auto Standard envelope');return ref})()");
    save({ok:false,phase,results});
    const pick=async(name)=>{await js("(()=>{const s=Array.from(document.querySelectorAll('.studio-panel-heading select')).find(s=>Array.from(s.options).some(o=>o.value==="+JSON.stringify(name)+"));if(!s)throw Error('Animation selector missing');s.value="+JSON.stringify(name)+";s.dispatchEvent(new Event('change',{bubbles:true}));})()");await wait(has("Apply Selected"));};
    for(const name of ["hang","appear","disappear"]){
      phase="Bake "+name;
      await pick(name);await click("Apply Selected");
      await wait('document.body.innerText.includes('+JSON.stringify("Sampled and composed "+name+" as")+')&&document.body.innerText.includes("Local checkpoint saved")&&Array.from(document.querySelectorAll("button")).some(b=>b.textContent.trim()==="Apply Selected"&&b.disabled)',70000);
      results[name]=await js("(async()=>{const m=await import("+JSON.stringify(recovery)+"),f=await import("+JSON.stringify(fit)+"),r=await m.readWorkingCheckpoint(),name="+JSON.stringify(name)+",a=r.clips[name],ref=r.header.project.standardizationProfile.lockedReference,p=a.sourcePlacement,base=f.computeLockedAnimationPlacement(ref,1280,720,512,512,{},null,'idle');if(!p||Math.abs(p.scale-base.scale)>1e-8||p.lockedOverflow||!a.sheet?.blob?.size||a.frames.length!==(name==='hang'?8:48))throw Error('Baked clip/overflow: '+JSON.stringify({name,p,count:a.frames.length,sheet:a.sheet?.blob?.size}));if(name==='hang'){const y=p.drawY+ref.poseReferences.hang.y*720*p.scale;if(p.autoAnchor!=='top'||Math.abs(y-6)>1e-6)throw Error('Hang not top-aligned');}else{if(p.fxOverflow||Math.abs(p.drawX-base.drawX)>1e-8||Math.abs(p.drawY-base.drawY)>1e-8||!f.computeLockedFxDrawRegions(p))throw Error('FX body transform changed');}let edgeFrames=0, metrics=[];const canvas=document.createElement('canvas');canvas.width=canvas.height=512;const ctx=canvas.getContext('2d',{willReadFrequently:true});for(const src of a.frames){const img=new Image();img.src=src;await img.decode();ctx.clearRect(0,0,512,512);ctx.drawImage(img,0,0);const d=ctx.getImageData(0,0,512,512).data;let edge=false;for(let i=0;i<512;i++){if(d[(i*512)*4+3]>20||d[(i*512+511)*4+3]>20||d[i*4+3]>20||d[((511*512)+i)*4+3]>20){edge=true;break;}}if(edge)edgeFrames++;let alpha=0,opaqueBlue=0,white=0,bright=0;for(let j=0;j<d.length;j+=4){const r=d[j],g=d[j+1],b=d[j+2],a=d[j+3];if(a>20)alpha++;if(a>180&&r<45&&g>=60&&g<=125&&b>=200)opaqueBlue++;if(a>180&&Math.min(r,g,b)>175&&Math.max(r,g,b)-Math.min(r,g,b)<60)white++;if(a>40&&r+g+b>500)bright++;}metrics.push({alpha,opaqueBlue,white,bright});}if(name==='appear'){if(metrics[0].alpha>1000||metrics[0].white>100||metrics[47].white<20000||Math.max(...metrics.map(x=>x.opaqueBlue))>8000||metrics.slice(10,24).every(x=>x.bright<1000))throw Error('Appear flash / opaque blue plate / missing glow: '+JSON.stringify(metrics));}if(name==='disappear'&&(metrics[0].white<20000||metrics[47].alpha>3000||metrics.slice(15,38).every(x=>x.bright<100)))throw Error('Disappear lost material or glow: '+JSON.stringify(metrics));return {metrics,frames:a.frames.length,bytes:a.sheet.blob.size,scale:p.scale,drawX:p.drawX,drawY:p.drawY,autoAnchor:p.autoAnchor,fxOverflow:p.fxOverflow??null,edgeFrames}})()");
      save({ok:false,phase,results});
    }
    save({ok:true,results});win.destroy();app.exit(0);
  }).catch(err=>{save({ok:false,phase,error:String(err),results});app.exit(1)});
}
