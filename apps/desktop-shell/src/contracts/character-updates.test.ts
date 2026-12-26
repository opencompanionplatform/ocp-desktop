import { describe, expect, it } from "vitest";
import { characterUpdates, compareCharacterVersions } from "./character-updates";

describe("character update versions", () => {
  it("offers the actual Nene upgrade", () => expect([...characterUpdates([{packageId:"character.nene",version:"1.0.1"}],[{packageId:"character.nene",version:"1.0.2"}])]).toEqual([["character.nene","1.0.2"]]));
  it("suppresses old rollback versions when latest is installed", () => expect(characterUpdates([{packageId:"character.bible",version:"1.0.0"},{packageId:"character.bible",version:"1.0.1"}],[{packageId:"character.bible",version:"1.0.1"}]).size).toBe(0));
  it("does not downgrade, cross package IDs, or compare unknown versions", () => expect(characterUpdates([{packageId:"character.nene",version:"1.1.0"},{packageId:"character.other",version:"unknown"}],[{packageId:"character.nene",version:"1.0.2"},{packageId:"character.other",version:"2.0.0"},{packageId:"character.unknown",version:"1.0.2"}]).size).toBe(0));
  it("uses numeric semver ordering and pre-release precedence", () => { expect(compareCharacterVersions("1.0.10","1.0.9")).toBe(1); expect(compareCharacterVersions("1.0.0","1.0.0-rc.2")).toBe(1); expect(compareCharacterVersions("1.0.0-rc.10","1.0.0-rc.9")).toBe(1); expect(compareCharacterVersions("1.0.0+abc","1.0.0+def")).toBe(0); expect(compareCharacterVersions("foo","1.0.0")).toBeUndefined(); });
});
