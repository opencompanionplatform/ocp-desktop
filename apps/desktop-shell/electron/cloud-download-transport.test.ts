import { describe, expect, it, vi } from "vitest";
import { openRuntimePackageResponse } from "./cloud-download-transport";

const url = "https://packages.example/private/character.ocp?signature=fixture";

describe("runtime package transport obeys the system proxy decision", () => {
  it("uses faster Node fetch for an explicit DIRECT decision and preserves request safety", async () => {
    const direct = vi.fn(async () => new Response("package", { status: 200 }));
    const chromium = vi.fn(async () => new Response("unexpected"));
    const resolveProxy = vi.fn(async () => "DIRECT");
    const signal = new AbortController().signal;
    const result = await openRuntimePackageResponse(url, {resolveProxy, fetch: chromium}, signal, direct);
    expect(result.transport).toBe("node-direct");
    expect(resolveProxy).toHaveBeenCalledWith(url);
    expect(direct).toHaveBeenCalledWith(url, {method:"GET",headers:{accept:"application/octet-stream"},redirect:"error",signal});
    expect(chromium).not.toHaveBeenCalled();
  });
  it.each(["PROXY proxy.example:8080", "PROXY proxy.example:8080; DIRECT", "SOCKS5 proxy.example:1080", ""])("does not bypass proxy/unknown route %s", async (proxy) => {
    const direct = vi.fn(async () => new Response("unexpected"));
    const chromium = vi.fn(async () => new Response("package"));
    const result = await openRuntimePackageResponse(url, {resolveProxy: async () => proxy, fetch:chromium}, new AbortController().signal, direct);
    expect(result.transport).toBe("chromium-system");
    expect(chromium).toHaveBeenCalledTimes(1);
    expect(direct).not.toHaveBeenCalled();
  });
  it("uses system transport on resolver failure", async () => {
    const direct=vi.fn(async()=>new Response("unexpected"));
    const chromium=vi.fn(async()=>new Response("package"));
    expect((await openRuntimePackageResponse(url,{resolveProxy:async()=>{throw Error("resolver")},fetch:chromium},new AbortController().signal,direct)).transport).toBe("chromium-system");
    expect(direct).not.toHaveBeenCalled();
  });
  it("falls back before body transfer if DIRECT network request fails, not for HTTP rejection", async () => {
    const chromium=vi.fn(async()=>new Response("package"));
    const direct=vi.fn(async()=>{throw Error("network")});
    const session={resolveProxy:async()=>"DIRECT",fetch:chromium}; const signal=new AbortController().signal;
    expect((await openRuntimePackageResponse(url,session,signal,direct)).transport).toBe("chromium-system");
    chromium.mockClear();
    const rejected=await openRuntimePackageResponse(url,session,signal,vi.fn(async()=>new Response("rejected",{status:403})));
    expect(rejected.response.status).toBe(403); expect(chromium).not.toHaveBeenCalled();
  });
  it("does not retry an aborted transfer or accept non-HTTPS URLs", async () => {
    const controller=new AbortController();controller.abort();
    const chromium=vi.fn(async()=>new Response("unexpected"));
    const direct=vi.fn(async()=>{throw Error("aborted")});
    const s={resolveProxy:async()=>"DIRECT",fetch:chromium};
    await expect(openRuntimePackageResponse(url,s,controller.signal,direct)).rejects.toThrow("aborted");
    await expect(openRuntimePackageResponse("http://example.test/",s,new AbortController().signal,direct)).rejects.toThrow("invalid-package-download-url");
    expect(chromium).not.toHaveBeenCalled();
  });
});
