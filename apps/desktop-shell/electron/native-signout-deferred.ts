export type NativeSignOutAccount = {
  signedIn: boolean;
  userId?: string | null;
  deviceId?: string | null;
};

export type DeferredNativeSignOut = {
  userId: string;
  deviceId: string;
};

export type DeferredNativeSignOutDecision = "wait" | "submit" | "clear";

export function createDeferredNativeSignOut(account: NativeSignOutAccount | null | undefined): DeferredNativeSignOut | null {
  if (!account?.signedIn) return null;
  const userId = String(account.userId ?? "").trim();
  if (!userId) return null;
  return {
    userId,
    deviceId: String(account.deviceId ?? "").trim(),
  };
}

export function resolveDeferredNativeSignOut(
  pending: DeferredNativeSignOut,
  account: NativeSignOutAccount | null | undefined,
  commandChannelLive: boolean,
): DeferredNativeSignOutDecision {
  // A temporarily missing snapshot must not erase the user's native sign-out
  // intent. Wait for the same Runtime owner to become observable again.
  if (!account) return "wait";
  if (!account.signedIn) return "clear";

  const userId = String(account.userId ?? "").trim();
  const deviceId = String(account.deviceId ?? "").trim();
  if (!userId || userId !== pending.userId) return "clear";
  if (pending.deviceId && deviceId && deviceId !== pending.deviceId) return "clear";
  if (!commandChannelLive) return "wait";
  return "submit";
}
