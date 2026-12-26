/**
 * Large signed R2 downloads use Node's direct transport only when Chromium's
 * per-URL system proxy resolver explicitly returns DIRECT. Proxy/PAC routes
 * and unknown resolver results retain Chromium's established network policy.
 * Both routes use normal TLS verification, no redirects, and the caller's
 * byte/deadline/signature checks. No URL or bearer grant is logged.
 */
import { isSignedR2PackageUrl, openSignedR2RangeResponse } from "./signed-r2-range-download.js";

export type RuntimePackageTransport = "node-direct" | "chromium-system";
export interface PackageDownloadSession {
  resolveProxy(url: string): Promise<string>;
  fetch(url: string, init: RequestInit): Promise<Response>;
}

export async function openRuntimePackageResponse(
  url: string,
  cloudSession: PackageDownloadSession,
  signal: AbortSignal,
  directFetch: typeof globalThis.fetch = globalThis.fetch,
): Promise<{ response: Response; transport: RuntimePackageTransport }> {
  const target = new URL(url);
  if (target.protocol !== "https:" || target.username || target.password || target.hash) {
    throw new TypeError("invalid-package-download-url");
  }
  const init: RequestInit = {
    method: "GET",
    headers: { accept: "application/octet-stream" },
    redirect: "error",
    signal,
  };
  let proxy = "";
  try { proxy = await cloudSession.resolveProxy(url); } catch { /* system transport remains authoritative */ }
  if (proxy.trim().toUpperCase() === "DIRECT") {
    try {
      return { response: await (isSignedR2PackageUrl(url) ? openSignedR2RangeResponse(url, signal, directFetch) : directFetch(url, init)), transport: "node-direct" };
    } catch (reason) {
      if (signal.aborted) throw reason;
      // A direct DNS/TLS/network failure before any body is received can use
      // the existing Chromium transport. Never retry an HTTP rejection.
    }
  }
  return { response: await cloudSession.fetch(url, init), transport: "chromium-system" };
}
