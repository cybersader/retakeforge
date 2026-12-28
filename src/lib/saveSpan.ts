import type { Bounds } from "../types/delayLoop";

export const MIN_SAVE_MS = 1000;
export const MAX_SAVE_MS = 12_000;
/** How much recent video the range strip shows at most. It is all that the buffer holds, so the strip always ends
 * at the newest video and keeps its scale, however far back someone looks. */
export const STRIP_MS = 60_000;
/** A little more than one frame at 25 frames a second. Stop here to stay on the last frame of a part. */
export const LAST_FRAME_MS = 40;
/** Twelve one-second groups can add up to a few milliseconds more than 12 seconds. The request is
 * still cut to 12 seconds, and Save keeps the same whole groups either way. */
const ROUNDING_MS = 60;
const NUDGE_MS = 500;

export type Span = { start_ms: number; end_ms: number };
export type SpanPart = "start" | "end" | "whole";
type Limits = Pick<Bounds, "oldest_ms" | "wall_ms" | "safe_end_ms" | "keys">;

export const spanMs = (span: Span) => span.end_ms - span.start_ms;
export const seconds = (ms: number) => (Math.max(0, ms) / 1000).toFixed(1).replace(".0", "");

/** Save copies whole keyframe groups, so it keeps every group a request touches.
 * This is the part it will really keep. */
export function keptSpan(bounds: Limits, span: Span): Span | undefined {
  const kept = bounds.keys.filter(k => k.end_ms > span.start_ms && k.start_ms < span.end_ms);
  if (!kept.length) return;
  return { start_ms: kept[0].start_ms, end_ms: kept[kept.length - 1].end_ms };
}

/** Video rolls out of the buffer while someone is choosing. When there is history to spare, stay
 * a little ahead of the oldest group so playback and Save do not land on one that is about to go. */
export function selectableFrom(bounds: Limits): number {
  return bounds.oldest_ms + Math.max(0, Math.min(1500, bounds.wall_ms - bounds.oldest_ms - 8000));
}

/** The stretch of video the strip shows: everything that can be saved, or an older
 * stretch around the chosen part when that lies further back. `least` is how long it is at least, also while there
 * is not that much video yet, so the first second does not fill it. */
export function stripView(bounds: Limits, span: Span, least = 0): Span {
  const from = Math.min(span.start_ms, bounds.keys.find(k => k.start_ms >= selectableFrom(bounds))?.start_ms ?? span.start_ms);
  const newest = Math.max(span.end_ms, bounds.keys[bounds.keys.length - 1]?.end_ms ?? span.end_ms);
  const recent = Math.max(from, newest - STRIP_MS);
  if (span.start_ms >= recent) return { start_ms: Math.min(recent, newest - least), end_ms: newest };
  const start_ms = Math.max(from, span.start_ms - (STRIP_MS - spanMs(span)) / 2);
  return { start_ms, end_ms: Math.min(newest, start_ms + STRIP_MS) };
}

/** What can be saved in the end with this delay: the rest of the buffer, without its oldest edge. */
export const stripLength = (delay_ms: number) => Math.max(0, STRIP_MS - delay_ms - 3000);

function allowed(span: Span) {
  const ms = spanMs(span);
  return ms >= MIN_SAVE_MS && ms <= MAX_SAVE_MS + ROUNDING_MS;
}

/** Every range one move can reach. Edges only land where Save can cut. */
function choices(bounds: Limits, view: Span, span: Span, part: SpanPart): Span[] {
  const from = Math.max(selectableFrom(bounds), view.start_ms);
  const keys = bounds.keys.filter(k => k.start_ms >= from && k.end_ms <= view.end_ms);
  if (part === "start") return keys.map(k => ({ ...span, start_ms: k.start_ms })).filter(allowed);
  if (part === "end") return keys.map(k => ({ ...span, end_ms: k.end_ms })).filter(allowed);
  const length = spanMs(span), moved: Span[] = [];
  for (const { start_ms } of keys) {
    let best: Span | undefined;
    for (const { end_ms } of keys) {
      const next = { start_ms, end_ms };
      if (allowed(next) && (!best || Math.abs(spanMs(next) - length) < Math.abs(spanMs(best) - length))) best = next;
    }
    if (best && Math.abs(spanMs(best) - length) <= NUDGE_MS) moved.push(best);
  }
  return moved;
}

const edge = (span: Span, part: SpanPart) => part === "end" ? span.end_ms : span.start_ms;

/** Move one edge, or the whole range, as close to `toMs` as Save allows. */
export function moveSpan(bounds: Limits, view: Span, span: Span, part: SpanPart, toMs: number): Span {
  let best = span, gap = Infinity;
  for (const next of choices(bounds, view, span, part)) {
    const away = Math.abs(edge(next, part) - toMs);
    if (away < gap) { best = next; gap = away; }
  }
  return best;
}

/** One key press moves half a second, or to the next place Save can cut when that is further. */
export function nudgeSpan(bounds: Limits, view: Span, span: Span, part: SpanPart, direction: -1 | 1): Span {
  const from = edge(span, part);
  let near: Span | undefined, last = span;
  for (const next of choices(bounds, view, span, part)) {
    const by = direction * (edge(next, part) - from);
    if (by >= NUDGE_MS && (!near || by < direction * (edge(near, part) - from))) near = next;
    if (by > direction * (edge(last, part) - from)) last = next;
  }
  return near ?? last;
}

/** True when one more group would pass the 12-second limit. */
export function atLongest(bounds: Limits, span: Span): boolean {
  const group = bounds.keys.find(k => k.start_ms >= span.start_ms) ?? bounds.keys[bounds.keys.length - 1];
  return !!group && spanMs(span) + (group.end_ms - group.start_ms) > MAX_SAVE_MS + ROUNDING_MS;
}

/** Shorten a range whose start has rolled out. Undefined when too little is left to save. */
export function keepSelectable(bounds: Limits, span: Span): Span | undefined {
  const from = selectableFrom(bounds);
  if (span.start_ms >= from) return span;
  const start_ms = bounds.keys.find(k => k.start_ms >= from)?.start_ms;
  if (start_ms === undefined || span.end_ms - start_ms < MIN_SAVE_MS) return;
  return { start_ms, end_ms: span.end_ms };
}

/** What to ask Save for so that it keeps exactly the shown range. Undefined if any of it is gone or
 * has not cleared the delay on both tracks yet. Never moves to other video. */
export function requestFor(bounds: Limits, shown: Span): Span | undefined {
  const end_ms = Math.min(shown.end_ms, bounds.safe_end_ms);
  const start_ms = Math.max(shown.start_ms, end_ms - MAX_SAVE_MS);
  if (shown.start_ms < bounds.oldest_ms || end_ms - start_ms < MIN_SAVE_MS) return;
  const kept = keptSpan(bounds, { start_ms, end_ms });
  if (kept?.start_ms !== shown.start_ms || kept.end_ms !== shown.end_ms) return;
  return { start_ms, end_ms };
}
