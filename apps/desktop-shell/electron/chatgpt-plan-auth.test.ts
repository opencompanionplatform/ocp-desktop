import { describe, expect, it } from "vitest";

import {
  CHATGPT_AGENT_NAME,
  CHATGPT_DYNAMIC_CLIENT_ID,
  CHATGPT_PLAN_PROVIDER_ID,
  CHATGPT_PLAN_REQUEST_POLICY,
  buildChatGPTPlanRegistrationStart,
  createExtAgentHostId,
  hasChatGPTPlanUsage,
  projectChatGPTPlanProfile,
  sanitizeChatGPTPlanConnectionSummary,
  sanitizeExtAgentHostId,
  type ChatGPTPlanProtectedProfile,
} from "./chatgpt-plan-auth";

const HOST_ID = "urn:uuid:123e4567-e89b-42d3-a456-426614174000";
const PROFILE_ID = "123e4567-e89b-42d3-a456-426614174001";

function protectedProfile(overrides: Partial<ChatGPTPlanProtectedProfile> = {}): ChatGPTPlanProtectedProfile {
  return {
    profileId: PROFILE_ID,
    email: "user@example.com",
    displayName: "Example User",
    workspaceLabel: "Personal",
    issuer: "https://auth.openai.com",
    subject: "subject-1",
    clientId: "issued-client-1",
    extAgentHostId: HOST_ID,
    idToken: "id-secret-never-render",
    accessToken: "access-secret-never-render",
    refreshToken: "refresh-secret-never-render",
    scopes: ["openid", "profile", "email", "offline_access", "chatgpt.tokens.use.direct", "resource.invoke"],
    expiresAtMs: 2_000_000_000_000,
    ...overrides,
  };
}

describe("ChatGPT plan auth boundary", () => {
  it("creates and validates one installation-scoped ext_agent_host_id", () => {
    expect(createExtAgentHostId(() => "123e4567-e89b-42d3-a456-426614174000")).toBe(HOST_ID);
    expect(sanitizeExtAgentHostId(HOST_ID.toUpperCase())).toBe(HOST_ID);
    expect(sanitizeExtAgentHostId("123e4567-e89b-42d3-a456-426614174000")).toBeNull();
  });

  it("uses the documented dynamic registration entry point without a client secret", () => {
    expect(buildChatGPTPlanRegistrationStart(HOST_ID)).toEqual({
      clientId: CHATGPT_DYNAMIC_CLIENT_ID,
      extAgentHostId: HOST_ID,
      agentNameHint: CHATGPT_AGENT_NAME,
    });
    expect(buildChatGPTPlanRegistrationStart("bad-host")).toBeNull();
  });

  it("keeps ChatGPT-plan usage distinct from ordinary API-key providers", () => {
    expect(CHATGPT_PLAN_PROVIDER_ID).toBe("chatgpt-plan");
    expect(hasChatGPTPlanUsage(["chatgpt.tokens.use.direct", "resource.invoke"])).toBe(true);
    expect(hasChatGPTPlanUsage(["openid", "profile"])).toBe(false);
    expect(CHATGPT_PLAN_REQUEST_POLICY).toEqual({
      store: false,
      stream: true,
      supportsAudioInput: false,
      supportsTranscriptionApi: false,
      supportsPersistentPreviousResponseIdOverHttp: false,
    });
  });

  it("projects only renderer-safe metadata and never returns OAuth credentials", () => {
    const projection = projectChatGPTPlanProfile(protectedProfile(), 1_900_000_000_000);
    expect(projection).toEqual({
      version: 1,
      providerId: "chatgpt-plan",
      profileId: PROFILE_ID,
      status: "connected",
      email: "user@example.com",
      displayName: "Example User",
      workspaceLabel: "Personal",
      planUsageEnabled: true,
      expiresAtMs: 2_000_000_000_000,
    });
    const serialized = JSON.stringify(projection);
    expect(serialized).not.toContain("access-secret-never-render");
    expect(serialized).not.toContain("refresh-secret-never-render");
    expect(serialized).not.toContain("id-secret-never-render");
    expect(serialized).not.toContain("issued-client-1");
    expect(serialized).not.toContain(HOST_ID);
  });

  it("fails closed if a renderer projection contains secret or unknown fields", () => {
    const safe = projectChatGPTPlanProfile(protectedProfile(), 1_900_000_000_000);
    expect(safe).not.toBeNull();
    expect(sanitizeChatGPTPlanConnectionSummary(safe)).toEqual(safe);
    expect(sanitizeChatGPTPlanConnectionSummary({ ...safe, accessToken: "leak" })).toBeNull();
    expect(projectChatGPTPlanProfile(protectedProfile({ expiresAtMs: 1_800_000_000_000 }), 1_900_000_000_000)?.status).toBe("expired");
  });
});
