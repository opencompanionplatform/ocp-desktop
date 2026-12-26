import type { CatalogCharacterVersion } from "../src/contracts/character-updates";
import { compareCharacterVersions } from "../src/contracts/character-updates";

const production = "https://cpetxqbqyrtpppbicdbw.supabase.co/functions/v1/cloud-api";
const staging = "https://gopybdpdngmsmzncehme.supabase.co/functions/v1/cloud-api-staging-v2";
export function characterCatalogEndpoint(storeUrl: string | null, cloudBase: URL): URL | null {
  if (!storeUrl) return null;
  const origin = new URL(storeUrl).origin;
  const expected = origin === "https://ocp-store-staging.pages.dev" ? staging
    : origin === "https://ocp-store-prd.pages.dev" ? production : null;
  if (!expected || cloudBase.href.replace(/\/$/, "") !== expected) return null;
  return new URL(expected + "/v1/catalog/characters");
}

function record(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : null;
}

export async function fetchCharacterCatalog(endpoint: URL, request: (url: URL) => Promise<Response>): Promise<CatalogCharacterVersion[]> {
  const results = new Map<string, string>();
  const cursors = new Set<string>();
  let cursor: string | null = null;
  for (let page = 0; page < 40; page++) {
    const url = new URL(endpoint);
    if (cursor) url.searchParams.set("cursor", cursor);
    const response = await request(url);
    if (!response.ok) throw new Error("Catalog unavailable");
    const reader = response.body?.getReader();
    if (!reader) throw new Error("Catalog response empty");
    const decoder = new TextDecoder("utf-8", { fatal: true });
    let body = "", bytes = 0;
    try {
      for (;;) {
        const chunk = await reader.read();
        if (chunk.done) break;
        bytes += chunk.value.byteLength;
        if (bytes > 1_000_000) throw new Error("Catalog response too large");
        body += decoder.decode(chunk.value, { stream: true });
      }
      body += decoder.decode();
    } finally { await reader.cancel().catch(() => undefined); }
    const value = record(JSON.parse(body));
    if (!value || !Array.isArray(value.items) || value.items.length > 1000) throw new Error("Invalid catalog");
    for (const raw of value.items) {
      const entry = record(raw);
      if (!entry || typeof entry.characterId !== "string" || !/^character\.[a-z0-9]+(?:[.-][a-z0-9]+)*$/.test(entry.characterId) || entry.characterId.length > 160 ||
        typeof entry.latestVersion !== "string" || compareCharacterVersions(entry.latestVersion, entry.latestVersion) !== 0) continue;
      const existing = results.get(entry.characterId);
      if (existing && existing !== entry.latestVersion) throw new Error("Conflicting catalog versions");
      results.set(entry.characterId, entry.latestVersion);
    }
    if (value.nextCursor === null) return [...results].map(([packageId, version]) => ({ packageId, version }));
    if (typeof value.nextCursor !== "string" || !value.nextCursor || value.nextCursor.length > 512 || cursors.has(value.nextCursor)) throw new Error("Invalid catalog cursor");
    cursor = value.nextCursor;
    cursors.add(cursor);
  }
  throw new Error("Catalog pagination limit");
}
