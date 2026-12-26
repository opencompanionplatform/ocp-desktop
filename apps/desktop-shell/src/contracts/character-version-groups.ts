import { compareCharacterVersions } from "./character-updates";

type Installed = Readonly<{ packageId: string; version: string; active: boolean }>;
type Owned = Readonly<{ productId: string; productType: string; entitled: boolean; revokedAt: string; latestVersion: string }>;

export type CharacterVersionGroup<T extends Installed> = Readonly<{
  packageId: string;
  representative: T;
  versions: readonly T[];
}>;

export function groupInstalledCharacters<T extends Installed>(characters: readonly T[]): CharacterVersionGroup<T>[] {
  const byId = new Map<string, T[]>();
  for (const character of characters) {
    const versions = byId.get(character.packageId) ?? [];
    if (!versions.some((version) => version.version === character.version)) versions.push(character);
    byId.set(character.packageId, versions);
  }
  return [...byId].map(([packageId, list]) => {
    const valid = list.filter((item) => compareCharacterVersions(item.version, item.version) === 0)
      .sort((a, b) => compareCharacterVersions(b.version, a.version) ?? 0);
    const versions = [...valid, ...list.filter((item) => compareCharacterVersions(item.version, item.version) === undefined)];
    return { packageId, representative: versions.find((version) => version.active) ?? versions[0], versions };
  });
}

export function selectCharacterGroup<T extends Installed>(groups: readonly CharacterVersionGroup<T>[], packageId: string): CharacterVersionGroup<T> | undefined {
  return groups.find((group) => group.packageId === packageId)
    ?? groups.find((group) => group.representative.active) ?? groups[0];
}

// Only owned items whose catalog metadata resolves to an installable version,
// or which already have a local copy, appear in the default library. An
// unavailable entitlement is retained as history, never silently revoked.
export function visibleOwnedCharacters<T extends Owned>(items: readonly T[], installedIds: readonly string[]): { visible: T[]; unavailable: T[] } {
  const localOrder = new Map(installedIds.map((id, index) => [id, index]));
  const owned = new Map<string, T>();
  for (const item of items) {
    if (item.productType !== "character" || !item.entitled || item.revokedAt) continue;
    const existing = owned.get(item.productId);
    if (!existing || (!existing.latestVersion && !!item.latestVersion)) owned.set(item.productId, item);
  }
  const visible = [...owned.values()].filter((item) => localOrder.has(item.productId) || !!item.latestVersion);
  visible.sort((a, b) => (localOrder.get(a.productId) ?? Number.MAX_SAFE_INTEGER) - (localOrder.get(b.productId) ?? Number.MAX_SAFE_INTEGER));
  return { visible, unavailable: [...owned.values()].filter((item) => !localOrder.has(item.productId) && !item.latestVersion) };
}

// Recommended storage policy: latest two known releases plus an active
// rollback version. Unknown versions are never recommended for auto-cleanup.
export function isOlderRetainedCandidate<T extends Installed>(group: CharacterVersionGroup<T>, version: T): boolean {
  if (version.active || compareCharacterVersions(version.version, version.version) === undefined) return false;
  const known = group.versions.filter((item) => compareCharacterVersions(item.version, item.version) === 0);
  return known.findIndex((item) => item.version === version.version) >= 2;
}
