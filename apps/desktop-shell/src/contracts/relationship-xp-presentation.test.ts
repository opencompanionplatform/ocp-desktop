import {describe,expect,it} from "vitest";
import {relationshipXpPresentation} from "./relationship-xp-presentation";
describe("Cloud canonical XP display",()=>{
 it("renders actual Bible 460M and 40M / 201M without changing values",()=>{
   const data={xp:460000000,currentLevelXp:420000000,nextLevelXp:621000000};
   expect(relationshipXpPresentation(data)).toEqual({total:"460M",exactTotal:"460,000,000",inLevel:{earned:"40M",required:"201M",exactEarned:"40,000,000",exactRequired:"201,000,000"}});
   expect(data.xp).toBe(460000000);
 });
 it("handles zero, small amounts and very large canonical totals",()=>{
   expect(relationshipXpPresentation({xp:0,currentLevelXp:0,nextLevelXp:50000000})?.inLevel).toMatchObject({earned:"0",required:"50M"});
   expect(relationshipXpPresentation({xp:123})?.total).toBe("123");
   expect(relationshipXpPresentation({xp:1250000000})?.total).toBe("1.3B");
 });
 it("does not invent progress for legacy, unknown, max-level or inconsistent thresholds",()=>{
   for(const data of [{xp:460000000},{xp:621000000,currentLevelXp:621000000,nextLevelXp:null},{xp:10,currentLevelXp:20,nextLevelXp:100},{xp:100,currentLevelXp:0,nextLevelXp:100}]) expect(relationshipXpPresentation(data)?.inLevel).toBeNull();
   expect(relationshipXpPresentation()).toBeNull();
   expect(relationshipXpPresentation({xp:-1})).toBeNull();
 });
});
