import type { Span, SpanPart } from "./saveSpan";

/** Nothing is encoded again, so a clip can only be cut where one of these stretches begins or ends. */
export type Cuts = readonly Span[];
export type TrimEdge = Exclude<SpanPart, "whole">;
/** What a trim has to fit into: the length of the clip and the shortest part that may be kept. */
export type TrimLimits = { cuts: Cuts; durationMs: number; minMs: number };
const NUDGE_MS = 500;
/** Lengths are rounded to frames, so half a second can be a few milliseconds less. */
const FRAME_MS = 40;

const position = (span: Span, edge: TrimEdge) => edge === "start" ? span.start_ms : span.end_ms;

/** What the library keeps for this request: every stretch it touches. The same as `gops::snap` in Rust. A trim that
 * keeps every stretch is the whole clip, which also has a little sound after the last picture. */
export function savedTrim({ cuts, durationMs }: TrimLimits, span: Span): Span {
  const kept = cuts.filter(cut => cut.end_ms > span.start_ms && cut.start_ms < span.end_ms);
  if (!kept.length) return span;
  if (kept.length === cuts.length) return { start_ms: 0, end_ms: durationMs };
  return { start_ms: kept[0].start_ms, end_ms: kept[kept.length - 1].end_ms };
}

/** Every trim that moving one edge can lead to, from the earliest to the latest. */
function choices(limits: TrimLimits, span: Span, edge: TrimEdge): Span[] {
  return limits.cuts.map(cut => edge === "start" ? { start_ms: cut.start_ms, end_ms: span.end_ms } : { start_ms: span.start_ms, end_ms: cut.end_ms })
    .filter(next => next.end_ms > next.start_ms).map(next => savedTrim(limits, next))
    .filter(next => next.end_ms - next.start_ms >= limits.minMs);
}

/** The possible trim nearest to where a handle was dragged. */
export function dragTrim(limits: TrimLimits, span: Span, edge: TrimEdge, toMs: number): Span {
  let best = span, gap = Infinity;
  for (const next of choices(limits, span, edge)) {
    const away = Math.abs(position(next, edge) - toMs);
    if (away < gap) { best = next; gap = away; }
  }
  return best;
}

/** The possible trim nearest to a step that was made before the places were known. It never goes back to where the
 * edge was, or the step would be lost. */
export function keepStep(limits: TrimLimits, span: Span, edge: TrimEdge, toMs: number): Span {
  const from = position(span, edge), way = Math.sign(toMs - from);
  let best = span, gap = Infinity;
  for (const next of choices(limits, span, edge)) {
    const at = position(next, edge);
    if (Math.sign(at - from) === way && Math.abs(at - toMs) < gap) { best = next; gap = Math.abs(at - toMs); }
  }
  return best;
}

/** Start or end at the picture on screen. That picture always stays in the clip. */
export function trimAt(limits: TrimLimits, span: Span, edge: TrimEdge, atMs: number): Span {
  if (position(span, edge) === atMs) return span; // The picture waits at an edge that is already there.
  const all = choices(limits, span, edge);
  return (edge === "start" ? all.filter(next => next.start_ms <= atMs).pop() ?? all[0]
    : all.find(next => next.end_ms > atMs) ?? all[all.length - 1]) ?? span;
}

/** One press moves half a second, or to the next possible place when that is further. */
export function nudgeTrim(limits: TrimLimits, span: Span, edge: TrimEdge, direction: number): Span {
  const from = position(span, edge), by = (next: Span) => Math.sign(direction) * (position(next, edge) - from);
  const ahead = choices(limits, span, edge).filter(next => by(next) > 0).sort((a, b) => by(a) - by(b));
  return ahead.find(next => by(next) >= NUDGE_MS - FRAME_MS) ?? ahead[ahead.length - 1] ?? span;
}
