/**
 * Read an immutable signed R2 object through bounded serial byte ranges.
 * Each response must bind its exact range and total length; the native
 * installer still checks the full archive SHA-256 and package signature.
 */
const LARGE_CHUNK = 1024 * 1024;
const RETRY_CHUNK = 256 * 1024;
const MAX_BYTES = 128 * 1024 * 1024;
const RANGE_TIMEOUT_MS = 12_000;

type Chunk = { bytes: Uint8Array; total: number };
type RangeResult = Chunk | { passthrough: Response };

class RangeContractError extends Error {}

export function isSignedR2PackageUrl(url: string): boolean {
  try {
    const value = new URL(url);
    return value.protocol === "https:" && !value.username && !value.password && !value.hash
      && /^[a-z0-9][a-z0-9.-]{1,61}\.[a-z0-9]{16,64}\.r2\.cloudflarestorage\.com$/i.test(value.hostname)
      && value.searchParams.get("X-Amz-Algorithm") === "AWS4-HMAC-SHA256"
      && /^[a-f0-9]{64}$/i.test(value.searchParams.get("X-Amz-Signature") ?? "")
      && value.pathname.endsWith(".ocp");
  } catch { return false; }
}

export async function openSignedR2RangeResponse(
  url: string,
  parentSignal: AbortSignal,
  fetchImpl: typeof globalThis.fetch,
  options: { chunkBytes?: number; retryChunkBytes?: number; rangeTimeoutMs?: number } = {},
): Promise<Response> {
  const chunkSize = options.chunkBytes ?? LARGE_CHUNK;
  const smaller = options.retryChunkBytes ?? RETRY_CHUNK;
  const timeoutMs = options.rangeTimeoutMs ?? RANGE_TIMEOUT_MS;
  const stopped = new AbortController();
  const rootSignal = AbortSignal.any([parentSignal, stopped.signal]);

  async function requestRange(start: number, size: number, knownTotal?: number): Promise<RangeResult> {
    const requestedEnd = knownTotal === undefined ? start + size - 1 : Math.min(knownTotal - 1, start + size - 1);
    const signal = AbortSignal.any([rootSignal, AbortSignal.timeout(timeoutMs)]);
    const response = await fetchImpl(url, {
      method: "GET",
      headers: { accept: "application/octet-stream", "accept-encoding": "identity", range: `bytes=${start}-${requestedEnd}` },
      redirect: "error",
      signal,
    });
    // Some endpoints ignore Range; preserve the initial response and existing
    // status handling, but never append a full response after progress.
    if (start === 0 && knownTotal === undefined && response.status !== 206) {
      return { passthrough: response };
    }
    const invalid = async (reason: string): Promise<never> => {
      await response.body?.cancel().catch(() => undefined);
      throw new RangeContractError(reason);
    };
    if (response.status !== 206) return invalid("range-status-invalid");
    const match = /^bytes (\d+)-(\d+)\/(\d+)$/.exec(response.headers.get("content-range") ?? "");
    if (!match) return invalid("range-header-invalid");
    const [offset, end, total] = match.slice(1).map(Number);
    if (![offset,end,total].every(Number.isSafeInteger) || total < 1 || total > MAX_BYTES
        || offset !== start || end !== Math.min(requestedEnd, total - 1) || end < offset
        || (knownTotal !== undefined && total !== knownTotal)
        || (response.headers.get("content-encoding") && response.headers.get("content-encoding") !== "identity")) {
      return invalid("range-metadata-mismatch");
    }
    const count = end - offset + 1;
    const length = response.headers.get("content-length");
    if (length !== null && Number(length) !== count) return invalid("range-length-mismatch");
    if (!response.body) return invalid("range-body-missing");
    const reader = response.body.getReader();
    const bytes = new Uint8Array(count);
    let received = 0;
    try {
      while (true) {
        const item = await reader.read();
        if (item.done) break;
        if (received + item.value.byteLength > count) throw new RangeContractError("range-body-overflow");
        bytes.set(item.value, received);
        received += item.value.byteLength;
      }
      if (received !== count) throw new Error("range-short-read");
      return { bytes, total };
    } finally {
      try { await reader.cancel(); } catch { /* preserve original failure */ }
      reader.releaseLock();
    }
  }

  async function readChunk(start: number, total?: number): Promise<RangeResult> {
    try { return await requestRange(start, chunkSize, total); }
    catch (reason) {
      if (rootSignal.aborted || reason instanceof RangeContractError) throw reason;
      // Retry only a transient network/timeout/short-read failure, with a
      // smaller segment at the same byte offset. Do not redownload prior bytes.
      try { return await requestRange(start, smaller, total); }
      catch (retryReason) {
        if (rootSignal.aborted || retryReason instanceof RangeContractError) throw retryReason;
        return requestRange(start, smaller, total);
      }
    }
  }
  const first = await readChunk(0);
  if ("passthrough" in first) {
    if (first.passthrough.status !== 200) return first.passthrough;
    await first.passthrough.body?.cancel().catch(() => undefined);
    return fetchImpl(url, { method: "GET", headers: { accept: "application/octet-stream" }, redirect: "error", signal: parentSignal });
  }
  const total = first.total;
  let offset = 0;
  let queued: Chunk | null = first;
  const stream = new ReadableStream<Uint8Array>({
    async pull(controller) {
      try {
        if (offset === total) { controller.close(); return; }
        const next = queued ?? await readChunk(offset,total);
        queued = null;
        if ("passthrough" in next || next.total !== total || next.bytes.byteLength < 1 || offset + next.bytes.byteLength > total) {
          throw new RangeContractError("range-stream-mismatch");
        }
        offset += next.bytes.byteLength;
        controller.enqueue(next.bytes);
        if (offset === total) controller.close();
      } catch (reason) {
        stopped.abort();
        controller.error(reason);
      }
    },
    cancel() { stopped.abort(); },
  });
  return new Response(stream,{status:200,headers:{"content-type":"application/octet-stream","content-length":String(total)}});
}
