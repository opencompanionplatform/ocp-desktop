import { readFileSync } from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";

import {
  CHATGPT_PLAN_USAGE_SCOPE,
  CHATGPT_RESOURCE_INVOKE_SCOPE,
  projectChatGPTPlanProfile,
  type ChatGPTPlanProtectedProfile,
} from "./chatgpt-plan-auth";

const PROFILE: ChatGPTPlanProtectedProfile = {
  profileId: "123e4567-e89b-42d3-a456-426614174000",
  email: "person@example.test",
  displayName: "Test Person",
  workspaceLabel: "Personal",
  issuer: "https://auth.openai.com",
  subject: "subject-1",
  clientId: "issued-client-id",
  extAgentHostId: "urn:uuid:123e4567-e89b-42d3-a456-426614174001",
  idToken: "id-token-must-never-render",
  accessToken: "access-token-must-never-render",
  refreshToken: "refresh-token-must-never-render",
  scopes: [CHATGPT_RESOURCE_INVOKE_SCOPE, CHATGPT_PLAN_USAGE_SCOPE],
  expiresAtMs: Date.now() + 60_000,
};

describe("Phase 8 secret projection closeout", () => {
  it("projects a ChatGPT-plan account without any protected credential fields", () => {
    const projected = projectChatGPTPlanProfile(PROFILE);
    expect(projected).not.toBeNull();
    const encoded = JSON.stringify(projected);
    expect(encoded).not.toContain(PROFILE.idToken);
    expect(encoded).not.toContain(PROFILE.accessToken);
    expect(encoded).not.toContain(PROFILE.refreshToken);
    expect(encoded).not.toContain(PROFILE.clientId);
    expect(encoded).not.toContain(PROFILE.extAgentHostId);
    for (const key of ["idToken", "accessToken", "refreshToken", "clientId", "extAgentHostId"]) {
      expect(encoded).not.toContain(`"${key}"`);
    }
  });

  it("does not expose token-shaped fields through the renderer preload contract", () => {
    const preload = readFileSync(path.join(__dirname, "preload.ts"), "utf8");
    for (const forbidden of ["accessToken", "refreshToken", "idToken", "clientSecret", "credentialValue"]) {
      expect(preload).not.toContain(forbidden);
    }
  });

  it("keeps Control Center credential state presence-only", () => {
    const contract = readFileSync(path.join(__dirname, "../src/contracts/control-center.ts"), "utf8");
    expect(contract).toContain("openAiRealtimePresent: boolean");
    expect(contract).toContain("openAiCompatiblePresent: boolean");
    expect(contract).toContain("geminiPresent: boolean");
    for (const forbidden of ["accessToken:", "refreshToken:", "idToken:", "apiKey:", "credentialValue:"]) {
      expect(contract).not.toContain(forbidden);
    }
  });
});
