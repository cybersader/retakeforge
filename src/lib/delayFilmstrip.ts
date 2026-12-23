import { stageThumb, type DelayPort } from "../ipc/delayLoop";
import type { Bounds, Target } from "../types/delayLoop";
import { sameTarget } from "./delayLoopController";
import { bounded, type StageIO } from "./delayStage";

export const stripScale = (width: number) => Math.max(1, (width / 2 - 35) / 12);
export function glide(current: number, goal: number, dt: number, dragging: boolean, reduced: boolean) {
  return reduced || Math.abs(current - goal) < 1 ? goal :
    current + (goal - current) * (1 - Math.exp(-dt / (dragging ? 23 : 62)));
}
/** The ingest edge is reported in steps (each bounds reply), while playback moves
 * every frame. Measuring "seconds back" or drawing the ruler against the stepped
 * value makes both saw back and forth. This follows the reported edge with the
 * local clock in between, and stops coasting if replies go stale. */
export function createWallClock(maxCoastMs = 600) {
  let offset: number | undefined, wall = 0, seen = 0;
  return {
    observe(wallMs: number, now: number) {
      if (offset !== undefined && wallMs === wall) return;
      const next = wallMs - now;
      offset = offset === undefined || Math.abs(next - offset) > 400 ? next : offset + (next - offset) * 0.15;
      wall = wallMs; seen = now;
    },
    at(now: number) {
      return offset === undefined ? undefined : Math.min(now, seen + maxCoastMs) + offset;
    },
  };
}
export interface StripWall {
  at(bounds: Bounds | undefined, cursor: number, now: number): number;
}
export function createStripWall(maxCoastMs = 600): StripWall {
  const clock = createWallClock(maxCoastMs);
  return {
    at(bounds, cursor, now) {
      if (!bounds) return cursor;
      clock.observe(bounds.wall_ms, now);
      return Math.max(cursor, clock.at(now) ?? bounds.wall_ms);
    },
  };
}
export function stepStripCursor(
  current: number | undefined,
  opts: {
    live: boolean;
    goal: number | undefined;
    cursor: number;
    smoothWall: number;
    dt: number;
    dragging: boolean;
    reduced: boolean;
  },
): number {
  const dest = opts.goal ?? (opts.live ? opts.smoothWall : opts.cursor);
  if (current === undefined) return dest;
  if (opts.live && opts.goal === undefined && Math.abs(current - dest) < 400) {
    return dest;
  }
  return glide(current, dest, opts.dt, opts.dragging, opts.reduced);
}
const step = 2500;
export function stripLayout(bounds: Bounds, cursor: number, width: number, dpr: number) {
  const scale = stripScale(width), center = width / 2;
  const x = (ms: number) => center + (ms - cursor) * scale / 1000;
  const left = Math.ceil(Math.max(0, x(bounds.oldest_ms)) * dpr) / dpr;
  const wall = Math.floor(x(bounds.wall_ms) * dpr) / dpr;
  const right = Math.min(width, wall);
  const cells: { seq: string; x: number; left: number; right: number; distance: number }[] = [];
  const first = Math.max(bounds.oldest_ms, cursor - center * 1000 / scale);
  const last = Math.min(bounds.wall_ms, cursor + center * 1000 / scale);
  for (let ms = Math.floor(first / step) * step; ms < last; ms += step) {
    const lo = Math.max(left, x(ms)), hi = Math.min(right, x(ms + step) - 1);
    if (hi <= lo) continue;
    const sample = Math.max(ms, bounds.oldest_ms);
    let key;
    for (let i = bounds.keys.length - 1; i >= 0; i--) {
      const candidate = bounds.keys[i];
      if (candidate.start_ms <= sample && candidate.end_ms > sample) { key = candidate; break; }
    }
    if (key && key.start_ms <= bounds.wall_ms) {
      // A held floor can split the first grid cell inside the very same GOP as
      // the next sample. Paint that IDR once, across the combined visible span.
      const previous = cells.at(-1);
      if (previous?.seq === key.seq) {
        previous.x = previous.left;
        previous.right = hi;
        previous.distance = Math.abs((previous.left + hi) / 2 - center);
      } else {
        cells.push({ seq: key.seq, x: x(ms), left: lo, right: hi, distance: Math.abs((lo + hi) / 2 - center) });
      }
    }
  }
  cells.sort((a, b) => a.distance - b.distance);
  const visible = [...new Set(cells.map(c => c.seq))].slice(0, 12);
  return { left, right, wall, cells, visible, scale, center };
}
export interface StripPalette {
  ruler: string;
  live: string;
  font: string;
}

const DEFAULT_STRIP_PALETTE: StripPalette = {
  ruler: "rgb(255 255 255 / 0.74)",
  live: "rgb(34 197 94)",
  font: "system-ui, sans-serif",
};

export function resolveStripPalette(el: Element): StripPalette {
  if (typeof getComputedStyle !== "function") return { ...DEFAULT_STRIP_PALETTE };
  const style = getComputedStyle(el);
  const read = (prop: string, fallback: string) => style.getPropertyValue(prop).trim() || fallback;
  return {
    ruler: read("--token-media-text-secondary", DEFAULT_STRIP_PALETTE.ruler),
    live: read("--token-media-live", DEFAULT_STRIP_PALETTE.live),
    font: read("--token-font-ui", DEFAULT_STRIP_PALETTE.font),
  };
}

export function paintStrip(ctx: CanvasRenderingContext2D, bounds: Bounds, cursor: number,
  width: number, height: number, dpr: number, tile: (seq: string) => ImageBitmap | undefined,
  palette?: Partial<StripPalette>) {
  const layout = stripLayout(bounds, cursor, width, dpr);
  const { left, right, wall, cells, scale, center } = layout;
  const ruler = palette?.ruler || DEFAULT_STRIP_PALETTE.ruler;
  const live = palette?.live || DEFAULT_STRIP_PALETTE.live;
  const font = palette?.font || DEFAULT_STRIP_PALETTE.font;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, width, height);
  if (right <= left) return layout;
  ctx.save(); ctx.beginPath(); ctx.rect(left, 0, right - left, height); ctx.clip();
  const h = height - 33;
  for (const c of cells) {
    const image = tile(c.seq);
    if (!image) continue;
    const pitch = Math.max(scale * 2.5, c.right - c.x + 1);
    const crop = Math.min(image.width, image.height * pitch / h);
    ctx.drawImage(image, (image.width - crop) / 2 + (c.left - c.x) / pitch * crop, 0,
      (c.right - c.left) / pitch * crop, image.height, c.left, 8, c.right - c.left, h);
  }
  ctx.fillStyle = ruler; ctx.font = `10px ${font}`; ctx.textAlign = "center";
  for (let n = Math.max(1, Math.ceil((wall - right) / scale)); wall - n * scale >= left; n++) {
    const x = wall - n * scale;
    ctx.fillRect(x, height - 22, Math.min(1, right - x), n % 5 ? 3 : 6);
    if (!(n % 5) && Math.abs(x - center) > 14) ctx.fillText(`-${n}s`, x, height - 5);
  }
  if (wall <= width) {
    ctx.fillStyle = live; ctx.font = `680 11px ${font}`; ctx.textAlign = "right";
    ctx.fillRect(Math.max(left, wall - 2), 8, Math.min(2, right - left), height - 16);
    ctx.fillText("Live", wall - 6, height - 6);
  }
  ctx.restore();
  return layout;
}

export interface TileBasis { target: Target; planId: string; wall: number }
/** Demand is independent of the ruler. A slow or unavailable thumbnail can never
 * block playback, scrub commits or drawing a newly opened strip. */
export function createTiles(port: DelayPort, io: StageIO, decode = (bytes: Uint8Array) =>
  createImageBitmap(new Blob([bytes.slice()], { type: "image/jpeg" }))) {
  const cache = new Map<string, { image: ImageBitmap; pts: number }>();
  let basis: TileBasis | undefined, visible: string[] = [], generation = 0n;
  let loading: AbortController | undefined, cancel: (() => void) | undefined;
  let sent = -Infinity, requested = false;
  function empty(target: Target) {
    requested = false;
    void bounded(io, new AbortController().signal, 900, () => port.step({ op: "frames", target,
      generation: String(++generation), basis_plan_id: null, visible: [] })).catch(() => {});
  }
  function clear(fallback?: Target) {
    loading?.abort(); loading = undefined; cancel?.(); cancel = undefined;
    const target = basis?.target ?? fallback;
    if (target) empty(target);
    basis = undefined; visible = [];
    for (const { image } of cache.values()) image.close();
    cache.clear();
  }
  async function load() {
    cancel = undefined;
    if (!basis || !visible.length || loading) return;
    const { target, planId } = basis, ids = visible, id = String(++generation);
    const controller = loading = new AbortController();
    const { signal } = controller;
    requested = true; sent = io.now();
    const timeout = io.timer(900, () => controller.abort());
    try {
      const reply = await bounded(io, signal, 900, () => port.step({ op: "frames", target, generation: id,
        basis_plan_id: planId, visible: ids.map(seq => ({ seq })) }));
      if (signal.aborted || reply.kind !== "frames_set" || !sameTarget(target, reply.target) || reply.generation !== id) return;
      for (const seq of ids) {
        if (signal.aborted) return;
        if (cache.has(seq)) continue;
        try {
          const { bytes, ptsMs } = await stageThumb(io, signal, target, planId, id, seq);
          if (signal.aborted || !basis || ptsMs > basis.wall) continue;
          const image = await decode(bytes);
          if (signal.aborted || !basis || ptsMs > basis.wall) image.close();
          else cache.set(seq, { image, pts: ptsMs });
        } catch { /* Missing tiles can be retried against fresh evidence. */ }
      }
    } catch { /* Preview traffic is expendable. */ }
    finally { timeout(); if (loading === controller) loading = undefined; }
  }
  function setVisibleTiles(next: TileBasis | undefined, ids: string[]) {
    if (!next) { clear(); return; }
    if (basis && !sameTarget(next.target, basis.target)) clear();
    basis = next;
    const changed = ids.length !== visible.length || ids.some((id, i) => visible[i] !== id);
    if (changed) {
      visible = ids.slice(0, 12);
      loading?.abort(); loading = undefined; cancel?.(); cancel = undefined;
      for (const [seq, tile] of cache) if (!visible.includes(seq) || tile.pts > next.wall) {
        tile.image.close(); cache.delete(seq);
      }
    }
    if (!visible.length) { if (requested) empty(next.target); return; }
    if (cancel || (!changed && (loading || io.now() - sent < 250 || visible.every(id => cache.has(id))))) return;
    const wait = Math.max(0, sent + 80 - io.now());
    if (wait) cancel = io.timer(wait, () => void load()); else void load();
  }
  return { setVisibleTiles, clear, tile(seq: string) {
    const tile = cache.get(seq);
    return tile && basis && tile.pts <= basis.wall ? tile.image : undefined;
  } };
}
