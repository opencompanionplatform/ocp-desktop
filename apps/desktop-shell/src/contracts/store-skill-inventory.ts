export type InstalledStoreSkill = Readonly<{ packageId: string; version: string }>;

/** A bounded, deterministic page for an arbitrarily large installed-Skill registry.
 * No package mutation or capability changes: this drives presentation only. */
export function selectInstalledStoreSkills<T extends InstalledStoreSkill>(
  skills: readonly T[],
  query: string,
  requestedPage: number,
  pageSize = 8,
): Readonly<{ items: readonly T[]; total: number; pages: number; page: number }> {
  const normalized = query.trim().toLocaleLowerCase();
  const perPage = Math.max(1, Math.min(100, Math.trunc(pageSize) || 8));
  const matching = skills
    .filter((skill) => skill.packageId.startsWith("skill.") &&
      (!normalized || skill.packageId.toLocaleLowerCase().includes(normalized)))
    .slice()
    .sort((left, right) => left.packageId.localeCompare(right.packageId));
  const pages = Math.max(1, Math.ceil(matching.length / perPage));
  const page = Number.isFinite(requestedPage) ? Math.min(pages - 1, Math.max(0, Math.trunc(requestedPage))) : 0;
  return { items: matching.slice(page * perPage, (page + 1) * perPage), total: matching.length, pages, page };
}
