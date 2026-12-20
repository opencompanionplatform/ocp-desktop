import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { getCreatorReadiness, isCloudVerificationRecent } from "../src/features/character/creator-readiness.js";

const session = { accessToken: "private-token", user: { id: "qa-user-id", provider: "google", displayName: "QA User", email: "private@example.com" } };
const profile = { publisherId: "creator.preview-e2e", displayName: "Preview E2E" };
const desktop = (publisherId, available=true) => ({ signingAvailable:available, signingPublisherId:publisherId, runtimeAvailable:true });

test("readiness requires current Publisher's signer, not a green Creator login alone", () => {
  const ready = getCreatorReadiness({ session, profile, cloudReady:true, cloudSessionVerified:true, desktopBridgeAvailable:true, desktopEnvironment:desktop(profile.publisherId) });
  assert.equal(ready.signer.code,"ready");
  assert.equal(ready.account.code,"signed-in");
  assert.equal(ready.publisher.value,"creator.preview-e2e");
  const mismatch = getCreatorReadiness({ session, profile, cloudReady:true, cloudSessionVerified:true, desktopBridgeAvailable:true, desktopEnvironment:desktop("ocp.official") });
  assert.equal(mismatch.signer.code,"mismatch");
  assert.equal(mismatch.signer.value,"Publisher mismatch");
  assert.ok(!JSON.stringify(mismatch).includes("private@example.com"));
  assert.ok(!JSON.stringify(mismatch).includes("private-token"));
});

test("missing signer, unavailable bridge, cloud not configured, and unresolved environment fail closed", () => {
  const base = { session, profile, cloudReady:true, cloudSessionVerified:true, desktopBridgeAvailable:true };
  assert.equal(getCreatorReadiness({...base,desktopEnvironment:desktop(null,false)}).signer.code,"missing");
  assert.equal(getCreatorReadiness({...base,desktopEnvironment:null}).signer.code,"unknown");
  assert.equal(getCreatorReadiness({...base,desktopBridgeAvailable:false,desktopEnvironment:desktop(profile.publisherId)}).signer.code,"unavailable");
  assert.equal(getCreatorReadiness({...base,session:null,desktopEnvironment:desktop(profile.publisherId)}).signer.code,"no-account");
  assert.equal(getCreatorReadiness({...base,profile:null,desktopEnvironment:desktop(profile.publisherId)}).signer.code,"no-publisher");
  assert.equal(getCreatorReadiness({...base,cloudReady:false,desktopEnvironment:desktop(profile.publisherId)}).account.code,"cloud-unavailable");
});

test("Project screen renders read-only Creator status before the character editor, without work-step prerequisites", () => {
  const source = readFileSync(new URL("../src/main.jsx", import.meta.url),"utf8");
  const card = readFileSync(new URL("../src/components/CreatorReadinessCard.jsx", import.meta.url),"utf8");
  const componentIndex=source.indexOf("<CreatorReadinessCard");
  const editorIndex=source.indexOf("<div className=\"studio-panel studio-span-7\">",source.indexOf("function ProjectStepV2"));
  assert.ok(componentIndex>0 && componentIndex<editorIndex);
  assert.match(source,/desktopEnvironment=\{desktopEnvironment\}/);
  assert.match(source,/desktopBridgeAvailable=\{Boolean\(desktopBridge\)\}/);
  assert.match(card,/Creator Account/);
  assert.match(card,/Active Publisher/);
  assert.match(card,/PC Signer/);
  assert.doesNotMatch(card,/linkCreatorCloudDesktopSigner|onSetup|onPublisherSelect|provisionSigningIdentity|enrollKey|onClick/);
});

test("G4 Cloud verification expiry and clock skew are blocked",()=>{
  const now=Date.now();
  assert.equal(isCloudVerificationRecent(now-20000,now),true);
  assert.equal(isCloudVerificationRecent(now-61000,now),false);
  assert.equal(isCloudVerificationRecent(now+5000,now),false);
  assert.equal(isCloudVerificationRecent(0,now),false);
});
test("G4 malformed signer boolean and unverified Cloud session fail closed",()=>{
  const base={session,profile,cloudReady:true,desktopBridgeAvailable:true,desktopEnvironment:desktop(profile.publisherId)};
  assert.notEqual(getCreatorReadiness({...base,cloudSessionVerified:false}).account.code,"signed-in");
  assert.notEqual(getCreatorReadiness({...base,cloudSessionVerified:false}).signer.code,"ready");
  assert.equal(getCreatorReadiness({...base,cloudSessionVerified:true}).signer.code,"ready");
  assert.equal(getCreatorReadiness({...base,cloudSessionVerified:true,desktopEnvironment:{...desktop(profile.publisherId),signingAvailable:"false"}}).signer.code,"unknown");
  assert.equal(getCreatorReadiness({...base,cloudSessionVerified:true,desktopEnvironment:desktop("ocp.official")}).signer.code,"mismatch");
});
test("G4 Publish button uses selected Publisher and strictly true signing flag",()=>{
 const source=readFileSync(new URL("../src/main.jsx",import.meta.url),"utf8");
 assert.match(source,/signingAvailable === true/);
 assert.match(source,/signingPublisherId === creatorCloudProfile\?\.publisherId/);
});
