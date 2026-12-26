import { describe, expect, it } from "vitest";
import { groupInstalledCharacters, selectCharacterGroup, visibleOwnedCharacters, isOlderRetainedCandidate } from "./character-version-groups";
const nene=(version:string,active=false)=>({packageId:"character.nene",version,active});
const bible=(version:string,active=false)=>({packageId:"character.bible",version,active});
const owned=(productId:string, latestVersion:string, revokedAt="")=>({productId,productType:"character",entitled:true,revokedAt,latestVersion});
describe("character version groups",()=>{
  it("shows one per package, highest numeric version when inactive",()=>{
    const groups=groupInstalledCharacters([bible("1.0.0"),bible("1.0.1"),nene("1.0.9"),nene("1.0.10")]);
    expect(groups.map(g=>g.representative.version)).toEqual(["1.0.1","1.0.10"]);
    expect(groups[1].versions.map(v=>v.version)).toEqual(["1.0.10","1.0.9"]);
  });
  it("preserves the exact active version during explicit rollback",()=>{
    const groups=groupInstalledCharacters([nene("1.0.2"),nene("1.0.1",true),bible("1.0.1")]);
    expect(selectCharacterGroup(groups,"")?.representative.version).toBe("1.0.1");
    expect(selectCharacterGroup(groups,"character.bible")?.representative.packageId).toBe("character.bible");
  });
  it("retains history without advertising hidden QA or revoked items",()=>{
    const result=visibleOwnedCharacters([owned("character.qa",""),owned("character.nene","1.0.2"),owned("character.bible","1.0.1"),owned("character.other","1.0.0"),owned("character.revoked","1.0.1","now"),owned("character.nene","1.0.2")],["character.bible","character.nene"]);
    expect(result.visible.map(i=>i.productId)).toEqual(["character.bible","character.nene","character.other"]);
    expect(result.unavailable.map(i=>i.productId)).toEqual(["character.qa"]);
  });
  it("keeps locally installed retired items accessible",()=>{
    expect(visibleOwnedCharacters([owned("character.nene","")],["character.nene"]).visible.length).toBe(1);
  });
  it("recommends cleanup only beyond the latest two, never active or unknown",()=>{
    const group=groupInstalledCharacters([nene("1.0.4"),nene("1.0.3"),nene("1.0.2"),nene("1.0.1",true),nene("custom")])[0];
    expect(group.versions.filter(v=>isOlderRetainedCandidate(group,v)).map(v=>v.version)).toEqual(["1.0.2"]);
  });
});
