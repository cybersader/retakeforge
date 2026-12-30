import { hasTauri } from "./globalKeymap";
import { resolveMediaTransport, fetchThumb, type MediaTransport } from "./mediaTransport";

/**
 * ThumbScheduler - a bounded, deduped, prioritized queue for keyframe thumbnail fetches.
 *
 * Why: the filmstrip can ask for dozens of thumbnails per take across many takes. Firing them
 * all at once spawns a flood of backend ffmpeg decodes and stalls the UI. This scheduler caps
 * concurrency, dedupes in-flight + cached requests, and serves visible cells first, so "many
 * takes at once" stays bounded. The TRANSPORT (how a seq becomes an image) is injected as a
 * `fetcher`, so swapping the backend (base64 command today -> a Tauri custom protocol / sprite
 * atlas next) does not touch this scheduler or the FrameStrip.
 */

type Fetcher = (seq: number) => Promise<string | null>;

interface Job {
  seq: number;
  prio: number;
  fetcher: Fetcher;
  resolve: (v: string | null) => void;
}

// seq -> data-uri (invoke transport) OR blob: object URL (protocol transport) OR null (no thumb).
// Object URLs are the one entry shape that needs explicit cleanup — see `revokeIfBlob` below.
const cache = new Map<number, string | null>();
const inflight = new Map<number, Promise<string | null>>();
const queue: Job[] = [];
let active = 0;

/** Object URLs (protocol transport) must be explicitly revoked or they leak for the process
 *  lifetime (SPA — no page navigation ever reclaims them). data-uri strings (invoke transport)
 *  need no cleanup; this is a no-op for them. */
function revokeIfBlob(v: string | null | undefined): void {
  if (v && v.startsWith("blob:")) URL.revokeObjectURL(v);
}

// Concurrency cap: low enough that filmstrip thumbnail decodes don't contend with PLAYBACK on
// the backend (the decode now runs off the async runtime via spawn_blocking, but each is still a
// real ffmpeg process competing for CPU/IO). 3 keeps the UI filling without starving playback.
const MAX_CONCURRENT = 3;
export const MAX_CACHED_THUMBS = 512;

function touchCache(seq: number, value: string | null): void {
  cache.delete(seq);
  cache.set(seq, value);
}

function setCache(seq: number, value: string | null): void {
  const prev = cache.get(seq);
  if (prev !== value) revokeIfBlob(prev);
  cache.delete(seq);
  cache.set(seq, value);
  while (cache.size > MAX_CACHED_THUMBS) {
    const oldest = cache.keys().next().value;
    if (oldest === undefined) break;
    revokeIfBlob(cache.get(oldest));
    cache.delete(oldest);
  }
}

export function thumbCacheSize(): number {
  return cache.size;
}

/** Synchronously read a cached thumbnail (so a re-render shows it instantly). */
export function cachedThumb(seq: number): string | null | undefined {
  if (!cache.has(seq)) return undefined;
  const value = cache.get(seq) ?? null;
  touchCache(seq, value);
  return value;
}

/**
 * Request a thumbnail for a GOP seq. Deduped (cache + in-flight), concurrency-capped, and
 * priority-ordered (higher `prio` runs first). Resolves to a URL/data-uri or null (no thumb).
 * Callers should only request VISIBLE cells (the firehose stays small even before atlases).
 */
export function requestThumb(seq: number, fetcher: Fetcher, prio = 0): Promise<string | null> {
  if (cache.has(seq)) {
    const value = cache.get(seq) ?? null;
    touchCache(seq, value);
    return Promise.resolve(value);
  }
  const existing = inflight.get(seq);
  if (existing) return existing;
  const p = new Promise<string | null>((resolve) => {
    queue.push({ seq, prio, fetcher, resolve });
    queue.sort((a, b) => b.prio - a.prio); // higher priority first
  });
  inflight.set(seq, p);
  pump();
  return p;
}

function pump(): void {
  while (active < MAX_CONCURRENT && queue.length > 0) {
    const job = queue.shift()!;
    active++;
    job
      .fetcher(job.seq)
      .then((u) => {
        setCache(job.seq, u);
        job.resolve(u);
      })
      .catch(() => { setCache(job.seq, null); job.resolve(null); })
      .finally(() => { active--; inflight.delete(job.seq); pump(); });
  }
}

/** Drop the in-memory cache (for example on project close) and revoke any outstanding
 *  blob object URLs first so long sessions do not leak object URLs. */
export function clearThumbCache(): void {
  for (const v of cache.values()) revokeIfBlob(v);
  cache.clear();
  inflight.clear();
  queue.length = 0;
}

// Transport resolved ONCE for the scheduler's lifetime (the module IS the "session" here — a
// singleton shared by every FrameStrip + hover fetcher in the app), mirroring how TakePlayer/
// VideoPlayer cache their per-session `MediaTransport` and never re-resolve mid-stream. Reusing
// `resolveMediaTransport`'s own probe cache would be enough on its own, but caching the resolved
// value here too keeps the "one transport for the whole session" invariant explicit and avoids
// re-reading the `media-transport` variant on every single thumbnail request.
let transportPromise: Promise<MediaTransport> | undefined;
function sessionTransport(): Promise<MediaTransport> {
  transportPromise ??= resolveMediaTransport();
  return transportPromise;
}

/**
 * Default thumbnail transport: uses the `rfcache` `/thumb/{seq}` protocol route (raw JPEG
 * to blob URL) when the media-transport gate resolves to "protocol", or `get_seq_thumbnail`
 * invoke (base64 data URI) otherwise. Returns null outside Tauri (demo/sim) before probing.
 */
export async function tauriThumb(seq: number): Promise<string | null> {
  if (!hasTauri()) return null;
  try {
    const t = await sessionTransport();
    return await fetchThumb(t, seq);
  } catch {
    return null;
  }
}
