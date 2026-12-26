import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createStudioCreatorIdentity } from "../src/creator-cloud.js";
import { createCreatorCloudRequestGuard, createCreatorCloudExplicitAuthCoordinator, applyCurrentCreatorCloudResult, readCurrentDesktopEnvironment, createDesktopEnvironmentReadGate } from "../src/features/character/creator-cloud-verification.js";

const rawSession = (name, token) => ({
  access_token: token,
  user: { id: name, email: name + "@example.org", user_metadata: {}, app_metadata: {provider:"google"} },
});
const setup = () => {
  const guard = createCreatorCloudRequestGuard();
  return {guard, coordinator:createCreatorCloudExplicitAuthCoordinator(guard)};
};

function mockIdentity({oauth=false, beforeReturn}={}) {
  let listener=()=>{};
  let session=null;
  const client = () => ({
    auth: {
      onAuthStateChange(callback) {
        listener=callback;
        return {data:{subscription:{unsubscribe(){listener=()=>{}}}}};
      },
      async signInWithPassword() {
        session=rawSession("current-user", "valid-password-token");
        listener("SIGNED_IN",session); // Real Supabase emits before auth Promise settles.
        await beforeReturn?.();
        return {data:{session},error:null};
      },
      async exchangeCodeForSession() {
        session=rawSession("current-user", "valid-oauth-token");
        listener("SIGNED_IN",session);
        await beforeReturn?.();
        return {data:{session},error:null};
      },
      async getSession(){return {data:{session},error:null}},
    },
  });
  const identity=createStudioCreatorIdentity(
    {supabaseUrl:"https://example.supabase.co",supabaseAnonKey:"public-anon"},
    client,async()=>({ok:true,json:async()=>({external:{}})})
  );
  return identity;
}

test("G4-R4-01 password SIGNED_IN emitted before signIn returns allows one explicit finalize",async()=>{
  const {guard,coordinator}=setup();
  const identity=mockIdentity();
  let syncs=0,finalizes=0;
  identity.onAuthStateChange((event,session)=>{
    if(!coordinator.observe(event,session).deferred)syncs++;
  });
  const op=coordinator.begin();
  const signed=await identity.signIn("test@example.org","123456789");
  const current=await identity.getSession();
  const ticket=coordinator.complete(op,current);
  if(ticket&&guard.isCurrent(ticket))finalizes++;
  assert.equal(current.accessToken,signed.accessToken);
  assert.equal(syncs,0);
  assert.equal(finalizes,1);
  assert.equal(guard.isCurrent(ticket),true);
  assert.equal(coordinator.observe("SIGNED_IN",current).deferred,true);
});

test("G4-R4-01 desktop OAuth exchange SIGNED_IN does not cancel explicit finalize",async()=>{
  const {guard,coordinator}=setup();
  const identity=mockIdentity();
  let syncs=0,finalizes=0;
  identity.onAuthStateChange((event,session)=>{
    if(!coordinator.observe(event,session).deferred)syncs++;
  });
  const op=coordinator.begin();
  const signed=await identity.exchangeOAuthCode("desktop-pkce-code");
  const ticket=coordinator.complete(op,signed);
  if(ticket&&guard.isCurrent(ticket))finalizes++;
  assert.equal(syncs,0);
  assert.equal(finalizes,1);
});

test("G4-R4-01 genuine sign-out cancels pending login and matching late auth cannot finalize",async()=>{
  const {guard,coordinator}=setup();
  const op=coordinator.begin();
  const session={user:{id:"u"},accessToken:"valid-token-old"};
  coordinator.observe("SIGNED_IN",session);
  assert.equal(coordinator.observe("SIGNED_OUT",null).deferred,false);
  assert.equal(coordinator.complete(op,session),null);
  assert.equal(guard.capture(session),null);
});


test("G4-R5-01 A then B then Complete(B) rejects mixed SIGNED_IN identities",()=>{
  const {guard,coordinator}=setup();
  const op=coordinator.begin();
  const a={user:{id:"A"},accessToken:"valid-token-A"};
  const b={user:{id:"B"},accessToken:"valid-token-B"};
  assert.equal(coordinator.observe("SIGNED_IN",a).deferred,true);
  assert.equal(coordinator.observe("SIGNED_IN",b).deferred,true);
  assert.equal(coordinator.complete(op,b),null);
  assert.equal(guard.capture(b),null);
});
test("G4-R5-01 A then B then Complete(A) rejects mixed SIGNED_IN identities",()=>{
  const {guard,coordinator}=setup();
  const op=coordinator.begin();
  const a={user:{id:"A"},accessToken:"valid-token-A"};
  const b={user:{id:"B"},accessToken:"valid-token-B"};
  coordinator.observe("SIGNED_IN",a);
  coordinator.observe("SIGNED_IN",b);
  assert.equal(coordinator.complete(op,a),null);
  assert.equal(guard.capture(a),null);
});
test("G4-R5-01 repeated SIGNED_IN for same identity still finalizes once",()=>{
  const {guard,coordinator}=setup();
  const op=coordinator.begin();
  const a={user:{id:"A"},accessToken:"valid-token-A"};
  coordinator.observe("SIGNED_IN",a);
  coordinator.observe("SIGNED_IN",{...a});
  const ticket=coordinator.complete(op,a);
  assert.equal(guard.isCurrent(ticket),true);
  assert.equal(coordinator.complete(op,a),null);
});
test("G4-R5-01 invalid SIGNED_IN followed by valid identity fails closed",()=>{
  const {coordinator}=setup();
  const op=coordinator.begin();
  coordinator.observe("SIGNED_IN",null);
  const a={user:{id:"A"},accessToken:"valid-token-A"};
  coordinator.observe("SIGNED_IN",a);
  assert.equal(coordinator.complete(op,a),null);
});

test("G4-R4-01 event for a different signed-in identity does not authorize current explicit session",()=>{
  const {guard,coordinator}=setup();
  const op=coordinator.begin();
  coordinator.observe("SIGNED_IN",{user:{id:"other"},accessToken:"other-valid-token"});
  const result=coordinator.complete(op,{user:{id:"intended"},accessToken:"intended-token"});
  assert.equal(result,null);
  assert.equal(guard.capture({user:{id:"intended"},accessToken:"intended-token"}),null);
});

test("G4-R4-02 late Link PC or Create Workspace response cannot update Publisher after sign-out",async()=>{
  const {guard,coordinator}=setup();
  const session={user:{id:"u"},accessToken:"valid-token"};
  const ticket=guard.begin(session);
  let profile=null,publishers=[],message=null;
  let resolve;
  const future=new Promise(done=>resolve=done);
  const run=()=>applyCurrentCreatorCloudResult(()=>future,()=>guard.isCurrent(ticket),(linked)=>{
    profile=linked;
    publishers=[linked];
    message="online";
  });
  const running=run();
  coordinator.invalidate(); // Sign out
  resolve({publisherId:"creator.old"});
  assert.equal(await running,null);
  assert.equal(profile,null);
  assert.deepEqual(publishers,[]);
  assert.equal(message,null);
});

test("G4-R4-02 deferred workspace response from Session A cannot commit after Session B",async()=>{
  const guard=createCreatorCloudRequestGuard();
  const a={user:{id:"A"},accessToken:"valid-token-A"};
  const b={user:{id:"B"},accessToken:"valid-token-B"};
  const ticket=guard.begin(a);
  let resolve;
  const deferredCreate=new Promise(done=>resolve=done);
  let writeCount=0;
  const active=applyCurrentCreatorCloudResult(
    ()=>deferredCreate,()=>guard.isCurrent(ticket),()=>{writeCount++}
  );
  guard.begin(b);
  resolve({publisherId:"creator.stale"});
  assert.equal(await active,null);
  assert.equal(writeCount,0);
});
test("G4-R4-02 current onboarding applies its Publisher result exactly once",async()=>{
  const guard=createCreatorCloudRequestGuard();
  const ticket=guard.begin({user:{id:"A"},accessToken:"valid-token-A"});
  let writes=0;
  const result=await applyCurrentCreatorCloudResult(
    async()=>({publisherId:"creator.qa"}),
    ()=>guard.isCurrent(ticket),
    ()=>{writes++}
  );
  assert.equal(result.publisherId,"creator.qa");
  assert.equal(writes,1);
});



test("G4-R6-01 generic menu refresh cannot commit after sign-out",async()=>{
  const auth=createCreatorCloudRequestGuard();
  const envGate=createDesktopEnvironmentReadGate(()=>auth.epoch());
  auth.begin({user:{id:"A"},accessToken:"valid-token-A"});
  let resolve,commits=0;
  const pending=new Promise(done=>{resolve=done});
  const read=readCurrentDesktopEnvironment(()=>pending,envGate.begin(),()=>{commits++});
  auth.invalidate();
  resolve({signingAvailable:true,signingPublisherId:"creator.A"});
  assert.equal(await read,null);
  assert.equal(commits,0);
});
test("G4-R6-01 initial Studio load refresh cannot commit after auth transition",async()=>{
  const auth=createCreatorCloudRequestGuard();
  const envGate=createDesktopEnvironmentReadGate(()=>auth.epoch());
  let resolve,environment=null,active=true;
  const pending=new Promise(done=>{resolve=done});
  const read=readCurrentDesktopEnvironment(()=>pending,envGate.begin(()=>active),(value)=>{environment=value});
  auth.begin({user:{id:"B"},accessToken:"valid-token-B"});
  resolve({signingPublisherId:"creator.stale"});
  assert.equal(await read,null);
  assert.equal(environment,null);
});
test("G4-R6-01 newer same-session refresh supersedes older generic result",async()=>{
  const auth=createCreatorCloudRequestGuard();
  const envGate=createDesktopEnvironmentReadGate(()=>auth.epoch());
  let resolve,environment=null,writes=0;
  const oldPending=new Promise(done=>{resolve=done});
  const old=readCurrentDesktopEnvironment(()=>oldPending,envGate.begin(),(v)=>{environment=v;writes++});
  const fresh=readCurrentDesktopEnvironment(async()=>({signingPublisherId:"creator.current"}),
    envGate.begin(),(v)=>{environment=v;writes++});
  assert.equal((await fresh).signingPublisherId,"creator.current");
  resolve({signingPublisherId:"creator.old"});
  assert.equal(await old,null);
  assert.equal(environment.signingPublisherId,"creator.current");
  assert.equal(writes,1);
});
test("G4-R6-01 current generic refresh commits normally",async()=>{
  const auth=createCreatorCloudRequestGuard();
  const envGate=createDesktopEnvironmentReadGate(()=>auth.epoch());
  let writes=0;
  const result=await readCurrentDesktopEnvironment(async()=>({signingAvailable:false}),
    envGate.begin(),()=>{writes++});
  assert.equal(result.signingAvailable,false);
  assert.equal(writes,1);
});
test("G4-R6-01 generic/initial source wiring always uses central auth-generation guard",()=>{
  const source=readFileSync(new URL("../src/main.jsx",import.meta.url),"utf8");
  assert.match(source,/createDesktopEnvironmentReadGate\(\(\) => creatorCloudRequestGuardRef\.current\.epoch\(\)\)/);
  assert.match(source,/const allowCommit = desktopEnvironmentReadGateRef\.current\.begin\(isCurrent\)/);
  assert.match(source,/void refreshDesktopEnvironment\(\(\) => active\)/);
  assert.match(source,/environment = await refreshDesktopEnvironment\(current\)/);
  assert.doesNotMatch(source,/refreshDesktopEnvironment\(isCurrent = \(\) => true\)/);
  assert.doesNotMatch(source,/readDesktopStudioEnvironment\(desktopBridge\)\s*\.then\(\(environment\)\s*=>\s*\{/);
  for(const line of source.split("\n").filter(v=>/await refreshDesktopEnvironment\(\)/.test(v))){
    assert.match(line,/refreshDesktopEnvironment\(\)/);
  }
});

test("G4-R5-02 sign-out during deferred Desktop Environment refresh suppresses stale state",async()=>{
  const guard=createCreatorCloudRequestGuard();
  const session={user:{id:"A"},accessToken:"valid-token-A"};
  const ticket=guard.begin(session);
  let resolve, updates=0,environment=null;
  const remote=new Promise(done=>{resolve=done});
  const pending=readCurrentDesktopEnvironment(()=>remote,()=>guard.isCurrent(ticket),(value)=>{
    environment=value;updates++;
  });
  guard.invalidate();
  resolve({signingAvailable:true,signingPublisherId:"creator.A"});
  assert.equal(await pending,null);
  assert.equal(updates,0);
  assert.equal(environment,null);
});
test("G4-R5-02 session switch during Desktop Environment refresh suppresses stale state",async()=>{
  const guard=createCreatorCloudRequestGuard();
  const ticket=guard.begin({user:{id:"A"},accessToken:"valid-token-A"});
  let resolve,writes=0;
  const remote=new Promise(done=>{resolve=done});
  const pending=readCurrentDesktopEnvironment(()=>remote,()=>guard.isCurrent(ticket),()=>{writes++});
  guard.begin({user:{id:"B"},accessToken:"valid-token-B"});
  resolve({signingAvailable:true,signingPublisherId:"creator.A"});
  assert.equal(await pending,null);
  assert.equal(writes,0);
});
test("G4-R5-02 current refresh updates Desktop Environment once",async()=>{
  const guard=createCreatorCloudRequestGuard();
  const ticket=guard.begin({user:{id:"A"},accessToken:"valid-token-A"});
  let environment=null,count=0;
  const result=await readCurrentDesktopEnvironment(async()=>({signingAvailable:true,signingPublisherId:"creator.A"}),
    ()=>guard.isCurrent(ticket),(value)=>{environment=value;count++});
  assert.equal(result.signingPublisherId,"creator.A");
  assert.deepEqual(environment,result);
  assert.equal(count,1);
});
test("G4-R5-02 onboarding refresh is guarded before state setter (Source wiring)",()=>{
  const source=readFileSync(new URL("../src/main.jsx",import.meta.url),"utf8");
  assert.match(source,/async function refreshDesktopEnvironment\(isCurrent\)/);
  assert.match(source,/const allowCommit = desktopEnvironmentReadGateRef\.current\.begin\(isCurrent\)/);
  assert.match(source,/readCurrentDesktopEnvironment\(/);
  const onboard=source.split("async function onboardCreatorCloudFromSigner")[1].split("async function signOutCreatorCloud")[0];
  assert.equal((onboard.match(/refreshDesktopEnvironment\(onboardCurrent\)/g)||[]).length,2);
  const finalize=source.split("async function finalizeCreatorDesktopSigner")[1].split("async function switchCreatorCloudPublisher")[0];
  assert.match(finalize,/refreshDesktopEnvironment\(current\)/);
});

test("G4-R4-02 onboarding handles concurrent session switch after deferred workspace operation",async()=>{
  const {guard}=setup();
  const ticket=guard.begin({user:{id:"A"},accessToken:"token-aaaa"});
  guard.begin({user:{id:"B"},accessToken:"token-bbbb"});
  assert.equal(guard.isCurrent(ticket),false);
  assert.equal(guard.capture({user:{id:"A"},accessToken:"token-aaaa"}),null);
});

test("Creator identity facade preserves the Supabase auth event and session",()=>{
  const source=readFileSync(new URL("../src/creator-cloud.js",import.meta.url),"utf8");
  assert.match(source,/onAuthStateChange\(callback\)\s*\{\s*return defaultCreatorIdentity\.onAuthStateChange\(callback\);/);
});

test("G4-R4 source wiring routes both Auth event arguments, completes explicit auth, and guards onboard awaits",()=>{
  const source=readFileSync(new URL("../src/main.jsx",import.meta.url),"utf8");
  assert.match(source,/onAuthStateChange\(\(event, session\) =>/);
  assert.match(source,/creatorCloudExplicitAuthRef\.current\.observe\(event, session\)/);
  assert.match(source,/creatorCloudExplicitAuthRef\.current\.complete\(explicitOperation, session\)/);
  assert.match(source,/const onboardTicket = creatorCloudRequestGuardRef\.current\.capture\(creatorCloudSession\)/);
  const part=source.split("async function onboardCreatorCloudFromSigner")[1].split("async function signOutCreatorCloud")[0];
  assert.match(part,/applyCurrentCreatorCloudResult\([\s\S]*?linkCreatorCloudDesktopSigner/);
  assert.match(part,/applyCurrentCreatorCloudResult\([\s\S]*?createCreatorCloudWorkspace/);
  assert.match(part,/if \(!linked\) return null;/);
  assert.match(part,/if \(!profile\) return null;/);
  assert.match(part,/catch \(error\) \{\s*if \(!onboardCurrent\(\)\) return null;/);
});
