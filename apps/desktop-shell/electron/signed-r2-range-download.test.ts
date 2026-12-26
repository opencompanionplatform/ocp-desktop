import { describe, expect, it, vi } from "vitest";
import { isSignedR2PackageUrl, openSignedR2RangeResponse } from "./signed-r2-range-download.js";
const url = "https://ocp-packages-staging.1234567890abcdef1234567890abcdef.r2.cloudflarestorage.com/nene.ocp?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Signature="+"a".repeat(64);
const data = new Uint8Array([1,2,3,4,5,6,7,8,9]);
const options = {chunkBytes:4,retryChunkBytes:2,rangeTimeoutMs:1000};
function responseFor(init?:RequestInit, mismatch=false) {
  const range = new Headers(init?.headers).get("range")!;
  const [,s,e] = /^bytes=(\d+)-(\d+)$/.exec(range)!;
  const start=Number(s),end=Math.min(Number(e),data.length-1);
  return new Response(data.slice(start,end+1),{status:206,headers:{"content-range":`bytes ${mismatch?start+1:start}-${end}/${data.length}`,"content-length":String(end-start+1)}});
}
describe("signed R2 byte ranges",()=>{
  it("limits segmentation to signed R2 package URLs",()=>{
    expect(isSignedR2PackageUrl(url)).toBe(true);
    expect(isSignedR2PackageUrl(url.replace("r2.cloudflarestorage.com","example.com"))).toBe(false);
  });
  it("reassembles identical bytes, including tail",async()=>{
    const fetcher=vi.fn(async (_url:unknown,init?:RequestInit)=>responseFor(init));
    const response=await openSignedR2RangeResponse(url,new AbortController().signal,fetcher as typeof fetch,options);
    expect(response.headers.get("content-length")).toBe("9");
    expect(new Uint8Array(await response.arrayBuffer())).toEqual(data);
    expect(fetcher).toHaveBeenCalledTimes(3);
  });
  it("retries transient range at same offset in smaller segments",async()=>{
    let failed=false;
    const requests:string[]=[];
    const fetcher=vi.fn(async (_url:unknown,init?:RequestInit)=>{
      const range=new Headers(init?.headers).get("range")!;
      requests.push(range);
      if(range==="bytes=4-7"&&!failed){failed=true;throw new Error("timeout");}
      return responseFor(init);
    });
    const response=await openSignedR2RangeResponse(url,new AbortController().signal,fetcher as typeof fetch,options);
    expect(new Uint8Array(await response.arrayBuffer())).toEqual(data);
    expect(requests).toEqual(["bytes=0-3","bytes=4-7","bytes=4-5","bytes=6-8"]);
  });
  it("rejects inconsistent range metadata without retry",async()=>{
    const fetcher=vi.fn(async (_url:unknown,init?:RequestInit)=>responseFor(init,true));
    await expect(openSignedR2RangeResponse(url,new AbortController().signal,fetcher as typeof fetch,options)).rejects.toThrow("range-metadata-mismatch");
    expect(fetcher).toHaveBeenCalledTimes(1);
  });
  it("preserves HTTP rejection without retry",async()=>{
    const fetcher=vi.fn(async()=>new Response(null,{status:403}));
    expect((await openSignedR2RangeResponse(url,new AbortController().signal,fetcher as typeof fetch,options)).status).toBe(403);
    expect(fetcher).toHaveBeenCalledTimes(1);
  });
  it("falls back to normal full response when ranges ignored",async()=>{
    const fetcher=vi.fn(async()=>new Response(data,{status:200}));
    const response=await openSignedR2RangeResponse(url,new AbortController().signal,fetcher as typeof fetch,options);
    expect(new Uint8Array(await response.arrayBuffer())).toEqual(data);
    expect(fetcher).toHaveBeenCalledTimes(2);
  });
});
