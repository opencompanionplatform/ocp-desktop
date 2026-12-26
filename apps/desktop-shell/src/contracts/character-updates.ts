export type CatalogCharacterVersion = Readonly<{ packageId: string; version: string }>;
type InstalledVersion = Readonly<{ packageId: string; version: string }>;

function parseVersion(value: string): { core: number[]; pre: string[] } | undefined {
  const match = /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/.exec(value);
  if (!match || value.length > 64) return undefined;
  const core = match.slice(1, 4).map(Number);
  const pre = match[4]?.split(".") ?? [];
  if (!core.every(Number.isSafeInteger) || pre.some((part) => /^0[0-9]+$/.test(part))) return undefined;
  return { core, pre };
}

export function compareCharacterVersions(a: string, b: string): number | undefined {
  const left = parseVersion(a), right = parseVersion(b);
  if (!left || !right) return undefined;
  for (let i = 0; i < 3; i++) if (left.core[i] !== right.core[i]) return Math.sign(left.core[i] - right.core[i]);
  if (!left.pre.length || !right.pre.length) return Math.sign(right.pre.length - left.pre.length);
  for (let i = 0; i < Math.min(left.pre.length, right.pre.length); i++) {
    const x = left.pre[i], y = right.pre[i];
    if (x === y) continue;
    const xn = /^[0-9]+$/.test(x), yn = /^[0-9]+$/.test(y);
    if (xn && yn) return Math.sign(x.length - y.length) || (x > y ? 1 : -1);
    if (xn !== yn) return xn ? -1 : 1;
    return x > y ? 1 : -1;
  }
  return Math.sign(left.pre.length - right.pre.length);
}

// Only suggest strictly newer catalog versions, never an already installed
// version or a downgrade. Multiple installed rollback versions share one badge.
export function characterUpdates(installed: readonly InstalledVersion[], catalog: readonly CatalogCharacterVersion[]): Map<string, string> {
  const updates = new Map<string, string>();
  for (const item of catalog) {
    const versions = installed.filter((local) => local.packageId === item.packageId);
    if (versions.length && versions.every((local) => compareCharacterVersions(item.version, local.version) === 1)) {
      updates.set(item.packageId, item.version);
    }
  }
  return updates;
}
