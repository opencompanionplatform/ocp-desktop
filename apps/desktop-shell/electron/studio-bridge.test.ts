import path from "node:path";
import { tmpdir } from "node:os";
import { describe, expect, it } from "vitest";

import {
  MAX_STUDIO_PACKAGE_BYTES,
  resolveStudioDevelopmentUrl,
  resolveStudioIndexPath,
  sanitizeStudioFileName,
  sanitizeStudioOAuthOpenInput,
  sanitizeStudioPackageSaveInput,
  sanitizeStudioPackageSignInput,
  sanitizeStudioProjectSaveInput,
  sanitizeStudioSkillBuildInput,
  sanitizeStudioSkillInstallInput,
  sanitizeStudioSkillTestCancelInput,
  sanitizeStudioSkillTestConsentInput,
  sanitizeStudioSkillTestInvokeInput,
  sanitizeStudioSkillTestStartInput,
} from "./studio-bridge";

describe("studio desktop bridge contract", () => {
  it("accepts only safe project/package basenames", () => {
    expect(sanitizeStudioFileName("character-bible-v1.draft.ocp", ".ocp")).toBe("character-bible-v1.draft.ocp");
    expect(sanitizeStudioFileName("character.bible.ocp-project.json", ".ocp-project.json")).toBe("character.bible.ocp-project.json");
    expect(sanitizeStudioFileName("../escape.ocp", ".ocp")).toBeNull();
    expect(sanitizeStudioFileName("C:\\escape.ocp", ".ocp")).toBeNull();
    expect(sanitizeStudioFileName("CON.ocp", ".ocp")).toBeNull();
  });

  it("rejects unknown save fields and oversized payloads", () => {
    expect(sanitizeStudioProjectSaveInput({ fileName: "demo.ocp-project.json", content: "{}", path: "D:\\escape" })).toBeNull();
    expect(sanitizeStudioProjectSaveInput({ fileName: "demo.ocp-project.json", content: "{}" })).toEqual({
      fileName: "demo.ocp-project.json",
      content: "{}",
    });
    expect(sanitizeStudioPackageSaveInput({ fileName: "demo.ocp", bytes: new Uint8Array([1, 2, 3]) })?.bytes.byteLength).toBe(3);
    expect(sanitizeStudioPackageSaveInput({ fileName: "demo.ocp", bytes: new Uint8Array(MAX_STUDIO_PACKAGE_BYTES + 1) })).toBeNull();
    expect(sanitizeStudioPackageSignInput({ bytes: new Uint8Array([1, 2, 3]) })?.bytes.byteLength).toBe(3);
    expect(sanitizeStudioPackageSignInput({ bytes: new Uint8Array([1]), path: "D:\\escape.ocp" })).toBeNull();
  });

  it("resolves Studio from source when the branded Electron executable is still a default app", () => {
    const root = path.join(tmpdir(), "ocp-qa");
    expect(resolveStudioIndexPath({
      defaultApp: true,
      resourcesPath: path.join(root, "electron", "resources"),
      moduleDir: path.join(root, "apps", "desktop-shell", "dist-electron", "electron"),
    })).toBe(path.join(root, "apps", "animation-studio", "app", "dist", "index.html"));
    expect(resolveStudioIndexPath({
      defaultApp: false,
      resourcesPath: path.join(root, "release", "resources"),
      moduleDir: path.join(root, "release", "resources", "app.asar", "dist-electron", "electron"),
    })).toBe(path.join(root, "release", "resources", "studio", "index.html"));
  });

  it("accepts only Supabase-style HTTPS authorize URLs for Desktop OAuth", () => {
    expect(sanitizeStudioOAuthOpenInput({ url: "https://example.supabase.co/auth/v1/authorize?provider=google" })?.url)
      .toBe("https://example.supabase.co/auth/v1/authorize?provider=google");
    expect(sanitizeStudioOAuthOpenInput({ url: "http://example.supabase.co/auth/v1/authorize?provider=google" })).toBeNull();
    expect(sanitizeStudioOAuthOpenInput({ url: "https://evil.example/login" })).toBeNull();
    expect(sanitizeStudioOAuthOpenInput({ url: "https://user:pass@example.supabase.co/auth/v1/authorize" })).toBeNull();
  });

  it("accepts only bounded path-safe Skill Runtime test drafts and exact session actions", () => {
    const files = [
      { path: "skill/SKILL.md", encoding: "utf8", content: "---\nname: demo-skill\ndescription: Demo.\n---\nTest." },
      { path: "skill/ocp.skill.json", encoding: "utf8", content: "{}" },
      { path: "skill/scripts/tool.wasm", encoding: "base64", content: "AGFzbQ==" },
    ];
    expect(sanitizeStudioSkillTestStartInput({ skillId: "demo-skill", files, timeoutMs: 5_000 })?.files).toHaveLength(3);
    expect(sanitizeStudioSkillTestStartInput({ skillId: "demo-skill", files: [...files, { path: "skill/../escape", encoding: "utf8", content: "x" }], timeoutMs: 5_000 })).toBeNull();
    expect(sanitizeStudioSkillTestStartInput({ skillId: "demo-skill", files, timeoutMs: 31_000 })).toBeNull();
    const sessionId = "123e4567-e89b-12d3-a456-426614174000";
    expect(sanitizeStudioSkillTestInvokeInput({ sessionId, toolName: "demo_tool", argumentsJson: "{\"x\":1}" }))
      .toEqual({ sessionId, toolName: "demo_tool", argumentsJson: "{\"x\":1}" });
    expect(sanitizeStudioSkillTestInvokeInput({ sessionId, toolName: "bad tool", argumentsJson: "{}" })).toBeNull();
    expect(sanitizeStudioSkillTestConsentInput({ sessionId, promptId: 7, choice: "allow-once" }))
      .toEqual({ sessionId, promptId: 7, choice: "allow-once" });
    expect(sanitizeStudioSkillTestConsentInput({ sessionId, promptId: 7, choice: "always" })).toBeNull();
    expect(sanitizeStudioSkillTestCancelInput({ sessionId })).toEqual({ sessionId });
  });

  it("accepts only normalized Skill build inputs for protected Desktop signing", () => {
    const files = [
      { path: "skill/SKILL.md", encoding: "utf8", content: "---\nname: demo-skill\ndescription: Demo.\n---\nBuild." },
      { path: "skill/ocp.skill.json", encoding: "utf8", content: "{}" },
    ];
    expect(sanitizeStudioSkillBuildInput({ skillId: "demo-skill", version: "1.2.3", license: "Apache-2.0", files }))
      .toEqual({ skillId: "demo-skill", version: "1.2.3", license: "Apache-2.0", files });
    expect(sanitizeStudioSkillBuildInput({ skillId: "demo-skill", version: "latest", license: "Apache-2.0", files })).toBeNull();
    expect(sanitizeStudioSkillBuildInput({ skillId: "demo-skill", version: "1.2.3", license: "Apache-2.0", files, outputPath: "C:\\escape.ocp" })).toBeNull();
  });

  it("requires the exact signed SHA guard before local Skill install", () => {
    expect(sanitizeStudioSkillInstallInput({ expectedSha256: "A".repeat(64) })).toEqual({ expectedSha256: "a".repeat(64) });
    expect(sanitizeStudioSkillInstallInput({ expectedSha256: "bad" })).toBeNull();
    expect(sanitizeStudioSkillInstallInput({ expectedSha256: "a".repeat(64), path: "C:\\escape.ocp" })).toBeNull();
  });

  it("accepts a Studio dev URL only on local HTTP", () => {
    expect(resolveStudioDevelopmentUrl("http://127.0.0.1:5174/")).toBe("http://127.0.0.1:5174/");
    expect(resolveStudioDevelopmentUrl("http://localhost:5174/")).toBe("http://localhost:5174/");
    expect(resolveStudioDevelopmentUrl("https://studio.example/")).toBeNull();
    expect(resolveStudioDevelopmentUrl("http://192.168.1.10:5174/")).toBeNull();
  });
});
