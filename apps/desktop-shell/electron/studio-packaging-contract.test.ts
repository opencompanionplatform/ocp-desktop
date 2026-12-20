import { readFileSync } from "node:fs";
import path from "node:path";

import { describe, expect, it } from "vitest";

const packageJson = JSON.parse(readFileSync(path.join(__dirname, "../package.json"), "utf8")) as {
  scripts: Record<string, string>;
  dependencies?: Record<string, string>;
  devDependencies?: Record<string, string>;
  build: { extraResources: Array<{ from: string; to: string }> };
};

describe("Desktop Studio signer packaging contract", () => {
  it("ships Electron main-process runtime dependencies in production packages", () => {
    expect(packageJson.dependencies?.jose).toBeTruthy();
    expect(packageJson.devDependencies?.jose).toBeUndefined();
  });

  it("builds both native signer architectures before Windows packaging", () => {
    expect(packageJson.scripts["build:signers"]).toContain("x86_64-pc-windows-msvc");
    expect(packageJson.scripts["build:signers"]).toContain("aarch64-pc-windows-msvc");
    expect(packageJson.scripts["package:win:x64"]).toContain("npm run build:signers");
    expect(packageJson.scripts["package:win:arm64"]).toContain("npm run build:signers");
    expect(packageJson.scripts["dist:win:x64"]).toContain("npm run build:signers");
    expect(packageJson.scripts["dist:win:arm64"]).toContain("npm run build:signers");
  });

  it("builds production Skill test host + worker for both Windows architectures", () => {
    expect(packageJson.scripts["build:skill-test-tools"]).toContain("-p ocp-skill-test-host");
    expect(packageJson.scripts["build:skill-test-tools"]).toContain("-p ocp-skill-worker");
    expect(packageJson.scripts["build:skill-test-tools"]).toContain("x86_64-pc-windows-msvc");
    expect(packageJson.scripts["build:skill-test-tools"]).toContain("aarch64-pc-windows-msvc");
    for (const script of ["package:win:x64", "package:win:arm64", "dist:win:x64", "dist:win:arm64"]) {
      expect(packageJson.scripts[script]).toContain("npm run build:skill-test-tools");
    }
  });

  it("ships architecture-labelled Skill test host + worker binaries", () => {
    const resources = packageJson.build.extraResources;
    expect(resources).toEqual(expect.arrayContaining([
      expect.objectContaining({ from: "../../target/x86_64-pc-windows-msvc/release/ocp-skill-test-host.exe", to: "tools/ocp-skill-test-host-x64.exe" }),
      expect.objectContaining({ from: "../../target/aarch64-pc-windows-msvc/release/ocp-skill-test-host.exe", to: "tools/ocp-skill-test-host-arm64.exe" }),
      expect.objectContaining({ from: "../../target/x86_64-pc-windows-msvc/release/ocp-skill-worker.exe", to: "tools/ocp-skill-worker-x64.exe" }),
      expect.objectContaining({ from: "../../target/aarch64-pc-windows-msvc/release/ocp-skill-worker.exe", to: "tools/ocp-skill-worker-arm64.exe" }),
    ]));
  });

  it("ships architecture-labelled signer binaries as Electron resources", () => {
    const resources = packageJson.build.extraResources;
    expect(resources).toEqual(expect.arrayContaining([
      expect.objectContaining({
        from: "../../target/x86_64-pc-windows-msvc/release/ocp-package-signer.exe",
        to: "tools/ocp-package-signer-x64.exe",
      }),
      expect.objectContaining({
        from: "../../target/aarch64-pc-windows-msvc/release/ocp-package-signer.exe",
        to: "tools/ocp-package-signer-arm64.exe",
      }),
    ]));
  });
});
