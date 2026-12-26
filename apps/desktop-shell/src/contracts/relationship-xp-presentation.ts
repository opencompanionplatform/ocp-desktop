// Cloud owns XP, level thresholds and progress. This is presentation only.
type RelationshipXp = Readonly<{xp: number; currentLevelXp?: number; nextLevelXp?: number | null}>;
const compact = new Intl.NumberFormat("en-US", { notation: "compact", compactDisplay: "short", maximumFractionDigits: 1 });
const exact = new Intl.NumberFormat("en-US", { maximumFractionDigits: 0 });
const validXp = (value: unknown): value is number => typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
export function relationshipXpPresentation(relationship?: RelationshipXp) {
  if (!relationship || !validXp(relationship.xp)) return null;
  const xp = relationship.xp;
  const current = relationship.currentLevelXp;
  const next = relationship.nextLevelXp;
  const hasValidThresholds = validXp(current) && validXp(next) && current <= xp && xp < next;
  return {
    total: compact.format(xp),
    exactTotal: exact.format(xp),
    inLevel: hasValidThresholds ? {
      earned: compact.format(xp - current),
      required: compact.format(next - current),
      exactEarned: exact.format(xp - current),
      exactRequired: exact.format(next - current),
    } : null,
  };
}
