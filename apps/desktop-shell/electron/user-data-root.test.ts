import { tmpdir } from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { resolveDesktopShellUserDataPath } from "./user-data-root";

describe("resolveDesktopShellUserDataPath", () => {
  const appDataRoot = path.join(tmpdir(), "ocp-qa", "app-data");
  const recoveryPath = path.join(tmpdir(), "ocp-qa", "Open Companion Platform", "data", "desktop-shell");
  it("keeps the stable OCP profile as the default", () => {
    expect(resolveDesktopShellUserDataPath(appDataRoot, undefined)).toEqual({
      path: path.join(appDataRoot, "OCP"), source: "default",
    });
  });

  it("uses an absolute launcher recovery profile", () => {
    expect(resolveDesktopShellUserDataPath(appDataRoot, recoveryPath)).toEqual({
      path: path.resolve(recoveryPath), source: "launcher",
    });
  });

  it("rejects relative paths and volume roots", () => {
    expect(() => resolveDesktopShellUserDataPath(appDataRoot, "relative")).toThrow("must be an absolute path");
    expect(() => resolveDesktopShellUserDataPath(appDataRoot, path.parse(appDataRoot).root)).toThrow("must not be a volume root");
  });
});
