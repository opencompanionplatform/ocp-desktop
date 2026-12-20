import { readFileSync } from "node:fs";
import path from "node:path";

import { describe, expect, it } from "vitest";

import { studioSkillTestToolPaths } from "./studio-skill-test";

const source = readFileSync(path.join(__dirname, "studio-skill-test.ts"), "utf8");

describe("Studio Skill Runtime test tool resolution", () => {
  it("uses architecture-labelled packaged tools without renderer-controlled paths", () => {
    const x64 = studioSkillTestToolPaths({
      packaged: true,
      resourcesPath: "D:\\OCP\\resources",
      dirname: "D:\\OCP\\resources\\app.asar\\dist-electron\\electron",
      arch: "x64",
    });
    expect(x64.host).toBe(path.join("D:\\OCP\\resources", "tools", "ocp-skill-test-host-x64.exe"));
    expect(x64.worker).toBe(path.join("D:\\OCP\\resources", "tools", "ocp-skill-worker-x64.exe"));

    const arm64 = studioSkillTestToolPaths({
      packaged: true,
      resourcesPath: "D:\\OCP\\resources",
      dirname: "D:\\OCP\\resources\\app.asar\\dist-electron\\electron",
      arch: "arm64",
    });
    expect(arm64.host).toContain("ocp-skill-test-host-arm64.exe");
    expect(arm64.worker).toContain("ocp-skill-worker-arm64.exe");
  });

  it("fails closed for unsupported host architectures", () => {
    expect(studioSkillTestToolPaths({ packaged: true, resourcesPath: "D:\\OCP", dirname: "D:\\OCP", arch: "ia32" }))
      .toEqual({ host: "", worker: "" });
  });

  it("owns timeout, cancellation and cleanup in Desktop instead of the browser", () => {
    expect(source).toContain('reject(new Error("skill-test-timeout"))');
    expect(source).toContain("this.child.kill()");
    expect(source).toContain("rmSync(directory, { recursive: true, force: true })");
    expect(source).toContain('action: "invoke"');
    expect(source).toContain('action: "consent"');
    expect(source).not.toContain("window.");
  });
});
