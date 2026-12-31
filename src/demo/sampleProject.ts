/**
 * sampleProject — ONE canonical demo Project (real primitives types) plus
 * per-mode selectors that derive each mode's view shape from it. All 5 mode
 * shells read from here, so the demo data is defined once and stays consistent
 * across Capture-Edit / Cull / Review / Compare / Export-Prep.
 *
 * Swap this module for live state (Tauri commands → AppState) when the backend
 * is wired; the selectors define the contract the real data must satisfy.
 */
import type { Project, Segment, Take, TakeState, Marker, Tag } from "../types/primitives";
import { shipsToOutput } from "../lib/takeStates";
import { storedToPlaybackMs, type PlaybackItem } from "../lib/playbackBuffer";
import type { SegmentRowData } from "../components/shared/SegmentBrowser";
import type { TakeTileData } from "../components/shared/TakeTile";

const ISO = "2026-05-26T00:00:00.000Z";

// Demo workspace tag library (real Tag primitives). Segments reference tags by id;
// segmentRows resolves them. Real tag CRUD + library land later.
const DEMO_TAGS: Tag[] = [
  { id: "intro", label: "intro", color: "#3b82f6", createdAt: ISO },
  { id: "hook", label: "hook", color: "#22c55e", createdAt: ISO },
  { id: "improv", label: "improv", color: "#f97316", createdAt: ISO },
  { id: "demo", label: "demo", color: "#a855f7", createdAt: ISO },
  { id: "pricing", label: "pricing", color: "#eab308", createdAt: ISO },
  { id: "cta", label: "cta", color: "#ec4899", createdAt: ISO },
];
const tagById = (id: string) => DEMO_TAGS.find((t) => t.id === id);

let _tid = 0;
function mkTake(segmentId: number, state: TakeState, durSec: number, markers: Marker[] = []): Take {
  const id = ++_tid;
  return {
    id, segmentId, state, durationMs: durSec * 1000,
    bufferRange: { firstGopIndex: 0, lastGopIndex: 0, startTimestampMs: 0, endTimestampMs: durSec * 1000 },
    markers, notes: [], tags: [], recordedAt: ISO, modifiedAt: ISO,
  };
}
let _mid = 100;
function mk(type: "flag" | "star", positionMs: number, label: string, promote = false): Marker {
  return {
    id: ++_mid, takeId: 0, positionMs, type, label,
    behavior: promote ? { kind: "promote-to-chapter" } : undefined,
    createdAt: ISO, modifiedAt: ISO,
  } as Marker;
}

let _sid = 0;
function mkSeg(label: string, takes: Take[], tags: string[] = []): Segment {
  const id = ++_sid;
  takes.forEach((t) => (t.segmentId = id));
  return { id, label, takes, notes: [], tags, order: id, createdAt: ISO, modifiedAt: ISO };
}

export const demoProject: Project = {
  id: 1, workspaceId: "demo-workspace", name: "Launch video", status: "recording",
  exportTargets: [], settings: {}, lastOpenedAt: ISO,
  segments: [
    mkSeg("Intro", [
      mkTake(0, "superseded", 32, [mk("flag", 12_000, "wave"), mk("flag", 20_000, "the problem", true)]),
      mkTake(0, "active", 47, [mk("flag", 8_000, "hi"), mk("flag", 20_000, "key"), mk("star", 30_000, "great line")]),
      mkTake(0, "discarded", 8),
    ], ["intro"]),
    mkSeg("Problem hook", [
      mkTake(0, "superseded", 62),
      mkTake(0, "alternative", 58, [mk("star", 30_000, "punchy")]),
      mkTake(0, "active", 70, [mk("flag", 40_000, "stat")]),
    ], ["hook", "improv"]),
    mkSeg("Demo walkthrough", [
      mkTake(0, "active", 160, [mk("flag", 75_000, "step 2"), mk("star", 122_000, "the reveal", true)]),
      mkTake(0, "abandoned", 12),
    ], ["demo"]),
    mkSeg("Pricing", [
      mkTake(0, "superseded", 70),
      mkTake(0, "superseded", 64),
      mkTake(0, "active", 65, [mk("flag", 23_000, "tiers")]),
      mkTake(0, "alternative", 60),
    ], ["pricing"]),
    mkSeg("Q&A", [
      mkTake(0, "superseded", 168),
      mkTake(0, "alternative", 122),
      mkTake(0, "active", 192, [mk("flag", 60_000, "good question"), mk("star", 140_000, "great answer")]),
    ]),
    mkSeg("Wrap-up", [
      mkTake(0, "abandoned", 6),
      mkTake(0, "active", 32),
    ]),
    mkSeg("Outro / CTA", [mkTake(0, "active", 28)], ["cta"]),
  ],
  createdAt: ISO, modifiedAt: ISO,
};

/* ---- formatting ---- */
export const fmtClock = (ms: number) => {
  const s = Math.round(ms / 1000);
  return `${String(Math.floor(s / 60)).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}`;
};
export const fmtChapter = (ms: number) => {
  const s = Math.round(ms / 1000);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
};
const markerSummary = (m: Marker[]) => {
  const flags = m.filter((x) => x.type === "flag").length;
  const stars = m.filter((x) => x.type === "star").length;
  return [flags && `⚐ ${flags}`, stars && `★ ${stars}`].filter(Boolean).join(" ") || undefined;
};
const activeIndex = (s: Segment) => Math.max(0, s.takes.findIndex((t) => t.state === "active")) + 1;

/* ---- selectors (pure: derive a mode's view shape from a Project) ---- */
/* Take a Project arg so they run against reactive store state (state/projectStore). */

export const segmentRows = (p: Project): SegmentRowData[] =>
  p.segments.map((s) => ({
    // Default name uses the stable creation id rather than list order so reordering
    // segments never renumbers unnamed placeholders.
    id: s.id, name: s.label ?? `Segment ${s.id}`,
    takes: s.takes.length, active: activeIndex(s), colorIndex: ((s.id - 1) % 5) + 1,
    tags: s.tags
      .map(tagById)
      .filter((t): t is Tag => !!t)
      .map((t) => ({ id: t.id, label: t.label, color: t.color })),
  }));

/** Real playback/export length for one finished Take, verified against its range and stored length. */
export interface TakeDurationInfo {
  durationMs: number;
  firstGopIndex?: number;
  lastGopIndex?: number;
  storedDurationMs?: number;
  /** Per-GOP real vs stored lengths when markers need `storedToPlaybackMs`. */
  items?: readonly PlaybackItem[];
}

/** Real playback/export lengths keyed by Take id, when older recordings store short GOP sums. */
export type TakeDurations = Readonly<Record<number, number | TakeDurationInfo>>;

type TakeLike = {
  id: number;
  durationMs: number;
  bufferRange?: { firstGopIndex: number; lastGopIndex: number };
};

const matchingTakeDuration = (
  t: TakeLike,
  durations?: TakeDurations,
  recordingTakeId?: number,
): TakeDurationInfo | undefined => {
  if (t.durationMs <= 0 || (recordingTakeId != null && t.id === recordingTakeId)) return undefined;
  const entry = durations?.[t.id];
  if (entry == null) return undefined;
  if (typeof entry === "number") return entry > 0 ? { durationMs: entry } : undefined;
  if (entry.durationMs <= 0) return undefined;
  if (entry.storedDurationMs != null && entry.storedDurationMs !== t.durationMs) return undefined;
  if (
    entry.firstGopIndex != null &&
    t.bufferRange != null &&
    entry.firstGopIndex !== t.bufferRange.firstGopIndex
  ) {
    return undefined;
  }
  if (
    entry.lastGopIndex != null &&
    t.bufferRange != null &&
    entry.lastGopIndex !== t.bufferRange.lastGopIndex
  ) {
    return undefined;
  }
  return entry;
};

export const takeDisplayDurationMs = (
  t: TakeLike,
  durations?: TakeDurations,
  recordingTakeId?: number,
): number => matchingTakeDuration(t, durations, recordingTakeId)?.durationMs ?? t.durationMs;

/** Undo and Redo can give a number to another Take. What the project calls its owner stays. */
export const takeKey = (t: { id: number; takeOwnershipId?: string }): string => t.takeOwnershipId ?? `number ${t.id}`;

export const takeTiles = (p: Project, segmentId: number, durations?: TakeDurations): TakeTileData[] => {
  const seg = p.segments.find((s) => s.id === segmentId);
  if (!seg) return [];
  // EXACTLY ONE `current` per segment (the now-playing / default-preview take): the recording take
  // if it lives here, else the first Good take. Corrected model — many Good (`active`) takes coexist,
  // so `current` is no longer "every active take" (which made all rows look selected).
  const recId = p.recordingTakeId;
  const recHere = recId != null && seg.takes.some((t) => t.id === recId);
  // During a mid-verb gap (Rewind/Retry), recordingTakeId is briefly null while status stays
  // "recording". Suppress the default-preview fallback here so the highlight does not jump
  // back to the first Good take and return.
  const inVerbGap = recId == null && p.status === "recording";
  const currentId = recHere ? recId : inVerbGap ? undefined : seg.takes.find((t) => t.state === "active")?.id;
  return seg.takes.map((t, i) => {
    const durMs = takeDisplayDurationMs(t, durations, recId);
    return {
      n: i + 1, state: t.state, dur: fmtClock(durMs), durMs,
      markers: markerSummary(t.markers),
      current: t.id === currentId,
      recording: recId != null && t.id === recId, // transient REC pointer (not keep-status)
      lastViewed: t.state === "superseded" && i === 0,
      segmentId: seg.id, takeId: t.id, key: takeKey(t),
      // GOP seq range for the filmstrip's keyframe thumbnails (one keyframe per GOP).
      // A row without footage has none, and its range still says 0.
      firstSeq: t.durationMs > 0 ? t.bufferRange?.firstGopIndex : undefined,
      lastSeq: t.durationMs > 0 ? t.bufferRange?.lastGopIndex : undefined,
    };
  });
};

export interface CullGroupView { segmentId: number; name: string; colorIndex: number; takes: TakeTileData[] }
export const cullGroups = (p: Project, durations?: TakeDurations): CullGroupView[] =>
  p.segments.map((s) => ({
    segmentId: s.id,
    name: s.label ?? `Segment ${s.id}`,
    colorIndex: ((s.id - 1) % 5) + 1,
    takes: takeTiles(p, s.id, durations),
  }));

export interface MarkerRowView {
  icon: "star" | "flag"; time: string; label: string; promoted?: boolean; chapter?: string;
  segmentId: number; takeId: number; markerId: number; // for togglePromote
}
/** One take in the lane's parts strip: the segment AS a sequence (Export-Prep shows the
 *  shipping parts solid and kept-but-not-shipping Alternatives as ghosts IN POSITION —
 *  the keep-status model made visible; an Alternative is a bucket, not a link). */
export interface LanePart { takeId: number; segmentId: number; n: number; dur: string; durMs: number; ships: boolean; state: string }
export interface LaneView { segmentId: number; name: string; colorIndex: number; start: string; dur: string; chapter: string; markers: MarkerRowView[]; parts: LanePart[] }
export const exportLanes = (p: Project, durations?: TakeDurations): LaneView[] => {
  let offset = 0;
  const lanes: LaneView[] = [];
  for (const s of p.segments) {
    // Output inclusion is driven by each take state's projection in the registry: a segment
    // concatenates every shipping take in order, matching Rust derive_edl and export_project.
    const shipping = s.takes.filter((t) => shipsToOutput(t.state));
    // Parts strip: shipping takes + KEPT backups (Alternatives) in their real sequence
    // position. Excluded/scrapped states stay out (they're not part of the story).
    const parts: LanePart[] = s.takes
      .map((t, i) => {
        const durMs = takeDisplayDurationMs(t, durations, p.recordingTakeId);
        return { takeId: t.id, segmentId: s.id, n: i + 1, dur: fmtClock(durMs), durMs, ships: shipsToOutput(t.state), state: t.state };
      })
      .filter((pt, i) => pt.ships || s.takes[i].state === "alternative");
    // A segment with ONLY alternatives still shows (greyed) — otherwise its kept takes
    // would be unreachable from Export-Prep.
    if (!shipping.length && !parts.length) continue;
    const start = offset;
    const segDur = shipping.reduce((a, t) => a + takeDisplayDurationMs(t, durations, p.recordingTakeId), 0);
    // markers in output time: each take's markers converted onto the real playback clock and offset by earlier parts
    const markers: MarkerRowView[] = [];
    let takeOffset = start;
    for (const t of shipping) {
      const timing = matchingTakeDuration(t, durations, p.recordingTakeId);
      for (const m of t.markers) {
        const atMs = timing?.items?.length ? storedToPlaybackMs(timing.items, m.positionMs) : m.positionMs;
        markers.push({
          icon: m.type === "star" ? "star" : "flag",
          time: fmtChapter(takeOffset + atMs),
          label: m.label,
          promoted: (m as Marker).behavior?.kind === "promote-to-chapter",
          chapter: m.label,
          segmentId: s.id, takeId: t.id, markerId: m.id,
        });
      }
      takeOffset += timing?.durationMs ?? t.durationMs;
    }
    lanes.push({
      parts,
      segmentId: s.id,
      name: s.label ?? `Segment ${s.id}`,
      colorIndex: ((s.id - 1) % 5) + 1,
      start: fmtChapter(start),
      dur: fmtChapter(segDur),
      chapter: s.label ?? `Chapter ${s.order}`,
      markers,
    });
    offset += segDur;
  }
  return lanes;
};

export const totalOutputMs = (p: Project, durations?: TakeDurations) =>
  p.segments.reduce((a, s) => a + s.takes.filter((t) => shipsToOutput(t.state)).reduce((x, t) => x + takeDisplayDurationMs(t, durations, p.recordingTakeId), 0), 0);
export const chapterCount = (p: Project) =>
  exportLanes(p).length + exportLanes(p).flatMap((l) => l.markers).filter((m) => m.promoted).length;
