/* Native isolated UI smoke. Run with ARM64 Node and candidate dist path.
   No user's normal Studio profile or cloud credentials are accessed. */
const fs=require("node:fs"),path=require("node:path"),os=require("node:os"),assert=require("node:assert/strict");
const {spawnSync}=require("node:child_process");
const arg=name=>process.argv.find(x=>x.startsWith("--"+name+"="))?.split("=").slice(1).join("=");
if(!process.versions.electron){
  const dist=arg("dist");
  assert.ok(dist&&fs.existsSync(path.join(dist,"index.html")),"candidate dist required");
  const qa=fs.mkdtempSync(path.join(os.tmpdir(),"ocp-studio-wizard-ui-"));
  const electronDir=path.resolve(__dirname,"../../../desktop-shell/node_modules/electron/dist");
  const exe=["electron.exe","OCP-Desktop-Dev.exe"].map(n=>path.join(electronDir,n)).find(x=>fs.existsSync(x));
  assert.ok(exe,"Native Electron missing");
  const env={...process.env};delete env.ELECTRON_RUN_AS_NODE;
  const r=spawnSync(exe,[__filename,"--dist="+dist,"--qa="+qa,"--expect="+(arg("expect")||"staging-wizard")],{env,timeout:40000,windowsHide:true,encoding:"utf8"});
  console.log("EVIDENCE="+qa);
  if(fs.existsSync(path.join(qa,"receipt.json")))console.log(fs.readFileSync(path.join(qa,"receipt.json"),"utf8"));
  if(r.status!==0)throw Error(r.error?.message||r.stderr||String(r.status));
}else{
  const {app,BrowserWindow}=require("electron");
  const qa=arg("qa"),dist=arg("dist");
  if(!qa||!path.basename(qa).startsWith("ocp-studio-wizard-ui-"))throw Error("Isolated profile required");
  app.setPath("userData",qa);app.disableHardwareAcceleration();
  app.whenReady().then(async()=>{
    const win=new BrowserWindow({width:1600,height:1000,show:false,webPreferences:{sandbox:true,contextIsolation:true,nodeIntegration:false,backgroundThrottling:false,partition:"persist:ocp-wizard-qa"}});
    const errors=[];win.webContents.on("console-message",(_e,details)=>{if(details.level==="error"||details.level===3)errors.push(details.message);});
    await win.loadFile(path.join(dist,"index.html"));
    // Fresh Staging build must start V2 without a query flag.
    const waitForMode=async(mode)=>{
      for(let i=0;i<120;i++){
        const n=await win.webContents.executeJavaScript("document.querySelectorAll("+JSON.stringify(mode==="wizard"?".studio-wizard-step":".studio-sidebar .studio-step")+").length");
        if(n===7)return;
        await new Promise(r=>setTimeout(r,80));
      }
      throw Error("Mode did not settle: "+mode);
    };
    if(arg("expect")==="classic-production"){
      await waitForMode("classic");
      assert.equal(await win.webContents.executeJavaScript("Boolean(document.querySelector('.studio-wizard-toggle'))"),false);
      await win.loadFile(path.join(dist,"index.html"),{query:{ux:"wizard"}});
      await waitForMode("classic");
      assert.equal(await win.webContents.executeJavaScript("Boolean(document.querySelector('.studio-wizard-toggle'))"),false);
      fs.writeFileSync(path.join(qa,"receipt.json"),JSON.stringify({productionClassic:true,queryCannotEnableWizard:true,errors},null,2));
      win.destroy();
      app.exit(0);
      return;
    }
    await waitForMode("wizard");
    await win.webContents.executeJavaScript("[...document.querySelectorAll('button')].find(b=>b.textContent.trim()==='Return to Classic').click()");
    await waitForMode("classic");
    await win.loadFile(path.join(dist,"index.html"));
    await waitForMode("classic");
    const result=await win.webContents.executeJavaScript(`(async()=>{
      const pause=ms=>new Promise(r=>setTimeout(r,ms));
      async function until(fn,label){for(let i=0;i<120;i++){const v=fn();if(v)return v;await pause(80)}throw Error("Timeout "+label)}
      const button=(text)=>[...document.querySelectorAll("button")].find(b=>b.textContent.trim()===text);
      const heading=()=>document.querySelector(".studio-heading h1")?.textContent;
      await until(()=>button("Try Wizard V2"),"Classic candidate toggle");
      if(document.querySelectorAll(".studio-sidebar .studio-step").length!==7)throw Error("Classic sidebar not preserved");
      const before=document.querySelector(".studio-main").getBoundingClientRect().width;
      button("Try Wizard V2").click();
      await until(()=>document.querySelectorAll(".studio-wizard-step").length===7,"7 horizontal steps");
      const after=document.querySelector(".studio-main").getBoundingClientRect().width;
      if(document.querySelector(".studio-sidebar")||after<=before)throw Error("Wizard does not free sidebar space: viewport="+innerWidth+" before="+before+" after="+after+" layout="+getComputedStyle(document.querySelector('.studio-layout')).display+" class="+document.querySelector('.studio-layout').className);
      if(!document.querySelector(".studio-wizard-preflight"))throw Error("Publishing readiness absent");
      const step7=document.querySelectorAll(".studio-wizard-step")[6]; step7.click();await pause(200);
      if(heading()!=="Project")throw Error("QC navigation gate bypassed");
      const textarea=[...document.querySelectorAll("textarea")].find(t=>t.closest("label")?.textContent.includes("Description (English)"));
      if(!textarea)throw Error("Description field missing");
      const setter=Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,"value").set;
      setter.call(textarea,"Isolated QA character");textarea.dispatchEvent(new Event("input",{bubbles:true}));await pause(250);
      document.querySelectorAll(".studio-wizard-step")[1].click();
      await until(()=>heading()==="Import videos","offline Next to Import");
      button("Return to Classic").click();
      await until(()=>document.querySelectorAll(".studio-sidebar .studio-step").length===7,"Classic restored");
      if(heading()!=="Import videos")throw Error("Switch lost workflow step");
      button("Try Wizard V2").click();await until(()=>document.querySelectorAll(".studio-wizard-step").length===7,"Wizard restored");
      if(heading()!=="Import videos")throw Error("Switch lost current step");
      document.querySelectorAll(".studio-wizard-step")[0].click(); await until(()=>heading()==="Project","back to Project");
      if(![...document.querySelectorAll("textarea")].some(t=>t.value==="Isolated QA character"))throw Error("Project draft lost on layout switch");
      return {ok:true,classicSteps:7,wizardSteps:7,classicMainWidth:before,wizardMainWidth:after,qcForwardNavigationBlocked:true,offlineAuthoring:true,projectPreserved:true,stepPreserved:true,classicRollback:true};
    })()`);
    assert.equal(result.ok,true);
    await win.loadFile(path.join(dist,"index.html"));
    await waitForMode("wizard");
    result.freshStagingDefault=true;result.classicPreferenceSurvivesReload=true;result.wizardPreferenceSurvivesReload=true;
    const page=await win.webContents.capturePage();fs.writeFileSync(path.join(qa,"wizard-project.png"),page.toPNG());
    fs.writeFileSync(path.join(qa,"receipt.json"),JSON.stringify({...result,consoleErrors:errors.slice(0,6)}));
    win.destroy();app.exit(0);
  }).catch(error=>{fs.writeFileSync(path.join(qa,"receipt.json"),JSON.stringify({ok:false,error:String(error)}));app.exit(1)});
}
