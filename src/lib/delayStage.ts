import { pageEvent } from "../logger";
import { MAX_PLAY_MS, MIN_PLAY_MS, type Anchor } from "../types/delayLoop";
import { stageBytes, stageHealth, type DelayPort, type StageTransport } from "../ipc/delayLoop";
import type { Moment, Plan, Presented, Reject, Reply, StagePlan, StageRow, Target, TraceEvent } from "../types/delayLoop";
import { computeDriftCorrection, sameTarget } from "./delayLoopController";

type Track = TraceEvent["track"];
const tracks = ["v", "a"] as const;
const MiB = 1024 * 1024;
const pendingLimit = 5 * MiB;
const residentLimit = 24 * MiB;
/** Without a new frame for this long, the picture is hidden. Once playback is established, the player is replaced too. */
const freezeMs = 250;
// A first start sets up the decoder and paints the video for the first time. With software graphics
// that can hold back frames for over a second while the player itself is healthy. Replacing it would
// repeat the same slow work, so a start gets its own limits: one gap, and the whole start.
const startGapMs = 3000;
const startLimitMs = 10000;
// A speed correction flushes the player, which can take a slow computer longer than freezeMs.
const flushGapMs = 1000;
/** A player without a frame for this long may be frozen or near freezeMs. A speed correction must wait for a fresh frame. */
const correctableMs = 50;
/** Frames must keep arriving for this long before playback counts as established. */
const steadyMs = 500;
/** An emptied player goes black at once, but the picture that covers it needs another frame or two to appear. So a
 * player that hands over to another one keeps its last frame for this long. */
export const LINGER_MS = 80;
export type StageStatus = "warming" | "gesture" | "playing" | "stopped" | "unsupported";
export type StageReporter = (status: StageStatus, detail?: string) => void;
/** Where to go on. `gone` tells that this video is not there any more, so a new moment is held instead. */
export type GoOn = Moment & { gone?: () => void };
/** Whole milliseconds from `MIN_PLAY_MS` to `MAX_PLAY_MS`. */
export type StageDelay = number;
export const validDelay = (ms: number) => Number.isInteger(ms) && ms >= MIN_PLAY_MS && ms <= MAX_PLAY_MS;
const startRejection: Record<Reject, string> = {
  invalid_mode: "Display not ready. Keep this window visible. For Room TV, mirror two displays and use fullscreen.",
  denied: "Live Delay was denied for this window.",
  invalid_delay: "This delay is not possible. It can be 4 to 45 seconds.",
  stale_view: "The display changed. Check the window and try again.",
  stale_plan: "The video source changed. Try starting Live Delay again.",
  busy: "Live Delay is busy. Try again in a moment.",
  unavailable: "Live Delay could not start. Check the video source and try again.",
};
/** The source reached the app, but Live Delay cannot play its format. */
export const videoFormatRejected = "Live Delay cannot use this video format.";
/** No player has kept video moving yet, so the computer itself may be the problem. */
export const startFailed = "Delayed video could not start on this computer. Trying again soon.";
/** Playback worked before. The person watching has nothing to do. */
export const pictureLost = "The delayed video stopped. It will come back by itself.";
/** The message to show while Live Delay waits before it starts a new player. */
export const retryNotice = (detail?: string) => [pictureLost, startFailed, videoFormatRejected].find(text => text === detail);
// Two quick replacements a minute cover a passing fault. After that each new try waits longer, so a
// computer that cannot keep up is not kept busy by starting players.
const retryWaits = [5000, 10000, 20000, 30000];
/** Playback that lasted this long makes the next wait short again. */
const healthyMs = 60000;
/** Video that cannot be played for this long is no passing glitch, so the source settings are named. */
const lastingMs = 3000;
type Cancel = () => void;
export interface StageIO extends StageTransport {
  now(): number;
  /** The time of day. Unlike `now`, it always moves on while the computer sleeps. */
  wall?(): number;
  timer(ms: number, fire: () => void): Cancel;
  supports(mime: string): boolean;
  create(): { video: HTMLVideoElement; source: MediaSource; url: string; release(): void };
}
export function browserStage(host: HTMLElement): StageIO {
  return {
    windows: /Windows/i.test(navigator.userAgent), fetch: (url, options) => fetch(url, options),
    now: () => performance.now(), wall: () => Date.now(),
    timer(ms, fire) { const id = setTimeout(fire, ms); return () => clearTimeout(id); },
    supports: mime => typeof MediaSource !== "undefined" && MediaSource.isTypeSupported(mime),
    create() {
      const video = document.createElement("video");
      const source = new MediaSource();
      const url = URL.createObjectURL(source);
      video.playsInline = true;
      video.disablePictureInPicture = true;
      // Each player fills the same place, so one can never push another off the screen.
      video.className = "absolute inset-0 size-full object-contain";
      host.append(video);
      return { video, source, url, release() { video.remove(); URL.revokeObjectURL(url); } };
    },
  };
}

/** Waiting cannot fix this: someone else owns the display now, or the format cannot be played. */
class StageEnded extends Error {
  constructor(readonly status: "stopped" | "unsupported", readonly detail?: string) { super("Stage ended"); }
}
export function lostDisplay(reply: Reply) {
  return reply.kind === "rejected" && (reply.reason === "stale_view" || reply.reason === "denied");
}
function requireOwner(reply: Reply, owner: Target) {
  if (reply.kind === "rejected" && lostDisplay(reply)) throw new StageEnded("stopped", startRejection[reply.reason]);
  if ("target" in reply && !sameTarget(reply.target, owner)) throw new StageEnded("stopped", startRejection.stale_view);
}
function requireStage(condition: unknown): asserts condition {
  if (!condition) throw new Error("Invalid or expired Stage evidence");
}

// A timeout must reject even if an underlying WebView promise never settles.
export function bounded<T>(io: StageIO, parent: AbortSignal, ms: number, work: (signal: AbortSignal) => Promise<T>) {
  return within(io, parent, ms, work, true);
}
/** The same for one request. When the answer is complete, nothing is cancelled any more: WebKitGTK keeps a
 * little memory for good each time a finished request is cancelled, and Live Delay asks many times every second. */
export function boundedRequest<T>(io: StageIO, parent: AbortSignal, ms: number, work: (signal: AbortSignal) => Promise<T>) {
  return within(io, parent, ms, work, false);
}
async function within<T>(io: StageIO, parent: AbortSignal, ms: number, work: (signal: AbortSignal) => Promise<T>, cancelAfter: boolean) {
  requireStage(!parent.aborted);
  const controller = new AbortController();
  let cancel!: Cancel;
  const done = new Promise<never>((_, reject) => {
    cancel = () => { controller.abort(); reject(new Error("Stage operation cancelled")); };
  });
  parent.addEventListener("abort", cancel, { once: true });
  const clear = io.timer(ms, cancel);
  const start = io.now();
  try {
    const result = await Promise.race([work(controller.signal), done]);
    requireStage(!parent.aborted && io.now() - start <= ms);
    if (cancelAfter) controller.abort();
    return result;
  } catch (error) {
    controller.abort();
    throw error;
  } finally {
    clear();
    parent.removeEventListener("abort", cancel);
  }
}

export function probePlatform(io: StageIO, signal: AbortSignal) {
  return bounded(io, signal, 1500, s => stageHealth(io, s));
}
// Cold WebKitGTK profiles initialize GStreamer synchronously on the first isTypeSupported
// call (~1.0 to 1.5 s). Warm it once outside the 1 s ready-query and media-grant deadlines.
export function warmMediaSource(supports: (mime: string) => boolean) {
  try {
    supports('video/mp4; codecs="avc1.42E01E"');
    supports('audio/mp4; codecs="mp4a.40.2"');
  } catch { /* Exact per-stream codec validation still runs when the decoder opens. */ }
}
export async function measureClock(port: DelayPort, now: () => number) {
  let rtt = Infinity, offset = 0;
  for (let i = 0; i < 8; i++) {
    const begin = now();
    const echo = await port.step({ op: "clock" });
    const end = now();
    requireStage(echo.kind === "clocked" && end >= begin);
    if (end - begin < rtt) {
      rtt = end - begin;
      offset = echo.node_ms - (begin + end) / 2;
    }
  }
  return { offset, uncertainty: rtt / 2, qualified: rtt <= 20 };
}

type Grant = { plan: Plan & { stage: StagePlan }; until: number; targetAt: number };
type Pair = { row: StageRow; plan_id: string; v: number; a: number };
const first = (r: StageRow) => Math.min(r.v_start_ms, r.a_start_ms);
const last = (r: StageRow) => Math.max(r.v_end_ms, r.a_end_ms);
function follows(row: StageRow, prior: StageRow) {
  return BigInt(row.seq) === BigInt(prior.seq) + 1n && row.n === prior.n + 1 &&
    prior.v_end_ms === row.v_start_ms && prior.a_end_ms === row.a_start_ms;
}
/** 29.97 or 30 fps, with at most a quarter of the frames late or skipped by a busy sender. */
function playable(r: StageRow) {
  const spans = r.video_pts_ms.map((pts, i) => (r.video_pts_ms[i + 1] ?? r.v_end_ms) - pts);
  const onTime = spans.filter(ms => ms >= 32 && ms <= 35);
  const even = onTime.reduce((sum, ms) => sum + ms, 0) + 32 * (spans.length - onTime.length);
  return spans.every(ms => ms >= 10 && ms <= 200) && onTime.length * 4 >= spans.length * 3 &&
    r.v_end_ms - r.v_start_ms - even <= 500;
}
function validatePlan(snapshot: Extract<Reply, { kind: "snapshot" }>, sent: number): Grant {
  requireStage(snapshot.state.kind === "ready" && snapshot.buffer_sufficient && snapshot.edge_pts_ms !== null &&
    snapshot.edge_arrival_ms !== null && snapshot.edge_arrival_ms <= snapshot.node_ms &&
    snapshot.node_ms - snapshot.edge_arrival_ms <= 250);
  const p = snapshot.state.plan, stage = p.stage, t = snapshot.edge_pts_ms - snapshot.configured_delay_ms;
  requireStage(stage && p.planned_target_ms === t && snapshot.completed_start_ms !== null && t <= snapshot.completed_start_ms);
  const rows = stage.rows, end = rows[rows.length - 1];
  requireStage(rows.length >= 2 && rows[0].seq === p.first_seq && rows[1].seq === p.target_seq &&
    rows[1].v_start_ms <= t && t < rows[1].v_end_ms && end.seq === p.last_seq &&
    Math.min(end.a_end_ms, end.v_end_ms) >= t + 2000 && last(end) <= t + 4000 &&
    stage.origin_ms <= first(rows[0]) && p.range.start_ms <= first(rows[0]) && p.range.end_ms >= last(end));
  rows.forEach((r, i) => {
    requireStage(r.n > 0 && (i === 0 || follows(r, rows[i - 1])) && r.a_start_ms < r.a_end_ms &&
      r.video_pts_ms[0] === r.v_start_ms && playable(r));
  });
  const ttl = p.expires_node_ms - snapshot.node_ms;
  requireStage(ttl > 0 && ttl <= 1000);
  // Subtract the full round trip rather than extending read authority by network latency.
  return { plan: { ...p, stage }, until: sent + ttl, targetAt: sent - (snapshot.node_ms - snapshot.edge_arrival_ms) };
}

function waitFor(target: EventTarget, success: string, signal: AbortSignal, run: () => void) {
  return new Promise<void>((resolve, reject) => {
    const failed = () => reject(new Error("Stage media operation failed"));
    target.addEventListener(success, () => resolve(), { once: true, signal });
    target.addEventListener("error", failed, { once: true, signal });
    target.addEventListener("abort", failed, { once: true, signal });
    run();
  });
}

/** One generation owns its element, decode origin, read grants and submitted-sample ledger. */
class Decoder {
  private readonly life = new AbortController();
  private readonly media: ReturnType<StageIO["create"]>;
  private buffers!: Record<Track, SourceBuffer>;
  private readonly grants: Grant[] = [];
  private readonly pairs: Pair[] = [];
  private readonly pending = new Uint8Array(pendingLimit);
  private readonly origin: number;
  private nextSeq: string;
  private primed = false;
  private filling = true;
  private busy = false;
  private frame?: number;
  private advanceTimer?: Cancel;
  private lastAdvance = 0;
  private startTimer?: Cancel;
  private ownSeek = false;
  private aligned = false;
  private startAt = 0;
  private visible = false;
  private steadySince = 0;
  private steadyNeeded = 0;
  private gapLimit = startGapMs;
  private established = false;
  /** Playback was established at least once, so a later failure is not a failed start. */
  started = false;
  private lastRateChange = -Infinity;
  private rateBoundaryPending = false;
  private lastSample = -1;
  private lastOrdinal = 0n;
  private wallOffset?: number;
  private gesture = false;
  private resuming = false;
  private resident = 0;
  presented: Presented | null = null;
  readonly events: TraceEvent[] = [];

  constructor(private io: StageIO, private target: Target, initial: Grant,
    private clock: () => Awaited<ReturnType<typeof measureClock>>,
    private show: (status: StageStatus) => void, private fail: () => void) {
    const { stage } = initial.plan;
    this.origin = stage.origin_ms;
    this.nextSeq = initial.plan.first_seq;
    requireStage(stage.rows[0].n === 1 && this.origin === first(stage.rows[0]));
    const mime = { v: `video/mp4; codecs="${stage.video_codec}"`, a: `audio/mp4; codecs="${stage.audio_codec}"` };
    if (!/^avc1\.[\da-f]{6}$/i.test(stage.video_codec) || stage.audio_codec !== "mp4a.40.2" ||
      !io.supports(mime.v) || !io.supports(mime.a)) throw new StageEnded("unsupported");
    this.media = io.create();
    this.grants.push(initial);
    const { video, source, url } = this.media;
    const signal = this.life.signal;
    video.muted = true;
    for (const event of ["error", "ended"]) video.addEventListener(event, fail, { signal });
    // A player that was ready early reports the seek in play() only after playback has started.
    // Any other seek is unexpected, and so is running dry outside a seek.
    video.addEventListener("seeking", () => {
      if (this.ownSeek) this.ownSeek = false;
      else if (this.primed) fail();
    }, { signal });
    video.addEventListener("waiting", () => { if (this.primed && !video.seeking && !this.ownSeek) fail(); }, { signal });
    source.addEventListener("sourceclose", fail, { signal });
    this.run(async () => {
      requireStage(typeof video.requestVideoFrameCallback === "function");
      await bounded(io, signal, 1000, s => waitFor(source, "sourceopen", s, () => { video.src = url; }));
      this.check();
      this.buffers = { v: source.addSourceBuffer(mime.v), a: source.addSourceBuffer(mime.a) };
      for (const track of tracks) {
        const buffer = this.buffers[track];
        buffer.mode = "segments";
        buffer.timestampOffset = 0;
        const grant = this.latest();
        const init = await this.get(grant, track, null, pendingLimit - this.resident);
        await this.update(grant, buffer, () => buffer.appendBuffer(init));
        this.resident += init.length;
      }
      await this.fill();
    });
  }

  private run(work: () => Promise<void>) {
    if (this.busy) return;
    this.busy = true;
    void work().catch(() => { if (!this.life.signal.aborted) this.fail(); }).finally(() => { this.busy = false; });
  }
  private latest() { return this.grants[this.grants.length - 1]; }
  private check(grant = this.latest()) {
    requireStage(!this.life.signal.aborted && this.grants.includes(grant) && this.io.now() < grant.until);
  }
  renew(grant: Grant) {
    const before = this.latest().plan, after = grant.plan;
    const x = before.range.axis.fence, y = after.range.axis.fence;
    requireStage(after.stage.origin_ms === this.origin && before.stage.audio_codec === after.stage.audio_codec &&
      before.stage.video_codec === after.stage.video_codec && before.pair_sha256 === after.pair_sha256 &&
      before.avc_sha256 === after.avc_sha256 && before.aac_sha256 === after.aac_sha256 &&
      x.source_id === y.source_id && x.ring_generation === y.ring_generation &&
      x.publisher_epoch === y.publisher_epoch && x.codec_epoch === y.codec_epoch &&
      BigInt(after.plan_id) > BigInt(before.plan_id) && after.planned_target_ms >= before.planned_target_ms);
    for (const row of after.stage.rows) {
      const old = before.stage.rows.find(r => r.seq === row.seq);
      if (old) requireStage(old.n === row.n && old.v_start_ms === row.v_start_ms && old.v_end_ms === row.v_end_ms &&
        old.a_start_ms === row.a_start_ms && old.a_end_ms === row.a_end_ms &&
        old.video_pts_ms.length === row.video_pts_ms.length && old.video_pts_ms.every((pts, i) => row.video_pts_ms[i] === pts));
    }
    this.grants.push(grant);
    if (this.grants.length > 2) this.grants.shift();
    this.check();
    this.run(() => this.fill());
  }
  private async get(grant: Grant, track: Track, seq: string | null, limit: number) {
    this.check(grant);
    requireStage(limit > 0);
    const data = await boundedRequest(this.io, this.life.signal, 1000,
      s => stageBytes(this.io, s, this.target, grant.plan, track, seq, this.pending.subarray(pendingLimit - limit)));
    this.check(grant);
    return data;
  }
  private async update(grant: Grant, buffer: SourceBuffer, work: () => void) {
    this.check(grant);
    requireStage(!buffer.updating);
    await bounded(this.io, this.life.signal, 1000, s => waitFor(buffer, "updateend", s, work));
    this.check(grant);
    requireStage(!buffer.updating);
  }
  private trace(kind: TraceEvent["kind"], pair: Pair, track: Track, start: number) {
    const now = this.io.now();
    const clock = this.clock();
    requireStage(clock.qualified && this.events.length < 64);
    this.events.push({ kind, plan_id: pair.plan_id, seq: pair.row.seq, track, bytes: pair[track],
      at_node_ms: Math.round(now + clock.offset), duration_ms: Math.round(now - start) });
  }
  // While awaiting a gesture, keep the moving delayed point primed, not the
  // stale seek of the denied autoplay attempt. No frames are exposed or reported.
  private playhead() {
    return this.primed ? this.media.video.currentTime : (this.latest().plan.planned_target_ms - this.origin) / 1000;
  }
  private async shrink(grant: Grant) {
    if (!this.primed && !this.gesture) return false;
    const cutoff = this.origin + this.playhead() * 1000 - 3000;
    let keep = this.pairs.length - 1;
    while (keep > 0 && this.pairs[keep].row.v_start_ms > cutoff) keep--;
    if (keep <= 0) return false;
    const { row } = this.pairs[keep];
    for (const track of tracks) {
      const buffer = this.buffers[track];
      const stop = (row[`${track}_start_ms`] - this.origin) / 1000;
      const start = this.io.now(), prior = buffer.buffered.start(0);
      await this.update(grant, buffer, () => buffer.remove(0, stop));
      const ranges = buffer.buffered;
      requireStage(ranges.length === 1 && ranges.start(0) > prior && Math.abs(ranges.start(0) - stop) <= 0.002 &&
        ranges.end(0) > this.playhead());
      for (let i = 0; i < keep; i++) this.trace("removed", this.pairs[i], track, start);
    }
    for (const old of this.pairs.splice(0, keep)) this.resident -= old.v + old.a;
    return true;
  }
  private async append(grant: Grant, row: StageRow) {
    const pair = { row, plan_id: grant.plan.plan_id, v: 0, a: 0 };
    const fits = () => this.pairs.length < 12 && last(row) - first(this.pairs[0]?.row ?? row) <= 12000;
    if (!fits()) requireStage(await this.shrink(grant) && fits());
    let track: Track = "v", started = this.io.now();
    try {
      const parts = {} as Record<Track, Awaited<ReturnType<typeof stageBytes>>>;
      for (track of tracks) {
        started = this.io.now();
        parts[track] = await this.get(grant, track, row.seq, pendingLimit - pair.v);
        pair[track] = parts[track].length;
        this.trace("fetched", pair, track, started);
      }
      const bytes = pair.v + pair.a;
      if (this.resident + bytes > residentLimit) requireStage(await this.shrink(grant));
      requireStage(this.resident + bytes <= residentLimit);
      for (track of tracks) {
        started = this.io.now();
        const buffer = this.buffers[track];
        const prior = buffer.buffered.length ? buffer.buffered.end(0) : -Infinity;
        const write = () => this.update(grant, buffer, () => buffer.appendBuffer(parts[track]));
        try { await write(); } catch (error) {
          if (!(error instanceof DOMException && error.name === "QuotaExceededError") || !await this.shrink(grant)) throw error;
          await write();
        }
        const ranges = buffer.buffered;
        requireStage(ranges.length === 1 && ranges.end(0) > prior &&
          ranges.start(0) <= (row[`${track}_start_ms`] - this.origin) / 1000 + 0.002 &&
          Math.abs(ranges.end(0) - (row[`${track}_end_ms`] - this.origin) / 1000) <= 0.002);
        this.trace("appended", pair, track, started);
      }
      this.pairs.push(pair);
      this.resident += bytes;
    } catch (error) {
      if (!this.life.signal.aborted) this.trace("failed", pair, track, started);
      throw error;
    }
  }
  private ahead(time: number) {
    return Math.min(...[this.media.video, this.buffers.v, this.buffers.a].map(({ buffered: r }) => {
      requireStage(r.length === 1 && r.start(0) <= time && time < r.end(0));
      return r.end(0) - time;
    }));
  }
  private async fill() {
    this.check();
    if ((this.primed || this.gesture) && this.ahead(this.playhead()) < 2) this.filling = true;
    while (this.filling) {
      const prior = this.pairs[this.pairs.length - 1]?.row;
      // A renewal can roll past the first decode row while init is still pending.
      // Prefer fresh authority, but never move the decoder cursor to match it.
      const latest = this.latest();
      const grant = BigInt(this.nextSeq) < BigInt(latest.plan.first_seq) ? this.grants[0] : latest;
      const next = grant.plan.stage.rows.find(row => row.seq === this.nextSeq);
      if (!next) {
        requireStage(prior && prior.seq === this.latest().plan.last_seq);
        this.filling = false;
        break;
      }
      this.check(grant);
      requireStage(!prior || follows(next, prior));
      await this.append(grant, next);
      this.nextSeq = String(BigInt(next.seq) + 1n);
      if ((this.primed || this.gesture) && this.ahead(this.playhead()) >= 4) this.filling = false;
    }
    await this.shrink(this.latest());
    if (!this.primed && !this.gesture) await this.play();
  }
  private expectedTargetMs(now: number) {
    const grant = this.latest();
    return grant.plan.planned_target_ms + Math.max(0, now - grant.targetAt);
  }
  private startupTarget(minAhead: number, leadMs = 0) {
    const grant = this.latest();
    const base = grant.plan.planned_target_ms;
    const wanted = this.expectedTargetMs(this.io.now()) + leadMs;
    if (wanted <= base) return (base - this.origin) / 1000;
    const end = Math.min(...[this.media.video, this.buffers.v, this.buffers.a].map(({ buffered: r }) => {
      requireStage(r.length === 1);
      return r.end(0);
    }));
    const cap = Math.min(wanted, this.origin + (end - minAhead) * 1000);
    let best = base;
    for (const pair of this.pairs) for (const pts of pair.row.video_pts_ms) {
      if (pts >= base && pts <= cap && pts > best) best = pts;
    }
    return (best - this.origin) / 1000;
  }
  private async play() {
    this.check();
    const { video } = this.media;
    const target = this.startupTarget(this.gesture ? 0.001 : 2);
    // During refill, consume a gesture if the delayed point is still playable.
    const ahead = this.ahead(target);
    requireStage(this.gesture ? ahead > 0 : ahead >= 2);
    this.ownSeek = true;
    this.startAt = this.origin + target * 1000;
    video.currentTime = target;
    video.muted = false;
    this.startTimer = this.io.timer(startLimitMs, this.fail);
    try {
      await bounded(this.io, this.life.signal, startGapMs, () => video.play());
    } catch (error) {
      this.startTimer();
      if (this.gesture || !(error instanceof DOMException && error.name === "NotAllowedError")) throw error;
      video.muted = true;
      this.gesture = true;
      this.show("gesture");
      return;
    }
    this.check();
    this.primed = true;
    this.watchAdvance();
    this.frame = video.requestVideoFrameCallback(this.onFrame);
  }
  resume() {
    if (!this.gesture || this.primed || this.resuming || this.life.signal.aborted) return;
    this.resuming = true;
    // Consume user activation synchronously, independently of the MSE writer.
    void this.play().catch(() => { if (!this.life.signal.aborted) this.fail(); });
  }
  private watchAdvance() {
    this.advanceTimer?.();
    this.lastAdvance = this.io.now();
    this.advanceTimer = this.io.timer(freezeMs, this.gap);
  }
  // No new frame for freezeMs. The picture is always hidden now. The player is replaced now too,
  // unless it is still starting or its last frame came just before or after a speed correction.
  private gap = () => {
    if (this.visible) pageEvent("freeze", true);
    this.advanceTimer?.();
    if (this.established) {
      if (this.lastAdvance >= this.lastRateChange + freezeMs) return this.fail();
      this.gapLimit = flushGapMs;
      this.established = false;
      this.startTimer = this.io.timer(startLimitMs, this.fail);
    }
    this.steadyNeeded = steadyMs;
    if (this.visible) {
      this.visible = false;
      this.show("warming");
    }
    this.advanceTimer = this.io.timer(this.gapLimit - freezeMs, this.fail);
  };
  private advanced(now: number) {
    if (this.established) return this.show("playing");
    if (this.lastSample < 0 || now - this.lastAdvance >= freezeMs) this.steadySince = now;
    const steady = now - this.steadySince;
    if (this.visible && steady >= steadyMs) {
      this.established = this.started = true;
      this.startTimer?.();
    } else if (!this.visible && this.lastSample >= 0 && steady >= this.steadyNeeded) {
      // Showing the video is slow the first time too, so steady playback is measured again from here.
      this.visible = true;
      this.steadySince = now;
    }
    if (this.visible) this.show("playing");
  }
  /** True once if the time of day jumped ahead of the clock that times playback. After a sleep the
   * player would go on with video from before it. A changed clock only costs one new player. */
  private jumped() {
    if (!this.io.wall) return false;
    const offset = this.io.wall() - this.io.now(), before = this.wallOffset;
    this.wallOffset = offset;
    return before !== undefined && offset - before > 1000;
  }
  private onFrame: VideoFrameRequestCallback = (_, meta) => {
    if (this.life.signal.aborted) return;
    try {
      requireStage(!this.jumped());
      this.check();
      // A busy page can deliver a late frame before the timer that should have caught the gap.
      if (this.established && this.io.now() - this.lastAdvance >= freezeMs) this.gap();
      if (this.life.signal.aborted) return;
      requireStage(this.io.now() - this.lastAdvance < this.gapLimit);
      const absolute = this.origin + 1000 * meta.mediaTime;
      if (this.lastSample < 0 && absolute < this.startAt - 35) {
        // A player that was ready early can still report a frame from before the seek in play().
        // It is neither evidence nor progress, so no deadline moves.
        this.frame = this.media.video.requestVideoFrameCallback(this.onFrame);
        return;
      }
      this.ownSeek = false;
      let found: { pair: Pair; sample: number } | undefined;
      for (const pair of this.pairs) for (const sample of pair.row.video_pts_ms) {
        if (Math.abs(absolute - sample) <= 2) { requireStage(!found); found = { pair, sample }; }
      }
      const ordinal = BigInt(meta.presentedFrames);
      requireStage(ordinal > this.lastOrdinal && Number.isFinite(meta.presentationTime));
      if (!found) {
        // WebKitGTK can report the rate-change boundary between two frame PTS.
        // Drop one such callback near the last frame, never round it into evidence
        // or extend the deadline for real progress.
        const now = this.io.now();
        const forwardLimit = Math.max(35, Math.ceil((now - this.lastAdvance) * 1.1) + 5);
        requireStage(this.rateBoundaryPending &&
          now - this.lastRateChange < (this.established ? freezeMs : flushGapMs) &&
          this.lastSample >= 0 &&
          absolute >= this.lastSample - 35 && absolute <= this.lastSample + forwardLimit &&
          Math.abs(this.latest().plan.planned_target_ms - absolute) <= 2000 &&
          this.pairs.some(({ row }) => row.v_start_ms <= absolute && absolute < row.v_end_ms));
        this.rateBoundaryPending = false;
        this.lastOrdinal = ordinal;
        this.frame = this.media.video.requestVideoFrameCallback(this.onFrame);
        return;
      }
      const { pair, sample } = found;
      requireStage(sample >= this.lastSample && Math.abs(this.latest().plan.planned_target_ms - sample) <= 2000);
      if (!this.visible && this.lastSample < 0 && !this.aligned) {
        this.aligned = true;
        const lag = this.expectedTargetMs(this.io.now()) - sample;
        if (lag > 80) {
          const lead = Math.min(120, Math.round(lag * 0.75));
          const next = this.startupTarget(2, lead);
          const nextMs = this.origin + next * 1000;
          if (nextMs > sample + 50 && this.ahead(next) >= 2) {
            this.ownSeek = true;
            this.startAt = nextMs;
            this.media.video.currentTime = next;
            this.lastOrdinal = ordinal;
            this.frame = this.media.video.requestVideoFrameCallback(this.onFrame);
            return;
          }
        }
      }
      if (sample > this.lastSample) {
        const clock = this.clock();
        this.presented = clock.qualified ? { plan_id: pair.plan_id, seq: pair.row.seq, sample_ms: sample,
          ordinal: String(ordinal), submitted_node_ms: Math.round(meta.presentationTime + clock.offset) } : null;
        this.advanced(this.io.now());
        this.lastSample = sample;
        this.watchAdvance();
      }
      this.lastOrdinal = ordinal;
      this.frame = this.media.video.requestVideoFrameCallback(this.onFrame);
    } catch { this.fail(); }
  };
  correct(drift: number | null) {
    if (drift === null) return;
    const correction = computeDriftCorrection(drift);
    requireStage(correction.mode !== "hard_relock");
    if (!this.established) return; // A rate change flushes the pipeline that is still warming up.
    // WebKitGTK flushes the pipeline on rate changes. Hold an active correction until drift
    // reaches zero instead of stepping down or stopping on the 150 ms edge, ignore jitter and
    // space small nudges apart, and restore normal speed or make a large correction now.
    const { video } = this.media;
    const current = video.playbackRate;
    const now = this.io.now();
    if (now - this.lastAdvance > correctableMs) return;
    const target = correction.rate;
    const sameDir = (current > 1 && drift > 0) || (current < 1 && drift < 0);
    if (sameDir && ((current > 1 && target <= current) || (current < 1 && target >= current))) return;
    const delta = Math.abs(target - current);
    if (delta === 0) return;
    if (target !== 1) {
      if (sameDir) {
        if (delta < 0.01 || (delta < 0.02 && now - this.lastRateChange < 5000)) return;
      } else if (delta < 0.005 || (delta < 0.02 && now - this.lastRateChange < 1000)) {
        return;
      }
    }
    this.lastRateChange = now;
    this.rateBoundaryPending = true;
    video.playbackRate = target;
  }
  playingEvidence() {
    const grant = this.latest();
    if (!this.primed || this.busy || this.media.video.paused || this.lastSample < 0 || this.io.now() >= grant.until) return;
    return { axis: grant.plan.range.axis, wallMs: grant.plan.planned_target_ms, presentedMs: this.lastSample };
  }
  usage() { return { pairs: this.pairs.length, bytes: this.resident, plans: this.grants.length,
    span: this.pairs.length ? last(this.pairs[this.pairs.length - 1].row) - first(this.pairs[0].row) : 0 }; }
  close(linger = false) {
    this.life.abort();
    this.advanceTimer?.();
    this.startTimer?.();
    const { video, source, release } = this.media;
    video.muted = true;
    video.pause();
    if (this.frame !== undefined) video.cancelVideoFrameCallback(this.frame);
    const empty = () => {
      for (const buffer of Array.from(source.sourceBuffers)) {
        try { if (buffer.updating) buffer.abort(); source.removeSourceBuffer(buffer); } catch { /* Already detached. */ }
      }
      video.removeAttribute("src");
      video.load();
      release();
    };
    if (linger) this.io.timer(LINGER_MS, empty); else empty();
    this.pairs.length = this.grants.length = this.events.length = 0;
    this.presented = null;
  }
}

/** What stopping a reader proved: the idle target it left behind, that someone else owns the
 * display, or nothing yet. */
export type Released = { idle: Target } | "lost" | "unknown";
function idleAfter(target: Target): Target {
  return { ...target, reader: null, revision: String(BigInt(target.revision) + 1n) };
}
export async function releaseReader(port: DelayPort, target: Target): Promise<Released> {
  try {
    const reply = await port.step({ op: "stop", target });
    if (reply.kind === "stopped" && sameTarget(reply.target, idleAfter(target))) return { idle: Object.freeze({ ...reply.target }) };
    return reply.kind === "stopped" || lostDisplay(reply) ? "lost" : "unknown";
  } catch { return "unknown"; }
}

/** The mount owns only the CAS results of its own starts. Polls never confer ownership. */
export function createStage(port: DelayPort, expected: Target, delay_ms: StageDelay, io: StageIO,
  show: StageReporter, anchor: Anchor = "buffered", playNowAt?: number, from?: GoOn) {
  return stageController(port, expected, playNowAt ?? delay_ms, io, show, anchor, undefined, delay_ms, from);
}

type Clock = Awaited<ReturnType<typeof measureClock>>;
type Snapshot = Extract<Reply, { kind: "snapshot" }>;
type Boot = { clock: Clock } & ({ snapshot: Snapshot; sent: number } | { released: Promise<Released> });
export function createStageFromReplay(port: DelayPort, snapshot: Snapshot, delay_ms: number, io: StageIO,
  show: StageReporter, clock: Clock, sent: number) {
  requireStage(clock.qualified && snapshot.target.reader !== null && snapshot.configured_delay_ms === delay_ms);
  return stageController(port, snapshot.target, delay_ms, io, show, snapshot.anchor_seq != null ? "held" : "buffered", { snapshot, clock, sent }, delay_ms,
    // It played before Look-Back, so even a first player that fails goes on from the same moment.
    snapshot.anchor_seq != null && snapshot.anchor_axis ? { axis: snapshot.anchor_axis, seq: snapshot.anchor_seq, play: true } : undefined);
}
/** Live Delay again after a switch to or from Look-Back failed. It begins with a wait, without a reader. */
export function createStageAfterFailure(port: DelayPort, from: Target, released: Promise<Released>, delay_ms: number,
  io: StageIO, show: StageReporter, clock: Clock, anchor: Anchor, ceiling: StageDelay, moment?: Moment) {
  return stageController(port, from, delay_ms, io, show, anchor, { released, clock }, ceiling, moment);
}
function stageController(port: DelayPort, expected: Target, delay_ms: number, io: StageIO,
  show: StageReporter, anchor: Anchor, boot?: Boot, ceilingOverride?: StageDelay, from?: GoOn) {
  const life = new AbortController();
  let owned: Target | undefined, decoder: Decoder | undefined, busy = false, restart = true;
  let clock: Clock | undefined, nextClock = -Infinity;
  let cancelLease: Cancel | undefined, stopping: Promise<boolean> | undefined;
  let retryAfter = 0, signalLost = false;
  let playRequested = false;
  /** A person pressed Play, and the press is not fulfilled yet. */
  let asked = false;
  let ceiling: StageDelay = ceilingOverride ?? delay_ms;
  /** Where the next start goes on, if that video is still there. */
  let moment = from;
  // An early Play chose a shorter delay than the ceiling. A held restart has to reach it again.
  let chosen = anchor === "held" && delay_ms < ceiling ? delay_ms : undefined;
  let cancelAim: Cancel | undefined;
  let createdDecoder = false, playing = false, formatRejected = false;
  const rebuilds: number[] = [];
  /** The idle target the next start replaces. Only an exact match proves that nobody else took over. */
  let base = expected;
  /** Changes with every wait, so late replies from before it cannot touch the player after it. */
  let turn = 0;
  let starting: Promise<Target | undefined> | undefined;
  // The reader is given back for the whole wait. No start may begin before that is settled.
  let waiting = false, settled = true, pacedStart = false, waits = 0;
  let released: Promise<Released> | undefined;
  /** A reader whose stop got no clear answer. It is stopped again before the next start. */
  let unsure: Target | undefined;
  let handingOff = false, acquiredOnce = false, everPlayed = false;
  let playingSince: number | undefined, invalidSince: number | undefined;
  function rebuildLimit(now: number) {
    while (rebuilds.length && rebuilds[0] <= now - 60000) rebuilds.shift();
    return rebuilds.length >= 2;
  }
  function trackPlaying(on: boolean) {
    playing = on;
    if (on) { playingSince ??= io.now(); return; }
    if (playingSince !== undefined && io.now() - playingSince >= healthyMs) waits = 0;
    playingSince = undefined;
  }
  function shield(linger = false) {
    trackPlaying(false);
    cancelLease?.();
    cancelAim?.();
    const old = decoder;
    decoder = undefined;
    if (old?.started) everPlayed = true;
    old?.close(linger);
  }
  const waitDetail = () => formatRejected ? videoFormatRejected : everPlayed ? pictureLost : createdDecoder ? startFailed : undefined;
  // Keep the scoped reader, but discard all media from the previous connection.
  function setSignalLost(lost: boolean) {
    if (life.signal.aborted || lost === signalLost) return;
    signalLost = lost;
    if (lost) {
      restart = true;
      shield();
      show("warming");
    } else if (waiting) show("warming", waitDetail());
  }
  function stop(status: StageStatus = "stopped", detail?: string) {
    if (stopping) return stopping;
    life.abort();
    show(status, detail);
    shield();
    const reader = owned ?? unsure;
    // A wait has already given the reader back. Ask again only if that got no clear answer.
    const result = released ? released.then(r => r === "unknown" && unsure ? releaseReader(port, unsure) : r)
      : reader ? releaseReader(port, reader) : Promise.resolve<Released>("unknown");
    return stopping = result.then(r => typeof r === "object");
  }
  const formatDetail = () => formatRejected ? videoFormatRejected : undefined;
  async function giveBack(target: Target) {
    const result = await releaseReader(port, target);
    if (result === "unknown") unsure = target;
    return result;
  }
  /** Give up this player and its reader for a while, then start again at the delayed moment. */
  function wait(already?: Promise<Released>) {
    if (life.signal.aborted) return;
    turn++;
    shield();
    const reader = owned, start = starting;
    owned = starting = undefined;
    pageEvent(formatRejected ? "format_rejected" : everPlayed ? "picture_lost" : "start_failed", true);
    waiting = restart = true;
    pacedStart = playRequested = settled = false;
    nextClock = -Infinity;
    retryAfter = io.now() + retryWaits[Math.min(waits++, retryWaits.length - 1)];
    const kept = () => reader ? giveBack(reader) : Promise.resolve<Released>({ idle: base });
    // A start that has not answered may still win. Only its answer tells which reader to give back.
    released = already ?? (start ? start.then(won => won ? giveBack(won) : kept(), kept) : kept());
    void released.then(result => {
      if (life.signal.aborted) return;
      if (result === "lost") return void stop("stopped", startRejection.stale_view);
      if (result === "unknown") unsure ??= expected;
      else base = result.idle;
      settled = true;
    });
    show("warming", waitDetail());
  }
  function relock() {
    if (life.signal.aborted || waiting) return;
    const now = io.now();
    // During a switch to Look-Back the reader is not ours to give back. The next tick decides.
    if (decoder && !handingOff && rebuildLimit(now)) return wait();
    if (!decoder) {
      // Throttle metadata-only replacements independently of decoder rebuilds.
      retryAfter = now + 250;
    }
    restart = true;
    show("warming", formatDetail());
    if (owned && decoder?.events.length) {
      void port.step({ op: "feedback", target: owned, presented: null, events: decoder.events.splice(0) }).catch(() => {});
    }
    shield();
  }
  async function start() {
    const target = owned ?? base, own = turn, goesOn = moment;
    delay_ms = ceiling;
    playRequested = false;
    const answer = port.step({ op: "start", target, mode: "stage", delay_ms,
      ...(anchor === "held" ? { anchor } : {}), ...(goesOn ? { from: { axis: goesOn.axis, seq: goesOn.seq, play: goesOn.play } } : {}) }).then(reply => {
      if (reply.kind === "rejected") return { reply };
      requireStage(reply.kind === "snapshot" && reply.target.reader !== null && reply.target.reader !== target.reader &&
        sameTarget(reply.target, { ...target, reader: reply.target.reader, revision: String(BigInt(target.revision) + 1n) }));
      return { reply, acquired: Object.freeze({ ...reply.target }) };
    });
    starting = answer.then(({ acquired }) => acquired);
    starting.catch(() => {});
    let result: Awaited<typeof answer>;
    try { result = await answer; } finally { if (turn === own) starting = undefined; }
    const { reply, acquired } = result;
    if (turn !== own) return reply; // The wait that began meanwhile gives this reader back.
    if (life.signal.aborted) {
      // A timed-out CAS may still have won before stop reached the old reader.
      if (acquired) await releaseReader(port, acquired);
    } else if (acquired) {
      owned = acquired;
      acquiredOnce = true;
      restart = signalLost;
    } else if (reply.kind === "rejected") {
      if (goesOn && reply.reason === "stale_plan") {
        moment = undefined; // Another run of the camera, or too late. A new moment begins.
        goesOn.gone?.();
        return reply;
      }
      if (acquiredOnce && (reply.reason === "busy" || reply.reason === "unavailable")) throw new Error("Stage is busy");
      void stop("stopped", startRejection[reply.reason]);
    }
    return reply;
  }
  async function feedback(current: Decoder) {
    const { presented } = current;
    current.presented = null;
    const result = await port.step({ op: "feedback", target: owned!, events: current.events.splice(0), presented });
    if (decoder !== current) return;
    if (result.kind === "rejected" && result.reason === "stale_plan") return relock();
    requireOwner(result, owned!);
    requireStage(result.kind === "accepted");
    if (result.drift_ms !== null && Math.abs(result.drift_ms) > 2000) { pageEvent("drift", true); relock(); }
    else current.correct(result.drift_ms);
  }
  async function step(own: number) {
    const current = () => !life.signal.aborted && turn === own;
    if (!clock) {
      requireStage(expected.reader === null && validDelay(ceiling));
      await probePlatform(io, life.signal);
      warmMediaSource(io.supports);
    }
    if (io.now() >= nextClock) {
      nextClock = io.now() + 10000;
      const measured = await bounded(io, life.signal, 1000, () => measureClock(port, io.now));
      if (!current()) return;
      if (!measured.qualified) {
        requireStage(!clock); // A clock that was good before is only slow now.
        void stop("unsupported", formatDetail());
        return;
      }
      clock = measured;
    }
    if (unsure) {
      const again = await releaseReader(port, unsure);
      if (!current()) return;
      requireStage(again !== "unknown");
      // If the first stop worked after all, the start below matches the target it left, and only that one.
      base = again === "lost" ? idleAfter(unsure) : again.idle;
      unsure = undefined;
    }
    if (decoder) await feedback(decoder);
    if (!current() || signalLost) return;
    const sent = io.now();
    const play = playRequested && !restart && !decoder;
    playRequested = false;
    const reply = restart ? await bounded(io, life.signal, 1000, start) :
      await port.step({ op: play ? "play" : "query", target: owned! });
    if (!current() || restart) return;
    if (play && reply.kind === "rejected" && ["invalid_delay", "invalid_mode", "busy", "stale_plan"].includes(reply.reason)) {
      // Refused for a moment only, so the press is tried again. The other reasons need a new press.
      playRequested = reply.reason === "busy" || reply.reason === "stale_plan";
      // It plays already, with the delay that was set at the start. A press that came too early waits for its time.
      if (asked && reply.reason === "invalid_mode") { asked = false; chosen = undefined; }
      return;
    }
    if (play && reply.kind === "snapshot" && reply.anchor_seq != null) {
      requireStage(reply.configured_delay_ms >= MIN_PLAY_MS && reply.configured_delay_ms <= ceiling);
      settle(reply.configured_delay_ms);
    }
    accept(reply, sent);
  }
  /** From here on the delay is what it is. Every later start of the reader or the player gets the same one. */
  function settle(ms: number) {
    delay_ms = ceiling = ms;
    chosen = undefined;
    asked = false;
  }
  function accept(reply: Reply, sent: number) {
    // Another poll was still running. If this goes on, the read lease ends playback.
    if (reply.kind === "rejected" && reply.reason === "busy") return;
    requireOwner(reply, owned!);
    requireStage(reply.kind === "snapshot" && reply.mode === "stage" && io.now() - sent < 1000);
    if (reply.configured_delay_ms !== delay_ms) {
      // At a high bitrate the buffer holds less, and then a held moment plays by itself earlier.
      requireStage(!decoder && reply.anchor_seq != null &&
        reply.configured_delay_ms >= MIN_PLAY_MS && reply.configured_delay_ms < delay_ms);
      settle(reply.configured_delay_ms);
    }
    // One bad interval can still roll out of the buffer, so invalid media keeps
    // retrying. Name the cause only before first playback, when it is most likely
    // the source settings rather than a passing glitch. A limit always means the settings.
    const newcomer = !createdDecoder && !boot;
    const fault = reply.state.kind === "discontinuity" ? reply.state.reason : undefined;
    if (fault === "invalid_media") invalidSince ??= io.now(); else invalidSince = undefined;
    const lasting = invalidSince !== undefined && io.now() - invalidSince >= lastingMs;
    const named = formatRejected;
    formatRejected = fault === "limit" || (fault === "invalid_media" && (newcomer || lasting));
    // Usable video is arriving again. Show how the delay fills instead of the old complaint.
    if (named && !fault) show("warming");
    if (reply.state.kind !== "ready") {
      // After playback has worked, keep trying: nobody may be near the screen to start it again.
      if (fault === "limit" && newcomer) void stop("unsupported", formatDetail());
      else if (formatRejected && !newcomer) wait();
      else if (decoder || reply.state.kind === "discontinuity") relock();
      else if (chosen !== undefined && reply.state.kind === "warming") {
        cancelAim?.();
        cancelAim = io.timer(Math.max(0, chosen - reply.state.buffered_ms), requestPlay);
      }
      return;
    }
    let grant: Grant;
    try {
      grant = validatePlan(reply, sent);
      requireStage(grant.until > io.now());
      decoder?.renew(grant);
    } catch { relock(); return; }
    cancelLease?.();
    cancelLease = io.timer(grant.until - io.now(), relock);
    if (!decoder) {
      const now = io.now();
      if (createdDecoder) {
        if (!pacedStart && rebuildLimit(now)) return wait();
        pageEvent("decoder_restart");
        rebuilds.push(now);
      }
      pacedStart = false;
      if (anchor === "held") {
        // From here on the delay is what it is. A new player goes on at the same distance, even if this one never shows a picture.
        settle(delay_ms);
        moment = reply.anchor_seq != null && reply.anchor_axis ? { axis: reply.anchor_axis, seq: reply.anchor_seq, play: true } : undefined;
      }
      const current: Decoder = new Decoder(io, owned!, grant, () => clock!, status => {
        trackPlaying(status === "playing");
        show(status);
      }, () => {
        if (decoder === current) relock();
      });
      createdDecoder = true;
      decoder = current;
    }
  }
  function failed(error: unknown) {
    if (error instanceof StageEnded) void stop(error.status, error.detail);
    else if (!clock) void stop("unsupported", formatDetail());
    else wait();
  }
  async function tick() {
    if (busy || signalLost || life.signal.aborted || !settled || io.now() < retryAfter) return;
    busy = true;
    handingOff = false;
    if (waiting) {
      waiting = false;
      pacedStart = true;
      released = undefined;
    }
    const own = turn;
    try {
      await bounded(io, life.signal, clock ? 1000 : 5000, () => step(own));
    } catch (error) { if (!life.signal.aborted && turn === own) failed(error); }
    finally { busy = false; }
  }
  function prepareHandoff() {
    if (!playing || !owned || busy || restart || signalLost || stopping || life.signal.aborted) return;
    const evidence = decoder?.playingEvidence();
    if (!evidence) return;
    const target = owned;
    handingOff = true;
    // Do not destroy the predecessor before the switch CAS succeeds.
    return { target, ...evidence, clock: clock!, commit(linger = false) {
      owned = undefined;
      life.abort();
      shield(linger);
    } };
  }
  function requestPlay() {
    if (anchor !== "held" || !owned || decoder || restart || stopping) return;
    playRequested = true;
    void tick();
  }
  /** A press is never lost. Before there is enough video, it plays as soon as there is. */
  function playNow() {
    if (anchor !== "held" || stopping || decoder) return;
    asked = true;
    chosen = MIN_PLAY_MS;
    requestPlay();
  }
  if (boot) {
    clock = boot.clock;
    acquiredOnce = true;
    if ("released" in boot) {
      everPlayed = createdDecoder = true;
      wait(boot.released);
    } else {
      owned = Object.freeze({ ...expected });
      restart = false;
      nextClock = io.now() + 10000;
      try { accept(boot.snapshot, boot.sent); } catch (error) { failed(error); }
    }
  }
  return { tick, playNow, stop, setSignalLost, prepareHandoff, resume: () => decoder?.resume(), usage: () => decoder?.usage(),
    /** The held moment, once it plays. */
    moment: () => moment,
    /** The shorter delay a held start is working towards, if a person chose one. */
    aim: () => chosen };
}
