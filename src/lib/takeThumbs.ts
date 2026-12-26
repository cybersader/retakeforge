import { batch, createSignal } from "solid-js";
import { thumbPortLive, type ThumbPort } from "../ipc/takeThumb";
import type { Hex } from "../types/delayLoop";
import {
  pickPosterGop,
  type FrameSpanDto,
  type ThumbReply,
  type ThumbRequest,
  type ThumbSize,
} from "../types/takeThumb";
import type { PrivateReviewController } from "./privateReview";

export interface TakeThumbIndex {
  take_id: Hex;
  duration_ms: number;
  frames: FrameSpanDto[];
  strip: number[];
}

export interface StripTileView {
  gop: number;
  start_ms: number;
  end_ms: number;
  src?: string;
}

interface CacheEntry {
  key: string;
  src: string;
  bytes: number;
}

interface QueuedJob {
  key: string;
  priority: number;
  takeId: Hex;
  kind: "index" | "tile";
  gop?: number;
  size?: ThumbSize;
  retries: number;
}

const MAX_CLIENT_TILES = 96;
const MAX_CLIENT_BYTES = 10 << 20;
const MAX_BUSY_RETRIES = 3;

export function createTakeThumbs(
  review: Pick<PrivateReviewController, "availability" | "revokePrivacy" | "checkAvailability">,
  port: ThumbPort = thumbPortLive,
) {
  const [indexes, setIndexes] = createSignal<Map<string, TakeThumbIndex>>(new Map());
  const [tiles, setTiles] = createSignal<Map<string, string>>(new Map());
  const [failedTakes, setFailedTakes] = createSignal<Set<string>>(new Set());
  const [unsupported, setUnsupported] = createSignal(false);

  const lru: CacheEntry[] = [];
  let cachedBytes = 0;
  const pending = new Map<string, QueuedJob>();
  let running = false;
  let closed = false;
  let session = 0;
  let retryTimer: ReturnType<typeof setTimeout> | undefined;
  let retryCancel: (() => void) | undefined;
  const posterWaiters = new Map<string, { trimStartMs: number; trimEndMs: number }>();
  const stripWaiters = new Map<string, number>();

  const ready = () => !closed && !unsupported() && review.availability() === "ready";
  const tileKey = (takeId: string, size: ThumbSize, gop: number) => `${takeId}:${size}:${gop}`;

  function clearMemory() {
    session++;
    if (retryTimer !== undefined) {
      clearTimeout(retryTimer);
      retryTimer = undefined;
    }
    if (retryCancel) {
      const cancel = retryCancel;
      retryCancel = undefined;
      cancel();
    }
    pending.clear();
    posterWaiters.clear();
    stripWaiters.clear();
    lru.length = 0;
    cachedBytes = 0;
    batch(() => {
      setIndexes(new Map());
      setTiles(new Map());
      setFailedTakes(new Set<string>());
    });
  }

  function close() {
    if (closed) return;
    closed = true;
    clearMemory();
    void port.step({ op: "close" }).catch(() => {});
  }

  function storeTile(key: string, src: string) {
    const bytes = src.length;
    const existingIdx = lru.findIndex(e => e.key === key);
    if (existingIdx >= 0) {
      cachedBytes -= lru[existingIdx].bytes;
      lru.splice(existingIdx, 1);
    }
    const evicted: string[] = [];
    while (lru.length >= MAX_CLIENT_TILES || cachedBytes + bytes > MAX_CLIENT_BYTES) {
      const oldest = lru.shift();
      if (!oldest) break;
      cachedBytes -= oldest.bytes;
      evicted.push(oldest.key);
    }
    lru.push({ key, src, bytes });
    cachedBytes += bytes;
    setTiles(prev => {
      const next = new Map(prev);
      for (const oldKey of evicted) next.delete(oldKey);
      next.set(key, src);
      return next;
    });
  }

  function enqueue(job: Omit<QueuedJob, "retries">) {
    if (!ready() || failedTakes().has(job.takeId)) return;
    if (job.kind === "index" && indexes().has(job.takeId)) return;
    if (job.kind === "tile" && job.size !== undefined && job.gop !== undefined) {
      if (tiles().has(tileKey(job.takeId, job.size, job.gop))) return;
    }
    const existing = pending.get(job.key);
    if (existing) {
      if (job.priority < existing.priority) existing.priority = job.priority;
      return;
    }
    pending.set(job.key, { ...job, retries: 0 });
    if (!running) void drain();
  }

  function pickNextJob(): QueuedJob | undefined {
    let best: QueuedJob | undefined;
    for (const job of pending.values()) {
      if (!best || job.priority < best.priority) best = job;
    }
    if (best) pending.delete(best.key);
    return best;
  }

  async function dispatch(request: ThumbRequest): Promise<ThumbReply | undefined> {
    if (!ready()) return;
    const epoch = session;
    let reply: ThumbReply;
    try {
      reply = await port.step(request);
    } catch {
      return undefined;
    }
    if (closed || epoch !== session) return;
    if (
      reply.kind === "rejected" &&
      (reply.code === "mirrored_display" || reply.code === "tv_only_screen" || reply.code === "playback_active" || reply.code === "denied")
    ) {
      const { code, message } = reply;
      session++;
      batch(() => { clearMemory(); review.revokePrivacy(code, message); });
      return;
    }
    if (!ready() || reply.kind === "disabled") {
      session++;
      clearMemory();
      if (reply.kind === "disabled") void review.checkAvailability();
      return;
    }
    return reply;
  }

  async function drain() {
    if (running) return;
    running = true;
    try {
      while (ready()) {
        const job = pickNextJob();
        if (!job) break;
        const req: ThumbRequest =
          job.kind === "index"
            ? { op: "index", take_id: job.takeId }
            : { op: "tile", take_id: job.takeId, gop: job.gop!, size: job.size! };
        const reply = await dispatch(req);
        if (!reply || !ready()) break;

        if (reply.kind === "indexed") {
          setIndexes(prev => {
            const next = new Map(prev);
            next.set(reply.take_id, {
              take_id: reply.take_id,
              duration_ms: reply.duration_ms,
              frames: reply.frames,
              strip: reply.strip,
            });
            return next;
          });
          const followUps = posterWaiters.get(reply.take_id);
          if (followUps) {
            posterWaiters.delete(reply.take_id);
            const gop = pickPosterGop(reply.frames, followUps.trimStartMs, followUps.trimEndMs);
            enqueue({
              key: tileKey(reply.take_id, "poster", gop),
              priority: 0,
              takeId: reply.take_id,
              kind: "tile",
              gop,
              size: "poster",
            });
          }
          const stripWait = stripWaiters.get(reply.take_id);
          if (stripWait !== undefined) {
            stripWaiters.delete(reply.take_id);
            for (const gop of reply.strip) {
              enqueue({
                key: tileKey(reply.take_id, "tile", gop),
                priority: stripWait,
                takeId: reply.take_id,
                kind: "tile",
                gop,
                size: "tile",
              });
            }
          }
        } else if (reply.kind === "tile") {
          storeTile(
            tileKey(reply.take_id, reply.size, reply.gop),
            `data:image/jpeg;base64,${reply.jpeg_b64}`,
          );
        } else if (reply.kind === "rejected") {
          if (reply.code === "unsupported") {
            setUnsupported(true);
            clearMemory();
            break;
          }
          if (reply.code === "undecodable" || reply.code === "not_found") {
            setFailedTakes(prev => {
              const next = new Set(prev);
              next.add(job.takeId);
              return next;
            });
            posterWaiters.delete(job.takeId);
            stripWaiters.delete(job.takeId);
          } else if (reply.code === "busy" && job.retries < MAX_BUSY_RETRIES) {
            const waitEpoch = session;
            const delay = 80 * (1 << job.retries);
            const retryJob: QueuedJob = { ...job, retries: job.retries + 1 };
            await new Promise<void>(resolve => {
              const finish = () => {
                if (retryTimer !== undefined) {
                  clearTimeout(retryTimer);
                  retryTimer = undefined;
                }
                retryCancel = undefined;
                resolve();
              };
              retryCancel = finish;
              retryTimer = setTimeout(finish, delay);
            });
            if (waitEpoch !== session || !ready()) break;
            pending.set(retryJob.key, retryJob);
          }
        }
      }
    } finally {
      running = false;
      if (ready() && pending.size > 0) void drain();
    }
  }

  function ensurePoster(takeId: Hex, trimStartMs: number, trimEndMs: number) {
    if (!ready() || failedTakes().has(takeId)) return;
    const idx = indexes().get(takeId);
    if (!idx) {
      posterWaiters.set(takeId, { trimStartMs, trimEndMs });
      enqueue({ key: `idx:${takeId}`, priority: 0, takeId, kind: "index" });
      return;
    }
    const gop = pickPosterGop(idx.frames, trimStartMs, trimEndMs);
    enqueue({
      key: tileKey(takeId, "poster", gop),
      priority: 0,
      takeId,
      kind: "tile",
      gop,
      size: "poster",
    });
  }

  /** The clip is no longer near the screen. What waits for it would only delay the clips that are. */
  function dropPoster(takeId: string) {
    posterWaiters.delete(takeId);
    if (!stripWaiters.has(takeId)) pending.delete(`idx:${takeId}`);
    for (const [key, job] of pending) if (job.takeId === takeId && job.size === "poster") pending.delete(key);
  }

  function ensureStrip(takeId: Hex, priority = 1) {
    if (!ready() || failedTakes().has(takeId)) return;
    const idx = indexes().get(takeId);
    if (!idx) {
      const existing = stripWaiters.get(takeId);
      if (existing === undefined || priority < existing) stripWaiters.set(takeId, priority);
      enqueue({ key: `idx:${takeId}`, priority, takeId, kind: "index" });
      return;
    }
    for (const gop of idx.strip) {
      enqueue({
        key: tileKey(takeId, "tile", gop),
        priority,
        takeId,
        kind: "tile",
        gop,
        size: "tile",
      });
    }
  }

  const indexFor = (takeId: string) => indexes().get(takeId);
  const failedFor = (takeId: string) => failedTakes().has(takeId);

  function posterFor(takeId: string, trimStartMs: number, trimEndMs: number): string | undefined {
    const idx = indexes().get(takeId);
    if (!idx) return undefined;
    const gop = pickPosterGop(idx.frames, trimStartMs, trimEndMs);
    return tiles().get(tileKey(takeId, "poster", gop));
  }

  function tileFor(takeId: string, gop: number, size: ThumbSize = "tile"): string | undefined {
    return tiles().get(tileKey(takeId, size, gop));
  }

  function stripTilesFor(takeId: string): StripTileView[] {
    const idx = indexes().get(takeId);
    if (!idx) return [];
    const byGop = new Map(idx.frames.map(f => [f.gop, f]));
    const map = tiles();
    const out: StripTileView[] = [];
    for (const gop of idx.strip) {
      const span = byGop.get(gop);
      if (!span) continue;
      out.push({
        gop,
        start_ms: span.start_ms,
        end_ms: span.end_ms,
        src: map.get(tileKey(takeId, "tile", gop)),
      });
    }
    return out;
  }

  function frameAtMs(
    takeId: string,
    atMs: number,
    minMs?: number,
    maxMs?: number,
  ): string | undefined {
    const raw = stripTilesFor(takeId);
    const strip =
      minMs !== undefined && maxMs !== undefined
        ? raw.filter(item => item.start_ms >= minMs && item.start_ms < maxMs)
        : raw;
    if (!strip.length) return undefined;
    let best = strip[0];
    for (const item of strip) {
      if (atMs >= item.start_ms) best = item;
      else break;
    }
    return best.src;
  }

  return {
    indexes,
    tiles,
    unsupported,
    indexFor,
    failedFor,
    posterFor,
    tileFor,
    stripTilesFor,
    frameAtMs,
    ensurePoster,
    dropPoster,
    ensureStrip,
    clearMemory,
    close,
  };
}

export type TakeThumbsController = ReturnType<typeof createTakeThumbs>;
