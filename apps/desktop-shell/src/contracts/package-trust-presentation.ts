import type { RuntimeCharacterProvenance } from "../../electron/runtime-bridge";

const labels: Record<RuntimeCharacterProvenance["source"], string> = {
  "marketplace-release": "characters.trust.marketplace",
  "marketplace-staging": "characters.trust.staging",
  "store-basic-release": "characters.trust.basic",
  "store-basic-staging": "characters.trust.basic_staging",
  "local-beta": "characters.trust.beta",
  "starter": "characters.trust.starter",
  "local-unverified": "characters.trust.local",
  "unknown": "characters.trust.unknown",
};

/** Presentation only. A badge never grants activation or install authority. */
export function characterTrustPresentation(provenance?: RuntimeCharacterProvenance) {
  const source = provenance?.source ?? "unknown";
  const marketplace = source.startsWith("marketplace-") || source.startsWith("store-basic-");
  const signed = marketplace || source === "local-beta";
  const stale = signed && provenance?.revocationStale === true;
  return {
    label: labels[source],
    stale,
    tone: stale ? "caution" : signed ? "verified" : source === "starter" ? "starter" : source === "local-unverified" ? "caution" : "unknown",
    official: marketplace && !stale && provenance?.publisherId === "ocp.official",
    signed,
    signature: signed ? "characters.trust.signature_verified" : source === "starter" ? "characters.trust.integrity_verified" : "characters.trust.not_verified",
    revocation: signed ? stale ? "characters.trust.stale" : "characters.trust.revocation_verified" : "characters.trust.revocation_na",
  };
}
