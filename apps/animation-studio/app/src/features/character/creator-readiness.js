export function isCloudVerificationRecent(verifiedAt, now = Date.now()) {
  return Number.isSafeInteger(verifiedAt) && verifiedAt > 0 && Number.isFinite(now) && now >= verifiedAt && now - verifiedAt < 60000;
}

function safeText(value) {
  return typeof value === "string" ? value.trim() : "";
}
// Pure display projection; recent remote verification must be supplied separately.
export function getCreatorReadiness({ session, profile, cloudReady, cloudSessionVerified, desktopBridgeAvailable, desktopEnvironment }) {
  const verified = cloudReady === true && cloudSessionVerified === true &&
    typeof session?.accessToken === "string" && session.accessToken.length >= 8 &&
    typeof session?.user?.id === "string" && session.user.id.length > 0;
  const hasCachedSession = Boolean(session?.accessToken && session?.user);
  const publisherId = verified ? safeText(profile?.publisherId) : "";
  const provider = session?.user?.provider === "google" ? "Google"
    : ["microsoft", "azure"].includes(session?.user?.provider) ? "Microsoft" : "OCP Account";
  const account = !cloudReady
    ? { code: "cloud-unavailable", value: "Cloud not configured" }
    : verified
      ? { code: "signed-in", value: provider + " recently verified" }
      : { code: hasCachedSession ? "unverified" : "signed-out",
        value: hasCachedSession ? "Cloud session not verified" : "Not signed in" };
  const publisher = publisherId
    ? { code: "selected", value: publisherId, detail: safeText(profile?.displayName) }
    : { code: "not-selected", value: verified ? "Creator setup required" : "Verify Cloud session to select a Publisher" };
  let signer;
  if (!desktopBridgeAvailable) {
    signer = { code: "unavailable", value: "Desktop signer unavailable", detail: "Browser preview cannot verify this PC." };
  } else if (!desktopEnvironment || typeof desktopEnvironment !== "object") {
    signer = { code: "unknown", value: "Status unavailable", detail: "Studio has not received a Desktop environment report." };
  } else if (!verified) {
    signer = { code: "no-account", value: "Cloud session verification required" };
  } else if (!publisherId) {
    signer = { code: "no-publisher", value: "Publisher verification required" };
  } else if (typeof desktopEnvironment.signingAvailable !== "boolean") {
    signer = { code: "unknown", value: "Malformed signer status", detail: "Desktop signer flag is not a boolean." };
  } else if (desktopEnvironment.signingAvailable !== true) {
    signer = { code: "missing", value: "Not provisioned", detail: "This PC has no accessible protected signing identity." };
  } else if (safeText(desktopEnvironment.signingPublisherId) !== publisherId) {
    signer = { code: "mismatch", value: "Publisher mismatch", detail: "The protected signer belongs to a different Publisher." };
  } else {
    signer = { code: "ready", value: "Ready · Publisher matches", detail: "Protected signer matches; Cloud and upload permissions must be checked separately." };
  }
  return { account, publisher, signer };
}
