import test from "node:test";
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {readVerifiedCreatorPublishers,createCreatorCloudRequestGuard} from "../src/features/character/creator-cloud-verification.js";

const makeSession = (id, token) => ({user:{id},accessToken:token});
const deferred = () => {
  let resolve, reject;
  const promise = new Promise((yes,no)=>{resolve=yes;reject=no});
  return {promise,resolve,reject};
};
test("R3 old Session A success cannot renew Session B after failed lookup",async()=>{
  const guard=createCreatorCloudRequestGuard();
  let stamp=0,profile=null;
  const a=deferred();
  const ticketA=guard.begin(makeSession("user-A","token-aaa"));
  const old=readVerifiedCreatorPublishers("token-aaa",()=>a.promise,{
    isCurrent:()=>guard.isCurrent(ticketA),
    onVerified:v=>stamp=v,onInvalidated:()=>{stamp=0},now:()=>100
  }).then(p=>{if(guard.isCurrent(ticketA)) profile=p[0]});
  const ticketB=guard.begin(makeSession("user-B","token-bbb"));
  await assert.rejects(readVerifiedCreatorPublishers("token-bbb",async()=>{throw Error("401 revoked")},{
    isCurrent:()=>guard.isCurrent(ticketB),onInvalidated:()=>{stamp=0}
  }),/401 revoked/);
  assert.equal(stamp,0);
  a.resolve([{publisherId:"creator.old"}]);
  await assert.rejects(old,/STALE_CREATOR_LOOKUP/);
  assert.equal(stamp,0);
  assert.equal(profile,null);
});
test("R3 late response after sign-out never changes verified state",async()=>{
  const guard=createCreatorCloudRequestGuard();
  let stamp=0,updated=false;
  const a=deferred();
  const ticket=guard.begin(makeSession("u1","token-abc"));
  const old=readVerifiedCreatorPublishers("token-abc",()=>a.promise,{
    isCurrent:()=>guard.isCurrent(ticket),onVerified:()=>{stamp=123}
  }).then(()=>{if(guard.isCurrent(ticket))updated=true});
  guard.invalidate();
  a.resolve([{publisherId:"creator.old"}]);
  await assert.rejects(old,/STALE_CREATOR_LOOKUP/);
  assert.equal(stamp,0);assert.equal(updated,false);
});
test("R3 older failed request cannot invalidate a newer verified Session",async()=>{
  const guard=createCreatorCloudRequestGuard();
  let stamp=0;
  const a=deferred();
  const first=guard.begin(makeSession("u","token-abc"));
  const old=readVerifiedCreatorPublishers("token-abc",()=>a.promise,{
    isCurrent:()=>guard.isCurrent(first),onInvalidated:()=>{stamp=0}
  });
  const second=guard.begin(makeSession("u","token-def"));
  const fresh=await readVerifiedCreatorPublishers("token-def",async()=>[{publisherId:"creator.fresh"}],{
    isCurrent:()=>guard.isCurrent(second),onInvalidated:()=>{stamp=0},onVerified:()=>{stamp=200}
  });
  a.reject(Error("request expired"));
  await assert.rejects(old,/request expired/);
  assert.equal(stamp,200);
  assert.equal(fresh[0].publisherId,"creator.fresh");
});
test("R3 same identity, newer generation makes older response stale",async()=>{
  const guard=createCreatorCloudRequestGuard();
  const session=makeSession("u","token-abc");
  const ticket1=guard.begin(session);
  const ticket2=guard.begin(session);
  assert.equal(guard.isCurrent(ticket1),false);
  assert.equal(guard.isCurrent(ticket2),true);
});

test("R3 main.jsx wires auth generation through lookup and guards post-await profile state",()=>{
  const source=readFileSync(new URL("../src/main.jsx",import.meta.url),"utf8");
  const sync=source.split("const sync = async (session) => {")[1].split("const refreshFromOAuthPopup")[0];
  assert.match(sync,/creatorCloudRequestGuardRef\.current\.begin\(session\)/);
  assert.match(sync,/readCreatorPublishers\(session\.accessToken, ticket\)/);
  assert.match(sync,/if \(!current\(\)\) return;\s*const profile = preferredCreatorPublisher/);
  assert.match(sync,/if \(!current\(\)\) return;\s*if \(!environment\?/);
  const lookup=source.split("async function readCreatorPublishers(accessToken, ticket)")[1].split("function preferredCreatorPublisher")[0];
  assert.match(lookup,/isCurrent: \(\) => creatorCloudRequestGuardRef\.current\.isCurrent\(ticket\)/);
  const bootstrap=source.split("const bootstrapEpoch =")[1].split("function setAnimationProgress")[0];
  assert.match(bootstrap,/creatorCloudRequestGuardRef\.current\.epoch\(\) === bootstrapEpoch/);
  assert.match(bootstrap,/creatorCloudExplicitAuthRef\.current\.invalidate\(\)/);
  const signOut=source.split("async function signOutCreatorCloud()")[1].split("function currentMarketplaceIdentityInput")[0];
  assert.match(signOut,/creatorCloudExplicitAuthRef\.current\.invalidate\(\)/);
  assert.match(signOut,/setCreatorCloudProfile\(null\)/);
});
test("R3 identity binding rejects changed token even for the same user",()=>{
  const guard=createCreatorCloudRequestGuard();
  const ticket=guard.begin(makeSession("user","access-token-old"));
  const newer=guard.begin(makeSession("user","access-token-new"));
  assert.equal(guard.isCurrent(ticket),false);
  assert.equal(guard.isCurrent(newer),true);
});

test("R2-02 successful remote authenticated Publisher lookup renews freshness",async()=>{
  let stamp=-1,fetchCount=0;
  const result=await readVerifiedCreatorPublishers("valid-token",async()=>{
    fetchCount++;
    return [{publisherId:"creator.preview-e2e"}];
  },{now:()=>123456789,onVerified:v=>stamp=v,onInvalidated:()=>{stamp=0}});
  assert.deepEqual(result,[{publisherId:"creator.preview-e2e"}]);
  assert.equal(fetchCount,1);
  assert.equal(stamp,123456789);
});
test("R2-02 cached publisher switch cannot renew freshness",async()=>{
  let stamp=123456789,fetchCount=0;
  const cached=[{publisherId:"creator.preview-e2e"}];
  const selected=cached.find(p=>p.publisherId==="creator.preview-e2e");
  assert.ok(selected);
  assert.equal(stamp,123456789);
  assert.equal(fetchCount,0);
  const source=readFileSync(new URL("../src/main.jsx",import.meta.url),"utf8");
  const finalize=source.split("async function finalizeCreatorDesktopSigner")[1].split("async function switchCreatorCloudPublisher")[0];
  assert.doesNotMatch(finalize,/setCreatorCloudVerifiedAt\(/);
  const switchCode=source.split("async function switchCreatorCloudPublisher")[1].split("async function signInCreatorCloud")[0];
  assert.doesNotMatch(switchCode,/setCreatorCloudVerifiedAt\((?:Date\.now\(|[1-9])/);
  assert.match(switchCode,/setCreatorCloudVerifiedAt\(0\)/);
});
test("R2-02 revoked session, failed lookup, malformed response invalidate clock",async()=>{
  for(const lookup of [
    async()=>{throw Error("401 revoked")},
    async()=>{throw Error("503 service unavailable")},
    async()=>null,
    async()=>({publisherId:"creator.fake"})
  ]){
    let stamp=123456789;
    await assert.rejects(readVerifiedCreatorPublishers("valid-token",lookup,{
      onVerified:()=>{stamp=999},
      onInvalidated:()=>{stamp=0}
    }));
    assert.equal(stamp,0);
  }
});
test("R2-02 verification callback is never invoked without remote success",async()=>{
  let verified=0,invalidated=0;
  await assert.rejects(readVerifiedCreatorPublishers("",async()=>{
    throw Error("lookup should not run");
  },{onVerified:()=>verified++,onInvalidated:()=>invalidated++}));
  assert.equal(verified,0);
  assert.ok(invalidated>=1);
});
