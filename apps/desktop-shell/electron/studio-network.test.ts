import { describe, expect, it } from "vitest";

import {
  DEFAULT_OCP_STUDIO_CLOUD_API_URL,
  DEFAULT_OCP_STUDIO_SUPABASE_URL,
  resolveStudioCloudApiBase,
  resolveStudioSupabaseAuthBase,
  resolveStudioNetworkBases,
  sanitizeStudioAuthRequest,
  sanitizeStudioCloudRequest,
  sanitizeStudioPresignedUploadInput,
  studioCloudResponseBodyWithinLimit,
} from "./studio-network";

const BASE = new URL(DEFAULT_OCP_STUDIO_CLOUD_API_URL);
const AUTH_BASE = new URL(DEFAULT_OCP_STUDIO_SUPABASE_URL);
const ACCESS = "account-session-token";

describe("Desktop Studio network boundary", () => {
  it("binds isolated DEV Studio Auth and API to the same exact staging project", () => {
    const origin = "https://gopybdpdngmsmzncehme.supabase.co";
    const api = origin + "/functions/v1/cloud-api-staging-v2";
    const { cloud, auth } = resolveStudioNetworkBases(false, api, origin);
    expect(cloud.toString()).toBe(api);
    const request = { url: origin + "/auth/v1/settings", method: "GET", apiKey: "public-anon-key-demo-1234567890", authorization: null, contentType: null, xClientInfo: "supabase-js-web/2.57.0", body: null };
    expect(sanitizeStudioAuthRequest(request, auth)).not.toBeNull();
    expect(sanitizeStudioAuthRequest({...request,url: DEFAULT_OCP_STUDIO_SUPABASE_URL + "/auth/v1/settings"}, auth)).toBeNull();
    expect(sanitizeStudioCloudRequest({url: api + "/v1/creator/profile",method:"GET",accessToken:ACCESS,body:null}, cloud)).not.toBeNull();
    expect(() => resolveStudioNetworkBases(false, api, DEFAULT_OCP_STUDIO_SUPABASE_URL)).toThrow("environment mismatch");
    expect(() => resolveStudioNetworkBases(false, origin + "/functions/v1/cloud-api", origin)).toThrow("environment mismatch");
  });
  it("ignores Staging environment overrides inside packaged Production", () => {
    const origin = "https://gopybdpdngmsmzncehme.supabase.co";
    const { cloud, auth } = resolveStudioNetworkBases(true, origin + "/functions/v1/cloud-api-staging-v2", origin);
    expect(cloud.toString()).toBe(DEFAULT_OCP_STUDIO_CLOUD_API_URL);
    expect(auth.origin).toBe(DEFAULT_OCP_STUDIO_SUPABASE_URL);
  });
  it("pins Cloud requests to the OCP API and explicit creator routes", () => {
    expect(resolveStudioCloudApiBase(undefined).toString()).toBe(DEFAULT_OCP_STUDIO_CLOUD_API_URL);

    const profile = sanitizeStudioCloudRequest({
      url: DEFAULT_OCP_STUDIO_CLOUD_API_URL + "/v1/creator/profile",
      method: "GET",
      accessToken: ACCESS,
      body: null,
    }, BASE);
    expect(profile?.method).toBe("GET");

    const identity = sanitizeStudioCloudRequest({
      url: DEFAULT_OCP_STUDIO_CLOUD_API_URL + "/v1/creator/identity?packageId=character.bible&displayName=BIBLE",
      method: "GET",
      accessToken: ACCESS,
      body: null,
    }, BASE);
    expect(identity).not.toBeNull();

    const skillIdentity = sanitizeStudioCloudRequest({
      url: DEFAULT_OCP_STUDIO_CLOUD_API_URL + "/v1/creator/identity?packageId=skill.phase7-e2e&displayName=Phase%207%20E2E",
      method: "GET",
      accessToken: ACCESS,
      body: null,
    }, BASE);
    expect(skillIdentity).not.toBeNull();

    expect(sanitizeStudioCloudRequest({
      url: DEFAULT_OCP_STUDIO_CLOUD_API_URL + "/v1/creator/identity?packageId=plugin.demo&displayName=Plugin",
      method: "GET",
      accessToken: ACCESS,
      body: null,
    }, BASE)).toBeNull();

    expect(sanitizeStudioCloudRequest({
      url: "https://evil.example/functions/v1/cloud-api/v1/creator/profile",
      method: "GET",
      accessToken: ACCESS,
      body: null,
    }, BASE)).toBeNull();

    expect(sanitizeStudioCloudRequest({
      url: DEFAULT_OCP_STUDIO_CLOUD_API_URL + "/v1/admin/operations/summary",
      method: "GET",
      accessToken: ACCESS,
      body: null,
    }, BASE)).toBeNull();
  });

  it("allows only method/path combinations needed by Animation Studio", () => {
    for (const request of [
      { url: "/v1/creator/publishers", method: "GET", body: null },
      { url: "/v1/creator/publishers", method: "POST", body: "{}" },
      { url: "/v1/creator/keys", method: "POST", body: "{}" },
      { url: "/v1/creator/submissions?publisherId=creator.demo", method: "GET", body: null },
      { url: "/v1/creator/identity?packageId=character.bible&displayName=BIBLE&publisherId=creator.demo", method: "GET", body: null },
      { url: "/v1/creator/identity/reservations/character.bible?publisherId=creator.demo", method: "DELETE", body: null },
    ]) {
      expect(sanitizeStudioCloudRequest({
        url: DEFAULT_OCP_STUDIO_CLOUD_API_URL + request.url,
        method: request.method,
        accessToken: ACCESS,
        body: request.body,
      }, BASE)).not.toBeNull();
    }

    expect(sanitizeStudioCloudRequest({
      url: DEFAULT_OCP_STUDIO_CLOUD_API_URL + "/v1/creator/uploads",
      method: "POST",
      accessToken: ACCESS,
      body: "{\"packageId\":\"character.bible\"}",
    }, BASE)).not.toBeNull();

    expect(sanitizeStudioCloudRequest({
      url: DEFAULT_OCP_STUDIO_CLOUD_API_URL + "/v1/creator/uploads",
      method: "DELETE",
      accessToken: ACCESS,
      body: null,
    }, BASE)).toBeNull();

    expect(sanitizeStudioCloudRequest({
      url: DEFAULT_OCP_STUDIO_CLOUD_API_URL + "/v1/creator/identity/reservations/character.bible",
      method: "DELETE",
      accessToken: ACCESS,
      body: null,
    }, BASE)).not.toBeNull();
  });

  it("pins packaged Supabase Auth requests to the configured project and narrow Auth routes", () => {
    expect(resolveStudioSupabaseAuthBase(undefined).toString()).toBe(DEFAULT_OCP_STUDIO_SUPABASE_URL + "/");

    expect(sanitizeStudioAuthRequest({
      url: DEFAULT_OCP_STUDIO_SUPABASE_URL + "/auth/v1/settings",
      method: "GET",
      apiKey: "public-anon-key-demo-1234567890",
      authorization: null,
      contentType: null,
      xClientInfo: "supabase-js-web/2.57.0",
      body: null,
    }, AUTH_BASE)).not.toBeNull();

    for (const grantType of ["pkce", "refresh_token", "password"]) {
      expect(sanitizeStudioAuthRequest({
        url: DEFAULT_OCP_STUDIO_SUPABASE_URL + "/auth/v1/token?grant_type=" + grantType,
        method: "POST",
        apiKey: "public-anon-key-demo-1234567890",
        authorization: "Bearer account-session-token",
        contentType: "application/json",
        xClientInfo: "supabase-js-web/2.57.0",
        body: "{}",
      }, AUTH_BASE)).not.toBeNull();
    }

    expect(sanitizeStudioAuthRequest({
      url: DEFAULT_OCP_STUDIO_SUPABASE_URL + "/auth/v1/verify",
      method: "POST",
      apiKey: "public-anon-key-demo-1234567890",
      authorization: null,
      contentType: "application/json",
      xClientInfo: "supabase-js-web/2.57.0",
      body: JSON.stringify({ type: "magiclink", token_hash: "g".repeat(48) }),
    }, AUTH_BASE)).not.toBeNull();

    expect(sanitizeStudioAuthRequest({
      url: DEFAULT_OCP_STUDIO_SUPABASE_URL + "/auth/v1/token?grant_type=implicit",
      method: "POST",
      apiKey: "public-anon-key-demo-1234567890",
      authorization: "Bearer account-session-token",
      contentType: "application/json",
      xClientInfo: null,
      body: "{}",
    }, AUTH_BASE)).toBeNull();

    expect(sanitizeStudioAuthRequest({
      url: "https://evil.example/auth/v1/settings",
      method: "GET",
      apiKey: "public-anon-key-demo-1234567890",
      authorization: null,
      contentType: null,
      xClientInfo: null,
      body: null,
    }, AUTH_BASE)).toBeNull();

    expect(sanitizeStudioAuthRequest({
      url: DEFAULT_OCP_STUDIO_SUPABASE_URL + "/rest/v1/profiles",
      method: "GET",
      apiKey: "public-anon-key-demo-1234567890",
      authorization: null,
      contentType: null,
      xClientInfo: null,
      body: null,
    }, AUTH_BASE)).toBeNull();
  });

  it("accepts only signed Cloudflare R2 PUT capability URLs", () => {
    const query = new URLSearchParams({
      "X-Amz-Algorithm": "AWS4-HMAC-SHA256",
      "X-Amz-Credential": "AKIAEXAMPLE/20260913/auto/s3/aws4_request",
      "X-Amz-Date": "20260913T010203Z",
      "X-Amz-Expires": "900",
      "X-Amz-SignedHeaders": "host",
      "X-Amz-Signature": "a".repeat(64),
    });
    const url = "https://ocp-packages.0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com/creator-staging/demo.ocp?" + query;
    expect(sanitizeStudioPresignedUploadInput({
      url,
      bytes: new Uint8Array([1, 2, 3]),
    })?.bytes.byteLength).toBe(3);

    expect(sanitizeStudioPresignedUploadInput({
      url: "https://example.com/demo.ocp?" + query,
      bytes: new Uint8Array([1]),
    })).toBeNull();
    expect(sanitizeStudioPresignedUploadInput({
      url: "https://ocp-packages.0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com/demo.ocp",
      bytes: new Uint8Array([1]),
    })).toBeNull();
  });

  it("caps proxied Cloud response bodies", () => {
    expect(studioCloudResponseBodyWithinLimit("{}")).toBe(true);
    expect(studioCloudResponseBodyWithinLimit("x".repeat(2_000_001))).toBe(false);
  });
});
