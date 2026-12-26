import { describe, expect, it } from "vitest";
import { characterTrustPresentation } from "./package-trust-presentation";
import type { RuntimeCharacterProvenance } from "../../electron/runtime-bridge";

const managed: RuntimeCharacterProvenance = {source:"marketplace-staging", publisherId:"ocp.official", sequence:4, revocationStale:false, verifiedAtUnix:1798190000};
describe("character trust badge uses Runtime provenance only", () => {
  it("shows staging trust distinctly and official only for an endorsed publisher", () => {
    expect(characterTrustPresentation(managed)).toMatchObject({label:"characters.trust.staging",tone:"verified",official:true,signed:true});
    expect(characterTrustPresentation({...managed,source:"marketplace-release"}).label).toBe("characters.trust.marketplace");
    expect(characterTrustPresentation({...managed,publisherId:"creator.warinza"}).official).toBe(false);
    expect(characterTrustPresentation({...managed,source:"local-beta"}).official).toBe(false);
  });
  it("calls out stale revocation separately and never claims official on stale evidence", () => {
    expect(characterTrustPresentation({...managed,revocationStale:true})).toMatchObject({tone:"caution",official:false,stale:true,revocation:"characters.trust.stale"});
  });
  it("labels canonical starter integrity, local imports and legacy unknown without claiming a signature", () => {
    for (const source of ["starter","local-unverified","unknown"] as const) {
      const view=characterTrustPresentation({source,publisherId:"",sequence:0,revocationStale:false,verifiedAtUnix:source==="starter"?1798190000:0});
      expect(view.official).toBe(false);
      expect(view.signed).toBe(false);
    }
    expect(characterTrustPresentation(undefined)).toMatchObject({tone:"unknown",official:false,signed:false});
    expect(characterTrustPresentation({source:"starter",publisherId:"",sequence:0,revocationStale:false,verifiedAtUnix:1798190000}).signature).toBe("characters.trust.integrity_verified");
  });
});
