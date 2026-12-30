/** Recorded preview IO only: resident evidence and a bounded, seek-aware MSE fill loop.
 * Fetch completion is not residency. Every instance belongs to exactly one generation. */
export interface BufferedInterval { startMs: number; endMs: number }
export interface BufferedSnapshot {
  sessionId: number;
  durationMs: number;
  ranges: BufferedInterval[];
}
export type PlaybackStatus = "loading" | "seeking" | "waiting" | "error" | "ready";
export const playbackStatusText = (status?: PlaybackStatus) => {
  switch (status) {
    case "loading": return "Loading preview…";
    case "seeking": return "Seeking…";
    case "waiting": return "Waiting for playback…";
    case "error": return "Playback failed";
    default: return "";
  }
};
export interface TimeRangesLike {
  readonly length: number;
  start(index: number): number;
  end(index: number): number;
}
export interface PlaybackItem {
  seq: number;
  baseMs?: number;
  durationMs?: number;
  storedDurationMs?: number;
}
/** Whether the SELECTED media carries audio, decided by backend packet evidence for every
 * selected GOP. There is no third "unknown" state: evidence that cannot be read is an error,
 * never a guess, and never an optional-audio fallback to a global init. */
export type AudioMode = "required" | "absent";
/** An init segment built from the SELECTED media's own validated codec header. */
export interface InitData { data: ArrayBuffer; codec: string }
export interface PlaybackPlan {
  items: PlaybackItem[];
  durationMs: number;
  audio: AudioMode;
  /** The ONLY initialization a session may use. `audio` is present exactly when the evidence
   *  says audio is required. */
  init: { video: InitData; audio?: InitData };
}
/** Media the preview cannot play as recorded. Retrying cannot change it, so the caller offers
 * Back to live only. Nothing is muted, skipped, or filled with synthesized silence. */
export class UnsupportedMediaError extends Error {
  constructor(message: string) { super(message); this.name = "UnsupportedMediaError"; }
}
type Seconds = Array<[number, number]>;
export function readRanges(ranges: TimeRangesLike): Seconds {
  return Array.from({ length: ranges.length }, (_, i) => [ranges.start(i), ranges.end(i)]);
}
function intersect(a: Seconds, b: Seconds): Seconds {
  const result: Seconds = [];
  for (const [as, ae] of a) for (const [bs, be] of b) {
    const start = Math.max(as, bs), end = Math.min(ae, be);
    if (end > start) result.push([start, end]);
  }
  return result;
}
export function takeIntervals(ranges: Seconds, origin: number | undefined, durationMs: number): BufferedInterval[] {
  if (origin == null || !Number.isFinite(origin) || !(durationMs > 0)) return [];
  const sorted = ranges.map(([start, end]) => ({
    startMs: Math.max(0, (start - origin) * 1000),
    endMs: Math.min(durationMs, (end - origin) * 1000),
  })).filter(r => Number.isFinite(r.startMs) && Number.isFinite(r.endMs) && r.endMs > r.startMs)
    .sort((a, b) => a.startMs - b.startMs);
  const result: BufferedInterval[] = [];
  for (const range of sorted) {
    const previous = result[result.length - 1];
    // Only overlap/touching intervals merge. Never smooth a real gap.
    if (previous && range.startMs <= previous.endMs) previous.endMs = Math.max(previous.endMs, range.endMs);
    else result.push({ ...range });
  }
  return result;
}
export function itemIndex(items: PlaybackItem[], ms: number, durationMs: number): number {
  if (!items.length) return 0;
  if (items.every(item => item.baseMs != null)) {
    let lo = 0, hi = items.length;
    while (lo + 1 < hi) {
      const mid = (lo + hi) >>> 1;
      if (items[mid].baseMs! <= ms) lo = mid;
      else hi = mid;
    }
    return lo;
  }
  // Only the legacy absolute-PTS fallback lacks a per-item time table.
  return Math.max(0, Math.min(items.length - 1, Math.floor(ms / Math.max(1, durationMs) * items.length)));
}
export const containsTime = (ranges: BufferedInterval[], ms: number) =>
  ranges.some(r => ms >= r.startMs && ms < r.endMs);
/** Where item `index` starts, from real bases when the plan has them. */
export function itemBaseMs(items: PlaybackItem[], index: number, durationMs: number): number {
  const base = items[index]?.baseMs;
  if (base != null) return base;
  return items.length ? Math.max(0, durationMs) * index / items.length : 0;
}
/** Map a position on a Take's stored GOP-duration axis (as saved in `project.json` markers,
 *  which is shorter in older recordings) to the same picture on the real playback axis,
 *  matching export's `TakeFootage::locate` + `OutputClock::file_ms`. */
export function storedToPlaybackMs(items: readonly PlaybackItem[], storedMs: number): number {
  if (!items.length) return Math.max(0, storedMs);
  const clamped = Math.max(0, storedMs);
  let storedCursor = 0;
  let lastBase = 0;
  let lastDur = 0;
  for (let i = 0; i < items.length; i++) {
    const item = items[i];
    const realDur = item.durationMs ?? 0;
    const storedDur = item.storedDurationMs ?? realDur;
    const base = item.baseMs ?? 0;
    lastBase = base;
    lastDur = realDur;
    if (storedDur <= 0) continue;
    if (clamped < storedCursor + storedDur || i === items.length - 1) {
      const offset = clamped - storedCursor;
      const limit = realDur > 0 ? Math.max(0, realDur - 1) : offset;
      return base + Math.min(offset, limit);
    }
    storedCursor += storedDur;
  }
  return lastBase + Math.max(0, lastDur - 1);
}
/** Inverse of `storedToPlaybackMs`: map a position on the real playback axis back onto the
 *  Take's stored GOP-duration axis so newly added markers export at the same picture. */
export function playbackToStoredMs(items: readonly PlaybackItem[], playbackMs: number): number {
  if (!items.length) return Math.max(0, playbackMs);
  const clamped = Math.max(0, playbackMs);
  let storedCursor = 0;
  for (let i = 0; i < items.length; i++) {
    const item = items[i];
    const realDur = item.durationMs ?? 0;
    const storedDur = item.storedDurationMs ?? realDur;
    const base = item.baseMs ?? 0;
    if (realDur <= 0) {
      storedCursor += storedDur;
      continue;
    }
    if (clamped < base + realDur || i === items.length - 1) {
      const offset = Math.max(0, clamped - base);
      const limit = i === items.length - 1 ? storedDur : Math.max(0, storedDur - 1);
      return storedCursor + Math.min(offset, limit);
    }
    storedCursor += storedDur;
  }
  return storedCursor;
}
/**
 * Resolve a requested position that is NOT inside any resident interval, once the media that
 * can cover it has been appended. Returns the last resident position when the request lies past
 * the end of what the covering fragment actually produced — required audio and video tails end
 * at different times (each track ends on its own frame/packet boundary), so the authoritative
 * planned duration is legitimately later than the last commonly playable sample.
 *
 * `undefined` (a genuine hole, the caller must fail) when resident media exists AFTER the
 * request, when the request is covered by anything but the plan's FINAL item, or when the
 * resident tail does not reach into that final fragment at all. Only the plan's end can end
 * early this way; an interior request gets no slack merely because nothing later happens to be
 * resident — that would snap a long unloaded fragment backward instead of reporting the hole.
 * The admissible distance is the final item's own base from the plan — real per-fragment
 * evidence, never a fixed tolerance that could swallow a missing fragment.
 */
export function residentEndpoint(
  items: PlaybackItem[], ranges: BufferedInterval[], ms: number, durationMs: number,
): number | undefined {
  const last = ranges[ranges.length - 1];
  if (!last || !items.length || ranges.some(range => range.startMs > ms)) return undefined;
  const terminal = items.length - 1;
  if (itemIndex(items, ms, durationMs) !== terminal) return undefined;
  const base = itemBaseMs(items, terminal, durationMs);
  return last.endMs > base ? last.endMs : undefined;
}

/** Structural subset of SourceBuffer, also implemented by the deterministic event adapter. */
export interface AppendBuffer {
  readonly updating: boolean;
  readonly buffered: TimeRangesLike;
  appendBuffer(data: ArrayBuffer): void;
  remove(start: number, end: number): void;
  addEventListener(type: string, listener: EventListener): void;
  removeEventListener(type: string, listener: EventListener): void;
}
export interface PlaybackIO {
  video: { buffer: AppendBuffer; init: ArrayBuffer };
  audio?: { buffer: AppendBuffer; init: ArrayBuffer };
  fetch(kind: "v" | "a", item: PlaybackItem): Promise<ArrayBuffer | null>;
  /** HTMLMediaElement.buffered when available, not a fetched-count surrogate. */
  buffered?: () => TimeRangesLike;
  currentTime: () => number;
  seal: () => void;
  close: () => void;
}
interface BufferOptions {
  sessionId: number;
  loadPlan: () => Promise<PlaybackPlan>;
  /** Receives the resolved plan so required/absent audio is decided from evidence BEFORE any
   *  media resource is allocated. */
  open: (plan: PlaybackPlan) => Promise<PlaybackIO>;
  positionMs: () => number;
  onSnapshot: (snapshot: BufferedSnapshot) => void;
  onPlan?: (items: readonly PlaybackItem[]) => void;
  onChange: () => void;
  /** `retryable` is false for media the preview cannot play as recorded: offer Back to live
   *  only, never a Retry that cannot change the outcome. */
  onError: (message: string, retryable: boolean) => void;
  onProgress?: (fraction: number) => void;
  /** Injected for deterministic timeout tests. No polling/retry timers. */
  schedule?: (callback: () => void, ms: number) => () => void;
}
const CANCELLED = new Error("Preview session replaced");

/** One evidence request never asks for more sequences than the backend accepts (its own bound
 *  is 5,000), so a long take's plan can never come back API-truncated and be mistaken for
 *  missing footage. */
export const TIMING_PAGE_SEQS = 5_000;
/** Refuse an absurd selection outright instead of paging forever. */
export const TIMING_PAGE_LIMIT = 500;
/** Whether the SELECTED media's own codec header can initialise a track. There is no
 *  "matches the global endpoint" state: nothing global participates.
 *
 *  `unknown` is deliberately distinct from `missing` and from `divergent`. It means the recording
 *  never wrote down WHICH configuration some of the selected media belongs to, so no header can be
 *  attributed to it. That is not evidence of a configuration change, and it is not a header that
 *  was recorded and then lost; guessing one would be the only way to resolve it, so it refuses. */
export type HeaderState = "usable" | "missing" | "unreadable" | "divergent" | "unknown";
/** An init segment the backend built from the selection's own header (base64 + codec). */
export interface InitEvidence { data: string; codec: string }
/** `get_playback_plan_evidence` for one page of the selection. */
export interface PlanEvidence {
  items: Array<{ seq: number; durationMs: number; storedDurationMs?: number; hasAudio: boolean }>;
  missing: number[];
  audio: "required" | "absent" | "mixed" | null;
  audioHeader: HeaderState;
  videoHeader: HeaderState;
  /** Present exactly when the matching header state is usable (audio only when required). */
  videoInit: InitEvidence | null;
  audioInit: InitEvidence | null;
  sampleWithAudio: number[];
  sampleWithoutAudio: number[];
}
export interface PlanEvidenceOptions {
  /** The EXACT selected sequences in playback order. Assembled plans pass their own list, so
   *  sequences they excluded are never requested and never appear in the plan. */
  seqs: number[];
  /** One bounded request; never more than `TIMING_PAGE_SEQS` sequences. */
  page: (seqs: number[]) => Promise<PlanEvidence>;
  /** Ownership check between pages: a replaced session stops paging immediately. */
  alive: () => boolean;
  /** Decodes the backend's base64 init bytes (injected so the lib stays transport-free). */
  decode: (data: string) => ArrayBuffer;
  /** Caller-supplied bases/duration (assembled plans) stay authoritative; evidence then only
   *  decides the audio mode and the initialization. */
  keep?: { items: PlaybackItem[]; durationMs: number };
}
/** The inclusive seq run of a simple take, validated before it is materialised. */
export function spanSeqs(firstSeq: number, lastSeq: number): number[] {
  const expected = lastSeq - firstSeq + 1;
  if (!Number.isInteger(firstSeq) || !Number.isInteger(lastSeq) || expected <= 0) {
    throw new Error("This take has no media sequence range. Return to live.");
  }
  if (expected > TIMING_PAGE_SEQS * TIMING_PAGE_LIMIT) {
    throw new Error("This take's media timing plan is too large to read. Return to live.");
  }
  return Array.from({ length: expected }, (_, i) => firstSeq + i);
}
/** An older backend has no such command. Reported as what it is, with the accurate action. */
function readFailure(error: unknown): Error {
  const message = error instanceof Error ? error.message : String(error);
  if (/not found|not allowed|unknown command|not registered/i.test(message)) {
    return new Error(`This build cannot read playback information from the app (${message}). Update the app, then try again, or return to live.`);
  }
  return new Error(`This take's playback information could not be read (${message}). Retry to load again, or return to live.`);
}
const sameInit = (a: InitEvidence | null, b: InitEvidence | null) =>
  a?.data === b?.data && a?.codec === b?.codec;
const CODEC_CHANGE =
  "This take's media changes codec configuration partway through, so it cannot be previewed as one take. Return to live.";
/**
 * Read the selection's timing, audio and initialization evidence in bounded sequential pages,
 * then classify it. There is NO fallback: a failed or empty response, an unknown command, a
 * missing/divergent/unreadable header, or unresolvable media are all errors. Nothing is ever
 * initialised from a global endpoint, a neighbouring recording's header, or a guessed codec.
 *
 * A genuinely mixed audio-packet layout throws `UnsupportedMediaError` (non-retryable): nothing
 * is muted, skipped, or filled with synthesized silence, and no claim is made about export.
 */
export async function loadPlanEvidence(options: PlanEvidenceOptions): Promise<PlaybackPlan> {
  const { seqs } = options;
  if (!seqs.length) throw new Error("This take has no media sequence range. Return to live.");
  if (seqs.length > TIMING_PAGE_SEQS * TIMING_PAGE_LIMIT) {
    throw new Error("This take's media timing plan is too large to read. Return to live.");
  }
  const rows: PlanEvidence["items"] = [];
  const missing: number[] = [];
  let withAudio = 0, withoutAudio = 0;
  let audioHeader: HeaderState | undefined, videoHeader: HeaderState | undefined;
  let videoInit: InitEvidence | null = null, audioInit: InitEvidence | null = null;
  let sampleWith: number[] = [], sampleWithout: number[] = [];
  /** Deferred: only a selection that needs audio everywhere can be failed for disagreeing
   *  about it. See the paging loop. */
  let audioDisagreed = false;
  for (let start = 0; start < seqs.length; start += TIMING_PAGE_SEQS) {
    if (!options.alive()) throw CANCELLED;
    let page: PlanEvidence;
    try {
      page = await options.page(seqs.slice(start, start + TIMING_PAGE_SEQS));
    } catch (error) {
      throw readFailure(error);
    }
    if (!options.alive()) throw CANCELLED; // a stale page never extends a replaced plan
    if (start === 0) {
      ({ audioHeader, videoHeader, videoInit, audioInit } = page);
    } else {
      // Video is required by every plan, so its cross-page agreement is checked here, on the
      // actual header evidence rather than a status word.
      if (page.videoHeader !== videoHeader || !sameInit(page.videoInit, videoInit)) {
        // Deterministic for this recording: its copy already says Return to live, so it must not
        // also be offered a Retry that cannot succeed.
        throw new UnsupportedMediaError(CODEC_CHANGE);
      }
      // Audio agreement is NOT decided yet. A page of audio-carrying media followed by a page
      // with none legitimately reports different audio evidence, and that is a MIXED LAYOUT —
      // reported below as unsupported media, never as a retryable codec change. The comparison
      // is only meaningful once the aggregate says audio is required for the whole selection.
      if (page.audioHeader !== audioHeader || !sameInit(page.audioInit, audioInit)) {
        audioDisagreed = true;
      }
    }
    for (const row of page.items) rows.push(row);
    for (const seq of page.missing) missing.push(seq);
    withAudio += page.items.filter(item => item.hasAudio).length;
    withoutAudio += page.items.filter(item => !item.hasAudio).length;
    if (sampleWith.length < 4) sampleWith = sampleWith.concat(page.sampleWithAudio).slice(0, 4);
    if (sampleWithout.length < 4) sampleWithout = sampleWithout.concat(page.sampleWithoutAudio).slice(0, 4);
  }
  if (missing.length) {
    throw new Error(`This take's media is incomplete: ${missing.length} recorded piece(s) could not be read (first at ${missing[0]}). Retry to load again, or return to live.`);
  }
  if (!rows.length) {
    throw new Error("This take's playback information is empty, so none of its media could be planned. Retry to load again, or return to live.");
  }
  // The response is positional: a partial/reordered table must not silently edit footage out.
  if (rows.length !== seqs.length || rows.some((row, i) =>
    row.seq !== seqs[i] || !Number.isFinite(row.durationMs) || row.durationMs <= 0)) {
    throw new Error("This take's media timing plan is incomplete. Retry to load again, or return to live.");
  }
  if (withAudio && withoutAudio) {
    throw new UnsupportedMediaError(
      `This take cannot be previewed: audio packets are present in only part of its media (${withAudio} of ${rows.length} pieces, for example ${sampleWith[0]} with audio and ${sampleWithout[0]} without). Nothing was changed. Return to live.`,
    );
  }
  const audio: AudioMode = withAudio ? "required" : "absent";
  // Video is never optional: an unusable header is typed evidence, not a legacy codec guess.
  if (videoHeader !== "usable" || !videoInit) {
    throw headerFailure("video", videoHeader);
  }
  if (audio === "required") {
    // Now — and only now — disagreeing audio evidence is a real configuration change rather
    // than the signature of a layout already ruled out above.
    if (audioDisagreed) throw new UnsupportedMediaError(CODEC_CHANGE);
    if (audioHeader !== "usable" || !audioInit) {
      throw headerFailure("audio", audioHeader);
    }
  }
  const init: PlaybackPlan["init"] = {
    video: { data: options.decode(videoInit.data), codec: videoInit.codec },
    // Evidence-backed video-only never carries an audio track, whatever configuration exists.
    audio: audio === "required" && audioInit
      ? { data: options.decode(audioInit.data), codec: audioInit.codec }
      : undefined,
  };
  if (options.keep) return { ...options.keep, audio, init };
  let base = 0;
  const items = rows.map(row => {
    const item: PlaybackItem = {
      seq: row.seq,
      baseMs: base,
      durationMs: row.durationMs,
      storedDurationMs: row.storedDurationMs ?? row.durationMs,
    };
    base += row.durationMs;
    return item;
  });
  return { items, durationMs: base, audio, init };
}
function headerProblem(track: "video" | "audio", state?: HeaderState): string {
  switch (state) {
    case "missing": return `This take's ${track} configuration was not recorded with its media.`;
    case "unreadable": return `This take's ${track} configuration cannot be read.`;
    case "divergent": return `This take's media spans more than one ${track} configuration.`;
    case "unknown": return `This take's media does not say which ${track} configuration part of it was recorded with.`;
    default: return `This take's ${track} configuration is unavailable.`;
  }
}
/** Verdicts that re-reading the SAME recorded media must reproduce. Offering Retry for these
 *  would be a lie, so they surface as unsupported media with Back to live only.
 *
 *  `unreadable` is deliberately absent: a read can fail for a reason that is not about the
 *  recording at all (this app's own logs contain a burst of descriptor-exhaustion failures), so
 *  retrying it is honest. */
const SETTLED_HEADER_STATES: readonly HeaderState[] = ["missing", "divergent", "unknown"];
function headerFailure(track: "video" | "audio", state?: HeaderState): Error {
  const problem = headerProblem(track, state);
  return state && SETTLED_HEADER_STATES.includes(state)
    ? new UnsupportedMediaError(`${problem} Return to live.${state === "unknown" ? " Exporting this take may still work." : ""}`)
    : new Error(`${problem} Retry to load again, or return to live.`);
}

export class PlaybackBuffer {
  private live = true;
  private cleanups = new Set<() => void>();
  private io?: PlaybackIO;
  /** Only the timeline half of a plan is ever read here; `audio`/`init` belong to `open`, which
   *  is why the pre-load placeholder is not obliged to invent them. */
  private plan: Pick<PlaybackPlan, "items" | "durationMs"> = { items: [], durationMs: 0 };
  private appended = new Set<number>();
  private historical: BufferedInterval[] = [];
  private cursor = 0;
  private filling = false;
  private initialized = false;
  private seekEpoch = 0;
  private target?: number;
  private targetResolved = false;
  private firstPlayableMs?: number;
  private sealed = false;
  private lastSnapshot = "";
  private playVersion = 0;
  private playPending = false;
  origin?: number;
  ranges: BufferedInterval[] = [];
  error?: string;
  constructor(private options: BufferOptions) { this.publish(true); }
  get active() { return this.live; }
  get durationMs() { return this.plan.durationMs; }
  get completedItems() { return this.appended.size; }
  /** Total planned items — lets the player detect an all-appended no-op fill (stall diagnostics). */
  get totalItems() { return this.plan.items.length; }
  get pendingSeekMs() { return this.target; }
  /** True only when the pending seek can actually be applied: resident, or resolved to the
   *  last commonly playable sample. Never true while required media may still arrive. */
  get seekReady() {
    return this.target != null && (this.targetResolved || containsTime(this.ranges, this.target));
  }
  /** Capture ownership for events, promises and resource cleanup, including startup IO. */
  guard<T extends unknown[]>(callback: (...args: T) => void): (...args: T) => void {
    return (...args) => { if (this.live) callback(...args); };
  }
  own(cleanup: () => void): () => void {
    if (!this.live) { cleanup(); return () => {}; }
    this.cleanups.add(cleanup);
    return () => this.cleanups.delete(cleanup);
  }
  private publish(force = false) {
    const snapshot: BufferedSnapshot = {
      sessionId: this.options.sessionId, durationMs: this.durationMs, ranges: this.ranges,
    };
    const key = JSON.stringify(snapshot);
    if (force || key !== this.lastSnapshot) {
      this.lastSnapshot = key;
      this.options.onSnapshot(snapshot);
    }
  }
  snapshot() {
    if (!this.live || !this.io) return;
    let resident = readRanges(this.io.video.buffer.buffered);
    if (this.io.audio) resident = intersect(resident, readRanges(this.io.audio.buffer.buffered));
    const combined = this.io.buffered?.();
    // Prefer the element's combined evidence when populated; its fallback still requires
    // every track. Intersect to avoid MSE's ended-track range extension claiming absent bytes.
    if (combined?.length) resident = intersect(resident, readRanges(combined));
    this.ranges = takeIntervals(resident, this.origin, this.durationMs);
    this.historical = takeIntervals([
      ...this.historical.map(r => [r.startMs / 1000, r.endMs / 1000] as [number, number]),
      ...this.ranges.map(r => [r.startMs / 1000, r.endMs / 1000] as [number, number]),
    ], 0, this.durationMs);
    this.publish();
  }
  dispose() {
    if (!this.live) return;
    this.live = false; // before abort/load/pause can dispatch anything
    for (const cleanup of this.cleanups) cleanup();
    this.cleanups.clear();
    this.io?.close();
    this.io = undefined;
    this.ranges = [];
    this.historical = [];
    this.publish();
  }
  fail(error: unknown) {
    if (!this.live) return;
    this.error = error instanceof Error ? error.message : String(error);
    const retryable = !(error instanceof UnsupportedMediaError);
    this.dispose();
    this.options.onError(this.error, retryable);
  }
  /** A bounded wait also cancels on replacement; late results have no authority. */
  private wait<T>(promise: Promise<T>): Promise<T> {
    return new Promise<T>((resolve, reject) => {
      let settled = false;
      let remove = () => {};
      let cancelTimer = () => {};
      const finish = (value: T | undefined, error?: unknown) => {
        if (settled) return;
        settled = true; cancelTimer(); remove();
        if (error) reject(error); else resolve(value as T);
      };
      remove = this.own(() => finish(undefined, CANCELLED));
      const schedule = this.options.schedule ?? ((cb, ms) => {
        const timer = setTimeout(cb, ms); return () => clearTimeout(timer);
      });
      cancelTimer = schedule(() => finish(undefined, new Error("Preview media operation timed out. Retry to load again.")), 15000);
      promise.then(value => finish(value), error => finish(undefined, error));
    });
  }
  /** One operation, one updateend. Removal can never count as an append. */
  private async update(buffer: AppendBuffer, operation: () => void) {
    let cleanup = () => {};
    const completion = new Promise<void>((resolve, reject) => {
      const done: EventListener = () => resolve();
      const failed: EventListener = () => reject(new Error("Media append or removal failed. Retry to load again."));
      buffer.addEventListener("updateend", done);
      buffer.addEventListener("error", failed);
      buffer.addEventListener("abort", failed);
      cleanup = () => {
        buffer.removeEventListener("updateend", done);
        buffer.removeEventListener("error", failed);
        buffer.removeEventListener("abort", failed);
      };
      try { operation(); } catch (error) { reject(error); }
    });
    try { await this.wait(completion); }
    finally { cleanup(); }
    if (!this.live) throw CANCELLED;
    this.snapshot();
    this.options.onChange();
  }
  private async append(buffer: AppendBuffer, data: ArrayBuffer) {
    try { await this.update(buffer, () => buffer.appendBuffer(data)); }
    catch (error) {
      if (!this.live) throw CANCELLED;
      if (!(error instanceof Error) || error.name !== "QuotaExceededError") throw error;
      const before = readRanges(buffer.buffered);
      const start = before[0]?.[0];
      const end = this.io!.currentTime() - 5;
      if (start == null || !(end > start)) throw new Error("Preview buffer is full; no older media can be released. Retry to load again.");
      const size = (ranges: Seconds) => ranges.reduce((sum, [s, e]) => sum + e - s, 0);
      await this.update(buffer, () => buffer.remove(start, end));
      if (size(readRanges(buffer.buffered)) >= size(before)) throw new Error("Preview buffer could not release older media. Retry to load again.");
      // Exactly one retry after a verified removal; a second quota error is terminal.
      await this.update(buffer, () => buffer.appendBuffer(data));
    }
  }
  async start() {
    try {
      const plan = await this.wait(this.options.loadPlan());
      if (!this.live) return;
      if (!plan.items.length || !(plan.durationMs > 0)) throw new Error("This preview has no playable media plan.");
      this.plan = plan;
      this.options.onPlan?.(plan.items);
      if (this.target != null) this.target = Math.min(this.target, Math.max(0, this.durationMs - 1));
      this.publish();
      // open may outlive disposal; close its result even if the bounded wait lost authority.
      const opening = this.options.open(plan).then(io => {
        if (!this.live) io.close();
        return io;
      });
      const io = await this.wait(opening);
      if (!this.live) return;
      this.io = io;
      await Promise.all([
        this.append(io.video.buffer, io.video.init),
        io.audio ? this.append(io.audio.buffer, io.audio.init) : Promise.resolve(),
      ]);
      if (!this.live) return;
      this.initialized = true;
      await this.fill();
    } catch (error) { if (this.live) this.fail(error); }
  }
  /** Returns true only for a previously resident, now evicted position: caller replaces MSE.
   * Missing never-resident data is not treated as eviction and never silently skipped. */
  seek(ms: number): boolean {
    if (!this.live) return false;
    this.seekEpoch++;
    this.cancelPlay();
    this.targetResolved = false;
    this.target = Math.max(0, Math.min(this.durationMs > 0 ? Math.max(0, this.durationMs - 1) : ms, ms));
    // Start/Replay use the first observed common sample (AAC may lead/lag video).
    // This changes the seek destination, never the resident ranges or media origin.
    if (this.target === 0 && this.firstPlayableMs != null) this.target = this.firstPlayableMs;
    this.snapshot();
    if (!containsTime(this.ranges, this.target) && containsTime(this.historical, this.target)) return true;
    this.cursor = Math.max(0, itemIndex(this.plan.items, this.target, this.durationMs) - 2);
    void this.fill();
    return false;
  }
  settleSeek() { this.target = undefined; this.targetResolved = false; }
  cancelPlay() { ++this.playVersion; this.playPending = false; }
  /** Media play promises are IO too: pause/new seek invalidates them within a generation. */
  play(wanted: boolean, play: () => Promise<void>, blocked: (error: unknown) => void) {
    if (!this.live || !wanted || this.origin == null || this.target != null || this.playPending) return;
    const version = ++this.playVersion;
    this.playPending = true;
    void play().then(() => {
      if (this.live && version === this.playVersion) this.playPending = false;
    }, error => {
      if (!this.live || version !== this.playVersion) return;
      this.playPending = false;
      blocked(error);
    });
  }
  async fill() {
    if (!this.live || !this.initialized || this.filling) return;
    this.filling = true;
    try {
      while (this.live) {
        const head = itemIndex(this.plan.items, this.target ?? this.options.positionMs(), this.durationMs);
        // Always append the known first item alone before establishing the immutable origin.
        const anchor = this.origin == null;
        while (!anchor && this.cursor < this.plan.items.length && this.appended.has(this.cursor)) this.cursor++;
        if (!anchor && (this.cursor >= this.plan.items.length || this.cursor >= head + 24)) break;
        const index = anchor ? 0 : this.cursor;
        const item = this.plan.items[index];
        const epoch = this.seekEpoch;
        const io = this.io!;
        let video: ArrayBuffer | null, audio: ArrayBuffer | null;
        try {
          [video, audio] = await this.wait(Promise.all([
            io.fetch("v", item), io.audio ? io.fetch("a", item) : Promise.resolve(null),
          ]));
        } catch (error) {
          if (!this.live) return;
          if (!anchor && epoch !== this.seekEpoch) continue;
          throw error;
        }
        if (!this.live) return;
        if (!anchor && epoch !== this.seekEpoch) continue; // superseded seek's bytes never queue
        if (!video?.byteLength || (io.audio && !audio?.byteLength)) {
          throw new Error(`Required ${!video?.byteLength ? "video" : "audio"} for fragment ${item.seq} is unavailable. Retry to load again, or return to live.`);
        }
        await Promise.all([
          this.append(io.video.buffer, video),
          io.audio ? this.append(io.audio.buffer, audio!) : Promise.resolve(),
        ]);
        if (!this.live) return;
        this.appended.add(index); // both updateends, never a receipt or a removal
        if (anchor) {
          const initial = readRanges(io.video.buffer.buffered)[0];
          if (!initial) throw new Error("The initial media fragment did not establish a playback timeline.");
          this.origin = initial[0] - (item.baseMs ?? 0) / 1000;
          this.snapshot();
          this.firstPlayableMs = this.ranges[0]?.startMs;
          if (this.firstPlayableMs == null) throw new Error("The initial fragment has no common playable audio/video range.");
          if (this.target === 0) this.target = this.firstPlayableMs;
        }
        if (epoch === this.seekEpoch && this.cursor === index) this.cursor++;
        // A seek before plan/first append must use the REAL bases once available.
        if (anchor && this.target != null) this.cursor = Math.max(0, itemIndex(this.plan.items, this.target, this.durationMs) - 2);
        this.snapshot();
        this.options.onProgress?.(this.appended.size / this.plan.items.length);
        this.options.onChange();
      }
      if (!this.live) return;
      if (this.target != null && !containsTime(this.ranges, this.target)) {
        // Everything that can cover the request is appended by now: either the request sits past
        // the last commonly playable sample (resolve to it) or footage is genuinely absent (fail).
        const endpoint = residentEndpoint(this.plan.items, this.ranges, this.target, this.durationMs);
        if (endpoint == null) {
          throw new Error("The requested position has no playable audio/video range. Retry to load again, or return to live.");
        }
        this.target = endpoint;
        this.targetResolved = true;
        this.options.onChange();
      }
      if (this.appended.size === this.plan.items.length && !this.sealed) {
        this.io!.seal();
        this.sealed = true;
      }
    } catch (error) { if (this.live) this.fail(error); }
    finally { this.filling = false; }
  }
}
