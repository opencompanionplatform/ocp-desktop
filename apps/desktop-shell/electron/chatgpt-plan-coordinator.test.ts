import { describe, expect, it, vi } from "vitest";

import { buildAuthorizationUrl, createPkcePair } from "./chatgpt-plan-coordinator";

const HOST_ID = "urn:uuid:123e4567-e89b-42d3-a456-426614174000";

describe("ChatGPT plan OAuth coordinator contract", () => {
  it("builds PKCE S256 values without a client secret", () => {
    const pair = createPkcePair();
    expect(pair.verifier.length).toBeGreaterThanOrEqual(43);
    expect(pair.challenge.length).toBeGreaterThanOrEqual(43);
    expect(pair.verifier).not.toBe(pair.challenge);
  });

  it("builds first-registration authorize URL with bounded documented metadata", () => {
    const url = new URL(buildAuthorizationUrl({
      clientId: "dynamic_agent_client",
      extAgentHostId: HOST_ID,
      redirectUri: "http://127.0.0.1:43123/auth/callback",
      state: "state-1",
      nonce: "nonce-1",
      codeChallenge: "challenge-1",
      newRegistration: true,
    }));
    expect(url.origin + url.pathname).toBe("https://auth.openai.com/api/accounts/authorize");
    expect(url.searchParams.get("response_type")).toBe("code");
    expect(url.searchParams.get("client_id")).toBe("dynamic_agent_client");
    expect(url.searchParams.get("agent_name_hint")).toBe("open_companion_platform");
    expect(url.searchParams.get("ext_agent_host_id")).toBe(HOST_ID);
    expect(url.searchParams.get("code_challenge_method")).toBe("S256");
    expect(url.searchParams.get("scope")).toContain("chatgpt.tokens.use.direct");
    expect(url.searchParams.get("scope")).toContain("resource.invoke");
    expect([...url.searchParams.keys()]).not.toContain("client_secret");
  });

  it("reuses issued client registration without sending agent_name_hint", () => {
    const url = new URL(buildAuthorizationUrl({
      clientId: "issued-client-id",
      extAgentHostId: HOST_ID,
      redirectUri: "http://127.0.0.1:43124/auth/callback",
      state: "state-2",
      nonce: "nonce-2",
      codeChallenge: "challenge-2",
      idTokenHint: "opaque-id-token",
      newRegistration: false,
    }));
    expect(url.searchParams.get("client_id")).toBe("issued-client-id");
    expect(url.searchParams.has("agent_name_hint")).toBe(false);
    expect(url.searchParams.get("id_token_hint")).toBe("opaque-id-token");
  });

  it("never writes OAuth values through logging helpers", () => {
    const spy = vi.spyOn(console, "info").mockImplementation(() => undefined);
    createPkcePair();
    expect(spy).not.toHaveBeenCalled();
  });
});
