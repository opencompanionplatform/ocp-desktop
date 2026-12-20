import path from "node:path";

export const DESKTOP_SHELL_USER_DATA_ENV = "OCP_DESKTOP_SHELL_USER_DATA";

/**
 * Resolve the persistent Electron profile before app.setPath("userData").
 *
 * The launcher may provide a recovery location when a legacy roaming profile
 * is locked or belongs to a retired Windows SID.  This value never comes from
 * a renderer or a deep-link; it is a local launcher environment boundary.
 */
export function resolveDesktopShellUserDataPath(
  appDataRoot: string,
  configuredPath: string | undefined,
): { path: string; source: "launcher" | "default" } {
  const candidate = configuredPath?.trim();
  if (!candidate) {
    return { path: path.join(appDataRoot, "OCP"), source: "default" };
  }
  if (!path.isAbsolute(candidate)) {
    throw new Error(`${DESKTOP_SHELL_USER_DATA_ENV} must be an absolute path`);
  }
  const resolved = path.resolve(candidate);
  if (path.parse(resolved).root.toLowerCase() === resolved.toLowerCase()) {
    throw new Error(`${DESKTOP_SHELL_USER_DATA_ENV} must not be a volume root`);
  }
  return { path: resolved, source: "launcher" };
}
