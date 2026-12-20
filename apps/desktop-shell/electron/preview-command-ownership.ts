import type { PreviewOwner } from "./runtime-bridge";

export type PreviewLease<Window> = Readonly<{ owner: PreviewOwner; window: Window | null; generation: number }>;
type OwnedPreviewLease<Window> = PreviewLease<Window> & Readonly<{ owner: Exclude<PreviewOwner, "none">; window: Window }>;

// The renderer never supplies a lease. The trusted Main-side caller record
// must match both the active window identity and its assigned view.
export function ownedPreviewLease<Window>(
  lease: PreviewLease<Window> | null,
  caller: Readonly<{ window: Window; view: string }>,
): OwnedPreviewLease<Window> | null {
  if (!lease || lease.owner === "none" || lease.window !== caller.window || lease.owner !== caller.view) return null;
  return lease as OwnedPreviewLease<Window>;
}
