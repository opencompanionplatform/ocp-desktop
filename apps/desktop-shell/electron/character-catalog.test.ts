import { describe, expect, it } from "vitest";
import { characterCatalogEndpoint, fetchCharacterCatalog } from "./character-catalog";
const stage = new URL("https://gopybdpdngmsmzncehme.supabase.co/functions/v1/cloud-api-staging-v2");
const prod = new URL("https://cpetxqbqyrtpppbicdbw.supabase.co/functions/v1/cloud-api");
const endpoint = characterCatalogEndpoint("https://ocp-store-staging.pages.dev",stage)!;
describe("read-only public character catalog", () => {
  it("pins each Store to the correct Cloud; never crosses environments", () => {
    expect(endpoint.href).toBe(stage.href+"/v1/catalog/characters");
    expect(characterCatalogEndpoint("https://ocp-store-prd.pages.dev",prod)?.href).toBe(prod.href+"/v1/catalog/characters");
    expect(characterCatalogEndpoint("https://ocp-store-staging.pages.dev",prod)).toBeNull();
    expect(characterCatalogEndpoint("https://ocp-store-prd.pages.dev",stage)).toBeNull();
    expect(characterCatalogEndpoint(null,stage)).toBeNull();
  });
  it("handles cursor pagination and returns only version metadata", async () => {
    const calls:string[]=[];
    const result=await fetchCharacterCatalog(endpoint, async (url) => {calls.push(url.href);return Response.json(url.searchParams.has("cursor")?{items:[{characterId:"character.nene",latestVersion:"1.0.2",thumbnailUrl:"https://example.invalid"}],nextCursor:null}:{items:[{characterId:"character.bible",latestVersion:"1.0.1"}],nextCursor:"page2"});});
    expect(calls).toHaveLength(2);
    expect(result).toEqual([{packageId:"character.bible",version:"1.0.1"},{packageId:"character.nene",version:"1.0.2"}]);
  });
  it("rejects failures and repeated cursors", async () => {
    await expect(fetchCharacterCatalog(endpoint,async()=>new Response("",{status:503}))).rejects.toThrow();
    await expect(fetchCharacterCatalog(endpoint,async()=>Response.json({items:[],nextCursor:"same"}))).rejects.toThrow();
  });
});
