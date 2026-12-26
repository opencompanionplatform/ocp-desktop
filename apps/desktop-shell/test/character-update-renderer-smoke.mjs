// Isolated renderer integration smoke using the real preload, compiled public
// catalog parser and live Staging catalog, but a synthetic Runtime identity.
// Never opens an account, requests a download grant or modifies installed data.
import { app, BrowserWindow, ipcMain, session } from "electron";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import assert from "node:assert/strict";
import process from "node:process";
import console from "node:console";
import { setTimeout } from "node:timers";
import { URL, pathToFileURL } from "node:url";
const evidence = path.resolve(process.argv.at(-1));
const profile = fs.mkdtempSync(path.join(os.tmpdir(), "ocp-character-update-smoke-"));
app.setPath("userData", profile);
app.disableHardwareAcceleration();
const { characterCatalogEndpoint, fetchCharacterCatalog } = await import(pathToFileURL(path.join(evidence, "dist-electron/electron/character-catalog.js")).href);
const appearance = { theme: "solid", locale: "th", fontFamily: "system", textScale: "standard", reduceMotion: true };
const account = { signedIn: false, userId: "", email: "", deviceId: "" };
const snapshot = {
  schemaVersion: 24, status: "connected", appearance,
  characters: [
    { packageId: "character.bible", version: "1.0.0", name: "Bible", active: false, animations: ["idle"] },
    { packageId: "character.bible", version: "1.0.1", name: "Bible", active: false, animations: ["idle"] },
    { packageId: "character.nene", version: "1.0.1", name: "Nene", active: true, animations: ["idle"], provenance: {publisherId:"ocp.official",source:"marketplace-staging",sequence:4,revocationStale:false,verifiedAtUnix:1798250201} },
  ],
  chat: { providerId: "offline", status: "ready", sessionId: "", revision: 0, activeMessageId: "", presentationState: "idle", messages: [] },
  preview: { status: "ready", errorCode: "", packageId: "character.nene", version: "1.0.1", clips: ["idle"], selectedAnimation: "idle", isPlaying: false, loop: true, speed: 1, framePngBase64: "", frameWidth: 0, frameHeight: 0 },
  controlCenter: null, commandResults: [], account,
  cloud: { library: { status: "signed-out", items: [] }, sync: { status: "signed-out", deviceRegistered: false, progressionRevision: 0 }, download: { status: "idle", packageId: "", version: "" } },
};
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const receipt = {};
const commands = [];
let signIns = 0, catalogCalls = 0;
const confirmations = [];
const owned = (productId,name,latestVersion) => ({productId,productType:"character",entitled:true,source:"free-install",grantedAt:"2026-12-26",revokedAt:"",name,latestVersion,thumbnailUrl:"",availability:latestVersion?"free":"unknown"});
const stagingProvenance = {publisherId:"ocp.official",source:"marketplace-staging",sequence:4,revocationStale:false,verifiedAtUnix:1798250201};
let win;
async function waitFor(expression) {
  for (let attempt = 0; attempt < 100; attempt++) {
    if (await win.webContents.executeJavaScript(expression)) return;
    await sleep(100);
  }
  throw new Error("Renderer condition timed out: " + expression);
}
app.whenReady().then(async () => {
  const publicSession = session.fromPartition("catalog-qa");
  await publicSession.setProxy({mode:"system"});
  const endpoint = characterCatalogEndpoint("https://ocp-store-staging.pages.dev", new URL("https://gopybdpdngmsmzncehme.supabase.co/functions/v1/cloud-api-staging-v2"));
  const catalog = await fetchCharacterCatalog(endpoint, url => publicSession.fetch(url.href, {method:"GET",credentials:"omit",redirect:"error",signal:globalThis.AbortSignal.timeout(15_000)}));
  receipt.catalog = catalog;
  assert(catalog.some(item => item.packageId === "character.nene" && item.version === "1.0.2"));
  ipcMain.handle("ocp:get-bootstrap", () => ({intent:{view:"characters",source:"launcher"},platform:"win32",runtimeBridge:"connected",appearance,storeUrl:"https://ocp-store-staging.pages.dev",storeLink:null,onboarding:{version:1,completed:true,completedAt:"2026-12-26T00:00:00Z",reason:"completed"}}));
  ipcMain.handle("ocp:get-runtime-state", () => snapshot);
  ipcMain.handle("ocp:character-catalog", () => {catalogCalls++; return catalog;});
  ipcMain.handle("ocp:open-account", () => {signIns++;});
  ipcMain.handle("ocp:confirm-character-uninstall", (_event, input) => {confirmations.push(input);return true;});
  ipcMain.handle("ocp:runtime-command", (_event, command) => {commands.push(command);return command.type === "cloud.library.install" ? "qa-install-nene" : command.type === "character.uninstall" ? "qa-uninstall" : "qa-preview";});
  win = new BrowserWindow({width:1440,height:900,useContentSize:true,show:false,webPreferences:{offscreen:true,backgroundThrottling:false,sandbox:true,contextIsolation:true,nodeIntegration:false,preload:path.join(evidence,"dist-electron/electron/preload.js")}});
  const errors = [];
  win.webContents.on("preload-error", (_event, _preload, error) => errors.push(String(error)));
  win.webContents.on("render-process-gone", (_event, details) => errors.push(details.reason));
  await win.loadFile(path.join(evidence, "dist-renderer/index.html"));
  await waitFor("Boolean(document.querySelector('.character-update-panel') && document.querySelector('.character-update-badge'))");
  assert.equal(await win.webContents.executeJavaScript("document.querySelectorAll('.character-update-badge').length"),1);
  assert.equal(await win.webContents.executeJavaScript("document.querySelector('.character-update-panel').innerText.includes('v1.0.1') && document.querySelector('.character-update-panel').innerText.includes('v1.0.2')"),true);
  assert.equal(commands.filter(c => c.type === "cloud.library.install").length,0);
  receipt.signedOutDetection = true;
  await sleep(600); // Allow the hidden renderer to paint the checked catalog state.
  fs.writeFileSync(path.join(evidence,"character-update-signed-out.png"), (await win.webContents.capturePage()).toPNG());
  await win.webContents.executeJavaScript("document.querySelector('.character-update-panel button').click()");
  await sleep(200);
  assert.equal(signIns,1);
  assert.equal(commands.filter(c => c.type === "cloud.library.install").length,0);
  receipt.signInGuard = true;
  snapshot.account = {signedIn:true,userId:"qa",email:"qa@example.invalid",deviceId:"qa"};
  snapshot.cloud.library = {status:"synced",items:[owned("character.ocp-wizard-qa-20261225","character.ocp-wizard-qa-20261225",""),owned("character.bible","bible","1.0.1"),owned("character.nene","nene","1.0.2"),owned("character.cloud-only","Cloud Only","1.0.0")]};
  snapshot.cloud.sync = {status:"synced",deviceRegistered:true,progressionRevision:7};
  win.webContents.send("ocp:runtime-state",snapshot);
  await waitFor("document.querySelector('.character-update-panel button')?.innerText.trim()==='อัปเดต'");
  await win.webContents.executeJavaScript("document.querySelector('.character-update-panel button').click()");
  await sleep(300);
  assert.deepEqual(commands.filter(c=>c.type==="cloud.library.install"),[{type:"cloud.library.install",packageId:"character.nene",version:"1.0.2"}]);
  receipt.manualInstallCommand = true;
  snapshot.cloud.download = {status:"downloading",packageId:"character.nene",version:"1.0.2",feedback:{phase:"transfer",bytes:50,totalBytes:100,reason:""}};
  win.webContents.send("ocp:runtime-state",snapshot);
  await waitFor("Boolean(document.querySelector('.cloud-install-progress progress')?.value===50)");
  receipt.progress50 = true;
  snapshot.characters.find(c=>c.packageId==="character.nene").active=false;
  snapshot.characters.push({ packageId:"character.nene",version:"1.0.2",name:"Nene",active:true,animations:["idle"],provenance:stagingProvenance });
  snapshot.cloud.download = {status:"installed",packageId:"character.nene",version:"1.0.2",feedback:{phase:"installed",bytes:100,totalBytes:100,reason:""}};
  snapshot.commandResults = [{id:"qa-install-nene",type:"cloud.library.install",status:"succeeded",errorCode:""}];
  win.webContents.send("ocp:runtime-state",snapshot);
  await waitFor("!document.querySelector('.character-update-badge') && document.querySelector('.cloud-install-toast.success:not(.character-update-notice)')");
  assert.equal(await win.webContents.executeJavaScript("document.querySelectorAll('.character-card').length"),2);
  await waitFor("document.querySelector('.stage-heading .version-chip')?.innerText.includes('v1.0.2')");
  receipt.updatedNoDuplicateBadge = true;
  receipt.groupedTwoCards = true;
  const frame = await win.webContents.executeJavaScript("(() => {const c=document.createElement('canvas');c.width=512;c.height=320;const x=c.getContext('2d');x.fillStyle='#71ddff';x.fillRect(186,40,140,256);return c.toDataURL('image/png').split(',')[1]})()");
  snapshot.preview = {...snapshot.preview,version:"1.0.2",clips:["idle","angry","appear","climb_down","climb_ready","climb_up"],framePngBase64:frame,frameWidth:512,frameHeight:320};
  win.webContents.send("ocp:runtime-state",snapshot);
  await waitFor("Boolean(document.querySelector('.live-preview-image')?.naturalWidth===512)");
  const measurePreview = () => win.webContents.executeJavaScript(`(() => {
    const box=s=>document.querySelector(s).getBoundingClientRect();
    const stage=box('.runtime-preview-stage'), img=box('.live-preview-image'), header=box('.character-stage-header'), dash=box('.character-dashboard'), panel=box('.character-stage');
    return {viewportWidth:window.innerWidth,viewportHeight:window.innerHeight,devicePixelRatio:window.devicePixelRatio,stageHeight:stage.height,frameHeight:Math.min(img.width*320/512,img.height),headerHeight:header.height,contained:img.top>=stage.top-1&&img.bottom<=stage.bottom+1&&img.left>=stage.left-1&&img.right<=stage.right+1,dashboardSeparate:panel.bottom<=dash.top+1};
  })()`);
  receipt.installedPreview=await measurePreview();
  fs.writeFileSync(path.join(evidence,"preview-layout-metrics.json"),JSON.stringify(receipt.installedPreview,null,2));
  // Windows clamps the requested 1440x900 to the host work area. Verify
  // the real wide desktop viewport and keep the same minimum frame size.
  assert(receipt.installedPreview.viewportWidth>=1251&&receipt.installedPreview.viewportHeight>=720,"Smoke requires a wide desktop viewport");
  assert(receipt.installedPreview.contained&&receipt.installedPreview.dashboardSeparate);
  assert(receipt.installedPreview.frameHeight>=280,"Normal live frame should use at least 280 CSS pixels on the wide desktop viewport");
  await sleep(250);
  fs.writeFileSync(path.join(evidence,"installed-preview-layout.png"),(await win.webContents.capturePage()).toPNG());
  await win.webContents.executeJavaScript("document.querySelector('.preview-focus-button').click()");
  await waitFor("Boolean(document.querySelector('.preview-focus-mode'))");
  receipt.focusPreview=await win.webContents.executeJavaScript("(() => {const s=document.querySelector('.runtime-preview-stage').getBoundingClientRect(),i=document.querySelector('.live-preview-image').getBoundingClientRect();return {frameHeight:Math.min(i.width*320/512,i.height),contained:i.top>=s.top-1&&i.bottom<=s.bottom+1&&i.left>=s.left-1&&i.right<=s.right+1}})()");
  assert(receipt.focusPreview.contained&&receipt.focusPreview.frameHeight>=receipt.installedPreview.frameHeight);
  await win.webContents.executeJavaScript("document.querySelector('.preview-focus-button').click()");
  // Request a slightly smaller compact viewport and wait for the OS resize
  // and responsive renderer to settle before measuring the actual content.
  win.setContentSize(1080,740);
  try {
    await waitFor("!document.querySelector('.preview-focus-mode') && window.innerWidth>=901 && window.innerWidth<=1100 && window.innerHeight>=650 && window.innerHeight<=760");
  } finally {
    receipt.compactPreview=await measurePreview();
    fs.writeFileSync(path.join(evidence,"compact-preview-layout-metrics.json"),JSON.stringify({ ...receipt.compactPreview,windowContentSize:win.getContentSize() },null,2));
  }
  assert(receipt.compactPreview.viewportWidth>=901&&receipt.compactPreview.viewportWidth<=1100&&receipt.compactPreview.viewportHeight>=650&&receipt.compactPreview.viewportHeight<=760,"Smoke requires a compact desktop viewport");
  assert(receipt.compactPreview.contained&&receipt.compactPreview.dashboardSeparate&&receipt.compactPreview.frameHeight>=180);
  win.setContentSize(1440,900);
  await sleep(200);
  await win.webContents.executeJavaScript("document.querySelector('.character-manage-versions').click()");
  await waitFor("document.querySelectorAll('.character-version-row').length===2");
  assert.equal(await win.webContents.executeJavaScript("document.querySelector('.character-version-row .character-remove-version').disabled"),true);
  assert.equal(await win.webContents.executeJavaScript("document.querySelectorAll('.character-version-row')[1].innerText.includes('v1.0.1')"),true);
  await sleep(400);
  fs.writeFileSync(path.join(evidence,"manage-versions.png"),(await win.webContents.capturePage()).toPNG());
  await win.webContents.executeJavaScript("document.querySelectorAll('.character-version-row')[1].querySelectorAll('button')[1].click()");
  await sleep(150);
  assert.deepEqual(commands.filter(c=>c.type==="character.activate").at(-1),{type:"character.activate",packageId:"character.nene",version:"1.0.1"});
  snapshot.characters.find(c=>c.packageId==="character.nene"&&c.version==="1.0.1").active=true;
  snapshot.characters.find(c=>c.packageId==="character.nene"&&c.version==="1.0.2").active=false;
  win.webContents.send("ocp:runtime-state",snapshot);
  await waitFor("document.querySelector('.stage-heading .version-chip')?.innerText.includes('v1.0.1') && !document.querySelectorAll('.character-version-row')[0].querySelectorAll('button')[1].disabled");
  await win.webContents.executeJavaScript("document.querySelectorAll('.character-version-row')[0].querySelectorAll('button')[1].click()");
  await sleep(150);
  assert.deepEqual(commands.filter(c=>c.type==="character.activate").at(-1),{type:"character.activate",packageId:"character.nene",version:"1.0.2"});
  snapshot.characters.find(c=>c.packageId==="character.nene"&&c.version==="1.0.1").active=false;
  snapshot.characters.find(c=>c.packageId==="character.nene"&&c.version==="1.0.2").active=true;
  win.webContents.send("ocp:runtime-state",snapshot);
  await waitFor("document.querySelector('.stage-heading .version-chip')?.innerText.includes('v1.0.2') && !document.querySelectorAll('.character-version-row')[1].querySelector('.character-remove-version').disabled");
  receipt.explicitRollback = true;
  // No automatic removal. Exact older-version removal uses the existing native confirmation.
  assert.equal(commands.filter(c=>c.type==="character.uninstall").length,0);
  await win.webContents.executeJavaScript("document.querySelectorAll('.character-version-row')[1].querySelector('.character-remove-version').click()");
  await sleep(180);
  assert.deepEqual(confirmations,[{packageId:"character.nene",version:"1.0.1",locale:"th"}]);
  assert.deepEqual(commands.filter(c=>c.type==="character.uninstall"),[{type:"character.uninstall",packageId:"character.nene",version:"1.0.1"}]);
  receipt.confirmedExactUninstall = true;
  snapshot.characters=snapshot.characters.filter(c=>!(c.packageId==="character.nene"&&c.version==="1.0.1"));
  snapshot.commandResults.push({id:"qa-uninstall",type:"character.uninstall",status:"succeeded",errorCode:""});
  win.webContents.send("ocp:runtime-state",snapshot);
  await waitFor("document.querySelectorAll('.character-version-row').length===1");
  await win.webContents.executeJavaScript("document.querySelector('.character-versions-dialog footer button').click()");
  await win.webContents.executeJavaScript("document.querySelectorAll('.character-list .tabs button')[1].click()");
  await waitFor("document.querySelectorAll('.character-card').length===3 && Boolean(document.querySelector('.stage-canvas'))");
  assert.equal(await win.webContents.executeJavaScript("document.querySelector('.stage-heading h1')?.innerText"),"Nene");
  assert.equal(await win.webContents.executeJavaScript("document.querySelector('.character-card.selected')?.innerText.includes('Staging')"),true);
  assert.equal(await win.webContents.executeJavaScript("document.querySelector('.character-list').innerText.includes('ocp-wizard-qa')"),false);
  assert.equal(await win.webContents.executeJavaScript("Boolean(document.querySelector('.preview-sidebar-tabs'))"),true);
  assert.equal(commands.some(c=>c.type==="character.preview.open"&&c.packageId==="character.nene"&&c.version==="1.0.2"),true);
  receipt.librarySharedPreviewAndTrust=true;
  win.webContents.send("ocp:runtime-state",snapshot);
  await waitFor("Boolean(document.querySelector('.live-preview-image')?.naturalWidth===512)");
  receipt.libraryPreview=await measurePreview();
  assert(receipt.libraryPreview.contained&&receipt.libraryPreview.dashboardSeparate&&receipt.libraryPreview.frameHeight>=280);
  receipt.hiddenUnavailableQa=true;
  await sleep(400);
  fs.writeFileSync(path.join(evidence,"my-library-installed.png"),(await win.webContents.capturePage()).toPNG());
  await win.webContents.executeJavaScript("document.querySelector('.character-library-actions .library-local-button').click()");
  await waitFor("Boolean(document.querySelector('.character-sync-dialog .character-unavailable-note'))");
  await win.webContents.executeJavaScript("document.querySelector('.character-sync-dialog .cloud-sync-button').click()");
  await sleep(100);
  assert.equal(commands.some(c=>c.type==="cloud.sync.now"),true);
  await win.webContents.executeJavaScript("document.querySelector('.character-sync-dialog header button').click()");
  await win.webContents.executeJavaScript("Array.from(document.querySelectorAll('.character-card')).find(c=>c.innerText.includes('character.cloud-only')).click()");
  await waitFor("Boolean(document.querySelector('.cloud-library-visual'))");
  assert.equal(await win.webContents.executeJavaScript("document.querySelector('.stage-heading h1').innerText"),"Cloud Only");
  assert.equal(await win.webContents.executeJavaScript("document.querySelector('.stage-heading-actions .button.primary').disabled"),false);
  receipt.cloudSyncAndCloudOnlyInstall = true;
  // Simulate a lost initial open on a different character. No real Runtime
  // or account is modified; force focus only in this offscreen fixture.
  await win.webContents.executeJavaScript("Object.defineProperty(document,'hasFocus',{configurable:true,value:()=>true}); true");
  snapshot.preview={...snapshot.preview,status:"idle",packageId:"",version:"",clips:[],selectedAnimation:"",framePngBase64:"",frameWidth:0,frameHeight:0};
  win.webContents.send("ocp:runtime-state",snapshot);
  const initialBibleOpens=commands.filter(c=>c.type==="character.preview.open"&&c.packageId==="character.bible").length;
  await win.webContents.executeJavaScript("document.querySelectorAll('.character-list .tabs button')[0].click()");
  await win.webContents.executeJavaScript("Array.from(document.querySelectorAll('.character-card')).find(c=>c.innerText.includes('character.bible')).click()");
  await waitFor("document.querySelector('.stage-heading .version-chip')?.innerText.includes('character.bible')");
  await sleep(13_000);
  assert.equal(commands.filter(c=>c.type==="character.preview.open"&&c.packageId==="character.bible").length-initialBibleOpens,2);
  assert(await win.webContents.executeJavaScript("document.querySelector('.stage-preview-status').innerText.includes('ลองใหม่') && Boolean(document.querySelector('.animation-empty button'))"));
  await win.webContents.executeJavaScript("document.querySelector('.animation-empty button').click()");
  await sleep(150);
  assert.equal(commands.filter(c=>c.type==="character.preview.open"&&c.packageId==="character.bible").length-initialBibleOpens,3);
  snapshot.preview={...snapshot.preview,status:"ready",packageId:"character.bible",version:"1.0.1",clips:["idle"],selectedAnimation:"idle",framePngBase64:frame,frameWidth:512,frameHeight:320};
  win.webContents.send("ocp:runtime-state",snapshot);
  await waitFor("Boolean(document.querySelector('.live-preview-image')?.naturalWidth===512)&&!document.querySelector('.animation-empty button')");
  receipt.lostOpenBoundedRetryAndManualRecovery=true;
  // A render-only clip-budget error retains the verified animation catalogue.
  snapshot.preview={...snapshot.preview,status:"failed",errorCode:"preview-encoding-budget",clips:["idle","appear"],selectedAnimation:"appear",framePngBase64:"",frameWidth:0,frameHeight:0};
  win.webContents.send("ocp:runtime-state",snapshot);
  await waitFor("document.querySelectorAll('.animation-list button').length===2 && !document.querySelector('.animation-list button').disabled");
  await win.webContents.executeJavaScript("Array.from(document.querySelectorAll('.animation-list button')).find(b=>b.innerText.includes('idle')).click()");
  await sleep(100);
  assert(commands.some(c=>c.type==="character.preview.select"&&c.packageId==="character.bible"&&c.animation==="idle"));
  snapshot.preview={...snapshot.preview,status:"ready",errorCode:"",selectedAnimation:"idle",framePngBase64:frame,frameWidth:512,frameHeight:320};
  win.webContents.send("ocp:runtime-state",snapshot);
  await waitFor("Boolean(document.querySelector('.live-preview-image')?.naturalWidth===512)");
  receipt.clipBudgetCatalogRecovery=true;
  receipt.catalogCalls=catalogCalls; receipt.errors=errors;
  assert.equal(errors.length,0);
  fs.writeFileSync(path.join(evidence,"renderer-smoke.json"), JSON.stringify(receipt,null,2));
  app.exit(0);
}).catch(error=>{console.error(error);fs.writeFileSync(path.join(evidence,"renderer-smoke.error.txt"),String(error.stack||error));app.exit(1);});
