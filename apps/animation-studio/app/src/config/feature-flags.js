function text(value) {
  return typeof value === "string" ? value.trim() : "";
}

function publisherAllowlist(value, fallback) {
  return new Set(
    text(value || fallback)
      .split(",")
      .map((entry) => entry.trim().toLowerCase())
      .filter(Boolean),
  );
}

export function readSpriteFxAccess(env, creatorProfile) {
  const mode = text(env?.VITE_SPRITE_FX_MODE || "admin").toLowerCase();
  const normalizedMode = ["off", "admin", "public"].includes(mode) ? mode : "admin";
  const adminPublishers = publisherAllowlist(env?.VITE_SPRITE_FX_ADMIN_PUBLISHERS, "ocp.official");
  const publisherId = text(creatorProfile?.publisherId).toLowerCase();
  const adminAllowed = normalizedMode === "admin" && publisherId.length > 0 && adminPublishers.has(publisherId);
  const visible = normalizedMode === "public" || adminAllowed;
  const cloudRequested = text(env?.VITE_SPRITE_FX_CLOUD).toLowerCase() === "true";
  return {
    mode: normalizedMode,
    visible,
    localBuildEnabled: visible,
    cloudPublishEnabled: cloudRequested && (normalizedMode === "public" || adminAllowed),
    label: normalizedMode === "public" ? "Sprite Sheet FX" : "Sprite Sheet FX · Beta",
  };
}

export function readSkillStudioAccess(env, creatorProfile) {
  const mode = text(env?.VITE_SKILL_STUDIO_MODE || "beta").toLowerCase();
  const normalizedMode = ["off", "beta", "public"].includes(mode) ? mode : "beta";
  const betaPublishers = publisherAllowlist(env?.VITE_SKILL_STUDIO_BETA_PUBLISHERS, "ocp.official");
  const publisherId = text(creatorProfile?.publisherId).toLowerCase();
  const betaAllowed = normalizedMode === "beta" && publisherId.length > 0 && betaPublishers.has(publisherId);
  const visible = normalizedMode === "public" || betaAllowed;
  const cloudRequested = text(env?.VITE_SKILL_STUDIO_CLOUD).toLowerCase() === "true";
  return {
    mode: normalizedMode,
    visible,
    localBuildEnabled: visible,
    cloudPublishEnabled: cloudRequested && (normalizedMode === "public" || betaAllowed),
    label: normalizedMode === "public" ? "Skills" : "Skills · Beta",
  };
}
