import { stageBytes, StageHttpError } from "../ipc/delayLoop";
import type { Plan, ReplayRate, StagePlan, StageRow, Target } from "../types/delayLoop";
import { bounded, LINGER_MS, type StageIO } from "./delayStage";

type ReplayPlan = Plan & { stage: StagePlan };
type Grant = { plan: ReplayPlan; wall: number; safeEnd: number; until: number };
type Track = "v" | "a";
const tracks = ["v", "a"] as const;
const MiB = 1024 * 1024;
/** How long to wait before asking a busy node again. */
const BUSY_MS = 50;
/** How long a speed change may disturb the player. */
const FLUSH_MS = 1000;
/** The player's buffers are not in the state they must be in. WebKit does this after a few quick seeks. */
class BrokenPlayer extends Error {}
function check(ok: unknown): asserts ok {
  if (!ok) throw new BrokenPlayer("Replay unavailable");
}

/** A seek invalidates GETs and callbacks immediately, but never interrupts an updateend
 * barrier. Only the writer touches the two buffers, even across successive scrubs. */
export function createLookBack(io: StageIO, target: Target, hooks: {
  silent(): boolean;
  /** `last` marks the final frame of a repeated part, which can be a long one. */
  presented(ms: number, last: boolean): void;
  shield(): void;
  jumping(): void;
  loopStalled(): void;
  /** `broken` means the video player itself reported an error, so the footage may be fine. */
  failed(broken: boolean): void;
  renew(): void;
}) {
  const media = io.create();
  const { video, source } = media;
  const life = new AbortController();
  let reads = new AbortController();
  let buffers: Record<Track, SourceBuffer> | undefined;
  let latest: Grant | undefined, queued: Grant | undefined;
  const grants: Grant[] = [];
  let waitingFor: number | undefined;
  let writing = false, reset = true, retry = false, paused = false, speed: ReplayRate = 1;
  let frame: number | undefined, watchdog: (() => void) | undefined;
  let origin = 0, lastSample = -1, seeking = false, looping = false, wanted = 0, loopUntil = 0, playToken = 0;
  let keepRange: { start_ms: number; end_ms: number } | undefined;
  // WebKitGTK empties its pipeline on every speed change. For a moment it can stay silent, or report a
  // time between two frames or just before the last one. Frames already on their way can come first.
  let flushUntil = -Infinity;
  const flushing = () => io.now() < flushUntil;
  const pairs: { row: StageRow; bytes: number }[] = [];
  const pending = new Uint8Array(5 * MiB);
  let resident = 0;
  video.muted = true;
  const failed = () => { if (!life.signal.aborted) hooks.failed(false); };
  video.addEventListener("error", () => { if (!life.signal.aborted) hooks.failed(true); }, { signal: life.signal });
  source.addEventListener("sourceclose", failed, { signal: life.signal });

  function barrier(target: EventTarget, event: string, start: () => void) {
    return new Promise<void>((resolve, reject) => {
      const wait = new AbortController();
      const finish = (ok: boolean) => {
        wait.abort(); cancel(); life.signal.removeEventListener("abort", bad);
        if (ok) resolve(); else reject(new Error("Playback interrupted"));
      };
      const bad = () => finish(false);
      const cancel = io.timer(1000, bad);
      target.addEventListener(event, () => finish(true), { signal: wait.signal });
      target.addEventListener("error", bad, { signal: wait.signal });
      target.addEventListener("abort", bad, { signal: wait.signal });
      life.signal.addEventListener("abort", bad, { once: true });
      try { start(); } catch { bad(); }
    });
  }
  // The final pair can run dry before another whole GOP clears the wall.
  // Keep one deadline across renewals; resume only after both tracks append.
  const nextSample = () => pairs.flatMap(p => p.row.video_pts_ms).find(ms => ms > lastSample);
  /** The player holds the rest of the repeated part, so it turns back before it needs newer video. */
  function turnsBack() {
    const tail = pairs[pairs.length - 1]?.row;
    return !!keepRange && !!tail && lastSample >= keepRange.start_ms && lastSample < keepRange.end_ms &&
      Math.min(tail.v_end_ms, tail.a_end_ms) >= keepRange.end_ms;
  }
  function waitAtWall() {
    if (waitingFor !== undefined) return true;
    if (turnsBack()) return false;
    const tail = pairs[pairs.length - 1]?.row;
    if (!latest || !tail || latest.safeEnd > latest.wall ||
      // The last frame before the wall can be a long one, if the sender skipped the next.
      (latest.safeEnd - lastSample > 100 && (nextSample() ?? Infinity) < latest.safeEnd) ||
      Math.min(tail.v_end_ms, tail.a_end_ms) < latest.safeEnd) return false;
    waitingFor = latest.safeEnd;
    playToken++; video.muted = true; video.pause();
    watchdog?.(); watchdog = io.timer(1500, failed);
    return true;
  }
  function watch() {
    watchdog?.();
    if (looping) {
      watchdog = io.timer(550, () => { if (!life.signal.aborted && looping) hooks.loopStalled(); });
      return;
    }
    // Three frames, or two after a frame that stays up longer because the sender skipped the next.
    const until = nextSample() ?? pairs[pairs.length - 1]?.row.v_end_ms ?? 0;
    const shown = Math.max(33, until - lastSample);
    const usual = Math.max(350, Math.ceil((shown + 72) / speed) + 150);
    watchdog = io.timer(seeking ? 1000 : Math.max(usual, flushUntil - io.now()), failed);
  }
  function scheduleFrame() {
    const session = reads.signal;
    frame = video.requestVideoFrameCallback((_, meta) => {
      if (session.aborted || life.signal.aborted) return;
      frame = undefined;
      const t = origin + meta.mediaTime * 1000;
      if (!latest || io.now() >= latest.until || !Number.isFinite(t) || t > latest.wall) return failed();
      // A callback for the initial placement or pre-loop frame may race the seek. Never reveal it.
      if (seeking && Math.abs(t - wanted) > 2) return scheduleFrame();
      if (looping && (t < wanted - 2 || t > loopUntil)) return scheduleFrame();
      const sample = pairs.flatMap(p => p.row.video_pts_ms).find(ms => Math.abs(ms - t) <= 2);
      // Not evidence and not progress, so the deadline does not move.
      if (flushing() && (sample === undefined || sample < lastSample)) return scheduleFrame();
      if (sample === undefined || sample > latest.wall || sample < lastSample) return failed();
      const initial = seeking;
      seeking = looping = false;
      if (sample > lastSample) {
        lastSample = sample;
        // A delayed callback after pause must not cancel the wall deadline.
        if (waitingFor === undefined) {
          watchdog?.();
          if (!paused && !waitAtWall()) watch();
        }
        if (waitingFor === undefined && !initial && !paused && !video.paused && speed === 1 && !hooks.silent()) video.muted = false;
        hooks.presented(sample, turnsBack() && (nextSample() ?? Infinity) >= keepRange!.end_ms);
      }
      if (session.aborted || life.signal.aborted || paused) return;
      if (frame === undefined) scheduleFrame();
      if ((initial || video.paused) && waitingFor === undefined) play();
    });
  }
  function play() {
    const token = ++playToken;
    void video.play().catch(() => { if (token === playToken) failed(); });
  }
  function transport(nextPaused: boolean, nextSpeed: ReplayRate) {
    const resume = paused && !nextPaused;
    paused = nextPaused; speed = nextSpeed;
    video.muted = true;
    try {
      if (video.playbackRate !== speed) flushUntil = io.now() + FLUSH_MS;
      video.playbackRate = speed;
      check(video.playbackRate === speed);
    } catch { return failed(); }
    if (paused) { waitingFor = undefined; playToken++; video.pause(); }
    if (reset || seeking || looping || lastSample < 0 || waitingFor !== undefined) return;
    watchdog?.();
    if (paused) {
      if (frame !== undefined) video.cancelVideoFrameCallback(frame);
      frame = undefined;
    } else {
      if (!waitAtWall()) {
        watch();
        if (resume) play();
      }
      if (frame === undefined) scheduleFrame();
    }
  }
  function interrupt() {
    reads.abort(); reads = new AbortController();
    queued = latest = undefined; grants.length = 0; waitingFor = undefined;
    reset = true; seeking = looping = false; loopUntil = 0; lastSample = -1; playToken++;
    watchdog?.(); video.muted = true; video.pause();
    if (frame !== undefined) video.cancelVideoFrameCallback(frame);
    frame = undefined;
    hooks.shield();
  }
  async function write(grant: Grant, signal: AbortSignal) {
    const { plan } = grant, { stage } = plan;
    function valid() { check(!signal.aborted && !life.signal.aborted && latest && io.now() < latest.until); }
    function covering(seq: string | null) {
      valid();
      for (let i = grants.length - 1; i >= 0; i--) {
        const g = grants[i];
        if (io.now() < g.until && (seq === null || g.plan.stage.rows.some(r => r.seq === seq))) return g;
      }
      throw new StageHttpError(410);
    }
    async function get(track: Track, seq: string | null, reservation: Uint8Array) {
      const deadline = covering(seq).until;
      return bounded(io, signal, Math.min(1000, deadline - io.now()), async s => {
        const fetch = () => stageBytes(io, s, target, covering(seq).plan, track, seq, reservation);
        for (;;) {
          try { return await fetch(); }
          catch (error) {
            // The node serves one piece at a time, and finishes the one that a seek has just dropped. On a busy
            // computer that takes a while, so ask again for as long as this grant lasts.
            if (!(error instanceof StageHttpError) || error.status !== 503 || io.now() + BUSY_MS >= deadline) throw error;
            await new Promise<void>(resolve => io.timer(BUSY_MS, resolve));
            if (s.aborted || io.now() >= deadline) throw error; // The player is fine, so do not make a new one.
          }
        }
      });
    }
    function update(buffer: SourceBuffer, work: () => void) {
      valid(); check(!buffer.updating);
      return barrier(buffer, "updateend", work);
    }
    valid();
    if (!buffers) {
      const v = `video/mp4; codecs="${stage.video_codec}"`, a = `audio/mp4; codecs="${stage.audio_codec}"`;
      check(/^avc1\.[\da-f]{6}$/i.test(stage.video_codec) && stage.audio_codec === "mp4a.40.2" && io.supports(v) && io.supports(a));
      await barrier(source, "sourceopen", () => { video.src = media.url; });
      check(!life.signal.aborted);
      buffers = { v: source.addSourceBuffer(v), a: source.addSourceBuffer(a) };
      for (const track of tracks) buffers[track].mode = "segments";
    }
    valid();
    if (reset) {
      for (const track of tracks) {
        const b = buffers[track];
        if (b.buffered.length) await update(b, () => b.remove(0, Infinity));
        check(!b.buffered.length);
      }
      origin = stage.origin_ms;
      pairs.length = resident = 0;
      for (const track of tracks) {
        valid();
        const init = await get(track, null, pending);
        const b = buffers[track];
        await update(b, () => b.appendBuffer(init));
        resident += init.byteLength;
      }
    }
    check(origin === stage.origin_ms);
    check(stage.rows[0]?.seq === plan.first_seq && stage.rows[1]?.seq === plan.target_seq);
    const maxPairs = keepRange ? 16 : 12;
    for (const row of stage.rows) {
      valid();
      const prev = pairs[pairs.length - 1]?.row;
      if (prev && BigInt(row.seq) <= BigInt(prev.seq)) continue;
      // One interval past the end of a repeated part is enough. Without it, a busy computer that misses
      // the last frame would run out of video before the repeat.
      if (keepRange && prev && prev.v_start_ms >= keepRange.end_ms && waitingFor === undefined && latest && latest.safeEnd > keepRange.end_ms) break;
      check(!prev || (prev.v_end_ms === row.v_start_ms && prev.a_end_ms === row.a_start_ms && BigInt(prev.seq) + 1n === BigInt(row.seq)));
      check(Math.min(row.v_start_ms, row.a_start_ms) >= origin && Math.max(row.v_end_ms, row.a_end_ms) <= plan.range.end_ms &&
        row.video_pts_ms[0] === row.v_start_ms && row.video_pts_ms.every((ms, i) => ms < (row.video_pts_ms[i + 1] ?? row.v_end_ms)));
      // Keep current and preroll. While repeating a chosen part, also keep its start and preroll within budget.
      while (pairs.length > 2 && pairs[2].row.v_start_ms <= lastSample &&
        (pairs.length >= maxPairs || resident + pending.length > 24 * MiB ||
          (pairs[1].row.v_start_ms < lastSample - 2000 && (!keepRange || pairs[2].row.v_start_ms <= keepRange.start_ms)))) {
        for (const track of tracks) {
          const b = buffers[track], end = (pairs[1].row[`${track}_start_ms`] - origin) / 1000;
          await update(b, () => b.remove(0, end));
        }
        resident -= pairs.shift()!.bytes;
      }
      if (pairs.length >= maxPairs) break;
      const v = await get("v", row.seq, pending);
      const a = await get("a", row.seq, pending.subarray(v.length));
      const bytes = v.length + a.length;
      if (resident + bytes > 24 * MiB) break;
      covering(row.seq);
      for (const track of tracks) {
        const b = buffers[track];
        await update(b, () => b.appendBuffer(track === "v" ? v : a));
        check(b.buffered.length === 1 && Math.abs(b.buffered.end(0) * 1000 + origin - row[`${track}_end_ms`]) <= 2);
      }
      valid();
      pairs.push({ row, bytes }); resident += bytes;
      if (waitingFor !== undefined && Math.min(row.v_end_ms, row.a_end_ms) > waitingFor) {
        waitingFor = undefined; watch(); play();
      }
      if (reset && row.seq === plan.target_seq) {
        reset = false; seeking = true;
        wanted = row.video_pts_ms.reduce((best, ms) => ms <= plan.planned_target_ms ? ms : best);
        const ranges = [video.buffered, buffers.v.buffered, buffers.a.buffered];
        check(ranges.every(r => r.length === 1) && wanted <= grant.wall && wanted >= origin);
        const start = Math.max(...ranges.map(r => r.start(0)));
        const end = Math.min(...ranges.map(r => r.end(0)));
        const at = (wanted - origin) / 1000;
        check(start <= at && at < end);
        // WebKitGTK can stall forever when seeking from the gap left by remove().
        // Land in the incoming pair first, then arm before the sample-accurate seek.
        video.currentTime = start < at ? start : (at + end) / 2;
        scheduleFrame(); watch();
        video.currentTime = at;
      }
    }
    retry = false;
  }
  async function pump() {
    if (writing) return;
    writing = true;
    try {
      while (queued && !life.signal.aborted) {
        const grant = queued, signal = reads.signal;
        queued = undefined;
        try { await write(grant, signal); }
        catch (error) {
          if (signal.aborted || life.signal.aborted) continue;
          if (!retry && error instanceof StageHttpError && error.status === 410) {
            retry = true; interrupt(); hooks.renew();
          } else return hooks.failed(error instanceof BrokenPlayer);
        }
      }
    } finally { writing = false; }
  }
  function renew(grant: Grant) {
    const prior = latest?.plan;
    if (grant.plan.range.end_ms > grant.wall || grant.until <= io.now() || (prior &&
      (prior.stage.origin_ms !== grant.plan.stage.origin_ms || prior.pair_sha256 !== grant.plan.pair_sha256 ||
        prior.stage.video_codec !== grant.plan.stage.video_codec || prior.stage.audio_codec !== grant.plan.stage.audio_codec))) return failed();
    grants.push(grant);
    while (grants.length > 4 || grants[0].until <= io.now()) grants.shift();
    latest = queued = grant;
    void pump();
  }
  function jump(targetMs: number): boolean {
    if (life.signal.aborted || writing || reset || seeking || looping || paused || waitingFor !== undefined ||
      !buffers || buffers.v.updating || buffers.a.updating || !latest || io.now() >= latest.until || targetMs > latest.wall) return false;
    const row = pairs.find(p => p.row.v_start_ms <= targetMs && targetMs < p.row.v_end_ms)?.row;
    if (!row) return false;
    const targetPts = row.video_pts_ms.reduce((best, ms) => ms <= targetMs ? ms : best);
    if (targetPts > latest.wall || targetPts < origin) return false;
    const ranges = [video.buffered, buffers.v.buffered, buffers.a.buffered];
    if (!ranges.every(r => r.length === 1)) return false;
    const start = Math.max(...ranges.map(r => r.start(0)));
    const end = Math.min(...ranges.map(r => r.end(0)));
    const at = (targetPts - origin) / 1000;
    if (!(start <= at && at < end)) return false;
    if (frame !== undefined) { video.cancelVideoFrameCallback(frame); frame = undefined; }
    looping = true;
    wanted = targetPts;
    loopUntil = lastSample >= 0 ? Math.min(lastSample - 1, targetPts + 250) : targetPts + 250;
    lastSample = -1;
    hooks.jumping();
    scheduleFrame();
    watch();
    video.currentTime = at;
    return true;
  }
  function close(linger = false) {
    if (life.signal.aborted) return;
    keepRange = undefined;
    life.abort(); interrupt();
    const empty = () => {
      for (const b of Array.from(source.sourceBuffers)) {
        try { if (b.updating) b.abort(); source.removeSourceBuffer(b); } catch { /* detached */ }
      }
      video.removeAttribute("src"); video.load(); media.release();
    };
    if (linger) io.timer(LINGER_MS, empty); else empty();
  }
  return { renew, close, transport, jump, keep(range?: { start_ms: number; end_ms: number }) { keepRange = range; }, seek() { retry = false; interrupt(); } };
}
