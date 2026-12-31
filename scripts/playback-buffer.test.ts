import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import {
  PlaybackBuffer, containsTime, itemIndex, takeIntervals, playbackStatusText,
  residentEndpoint, loadPlanEvidence, spanSeqs, UnsupportedMediaError,
  storedToPlaybackMs, playbackToStoredMs,
  TIMING_PAGE_SEQS, TIMING_PAGE_LIMIT,
  type AppendBuffer, type BufferedSnapshot, type HeaderState, type InitEvidence,
  type PlanEvidence, type PlanEvidenceOptions, type PlaybackIO, type PlaybackItem, type PlaybackPlan,
} from "../src/lib/playbackBuffer";
import { demoProject, exportLanes, fmtClock, fmtChapter, takeTiles, totalOutputMs } from "../src/demo/sampleProject";

/** A plan's initialization is evidence the backend built from the SELECTED media; the lifecycle
 *  harness injects its own IO, so these bytes only have to satisfy the contract. */
const planInit = (audio = false): PlaybackPlan["init"] => ({
  video: { data: new ArrayBuffer(1), codec: "avc1.640028" },
  audio: audio ? { data: new ArrayBuffer(1), codec: "mp4a.40.2" } : undefined,
});
const asPlan = (items: PlaybackPlan["items"], durationMs: number, audio = false): PlaybackPlan =>
  ({ items, durationMs, audio: audio ? "required" : "absent", init: planInit(audio) });

const deferred = <T>() => {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((ok, fail) => { resolve = ok; reject = fail; });
  return { promise, resolve, reject };
};
const tick = async (count = 50) => { for (let i = 0; i < count; i++) await Promise.resolve(); };
const ranges = (values: number[][]) => ({
  length: values.length, start: (i: number) => values[i][0], end: (i: number) => values[i][1],
});
const fragment = (start: number, end: number) => new Float64Array([start, end]).buffer;
const quota = () => new DOMException("full", "QuotaExceededError");

/** Event adapter, not another scheduler: production decides operation order, retries and EOS.
 * Bytes encode ONLY the fake MSE's output times; fake transport never supplies residency. */
class FakeBuffer extends EventTarget implements AppendBuffer {
  resident: number[][] = [];
  updating = false;
  appends = 0;
  removals = 0;
  automatic = true;
  listeners = 0;
  beforeAppend?: (data: ArrayBuffer) => void;
  removeProgress = true;
  private completeOperation?: () => void;
  get buffered() { return ranges(this.resident); }
  override addEventListener(type: string, listener: EventListener) {
    this.listeners++; super.addEventListener(type, listener);
  }
  override removeEventListener(type: string, listener: EventListener) {
    this.listeners--; super.removeEventListener(type, listener);
  }
  appendBuffer(data: ArrayBuffer) {
    this.appends++;
    if (this.updating) throw new Error("overlapping append");
    this.beforeAppend?.(data);
    this.updating = true;
    this.completeOperation = () => {
      if (data.byteLength === 16) {
        const [start, end] = new Float64Array(data);
        // Native TimeRanges are sorted/disjoint; merging only overlaps is the adapter contract.
        const merged = takeIntervals([...this.resident as Array<[number, number]>, [start, end]], 0, 1e12);
        this.resident = merged.map(r => [r.startMs / 1000, r.endMs / 1000]);
      }
    };
    if (this.automatic) queueMicrotask(() => this.complete());
  }
  remove(start: number, end: number) {
    this.removals++;
    if (this.updating) throw new Error("overlapping remove");
    this.updating = true;
    this.completeOperation = () => {
      if (!this.removeProgress) return;
      this.resident = this.resident.flatMap(([s, e]) => {
        if (s >= end || e <= start) return [[s, e]];
        return [...(s < start ? [[s, start]] : []), ...(e > end ? [[end, e]] : [])];
      });
    };
    if (this.automatic) queueMicrotask(() => this.complete());
  }
  complete() {
    if (!this.updating) return;
    this.completeOperation?.(); this.completeOperation = undefined;
    this.updating = false; this.dispatchEvent(new Event("updateend"));
  }
  error() {
    this.completeOperation = undefined;
    this.updating = false;
    this.dispatchEvent(new Event("error"));
    this.dispatchEvent(new Event("updateend"));
  }
}

function harness(options: {
  durations?: number[]; origin?: number; audio?: boolean; id?: number;
  plan?: Promise<PlaybackPlan>; video?: FakeBuffer; sound?: FakeBuffer;
  fetch?: PlaybackIO["fetch"]; onChange?: (session: PlaybackBuffer) => void;
} = {}) {
  const durations = options.durations ?? [1000, 1000, 1000];
  let base = 0;
  const items = durations.map((duration, seq) => { const item = { seq, baseMs: base }; base += duration; return item; });
  const video = options.video ?? new FakeBuffer();
  const audio = options.sound ?? new FakeBuffer();
  let position = 0;
  let closes = 0, seals = 0, changes = 0;
  const snapshots: BufferedSnapshot[] = [], errors: string[] = [], progress: number[] = [];
  const retryable: boolean[] = [];
  const fetches: Array<[string, number]> = [];
  const timers = new Set<() => void>();
  const origin = options.origin ?? 0;
  const io: PlaybackIO = {
    video: { buffer: video, init: new ArrayBuffer(1) },
    audio: options.audio ? { buffer: audio, init: new ArrayBuffer(1) } : undefined,
    currentTime: () => origin + position / 1000,
    fetch: async (kind, item) => {
      fetches.push([kind, item.seq]);
      if (options.fetch) return options.fetch(kind, item);
      return fragment(origin + items[item.seq].baseMs / 1000, origin + (items[item.seq].baseMs + durations[item.seq]) / 1000);
    },
    close: () => { closes++; },
    seal: () => {
      expect(video.updating || (options.audio && audio.updating)).toBeFalsy();
      seals++;
    },
  };
  const session = new PlaybackBuffer({
    sessionId: options.id ?? 1,
    loadPlan: () => options.plan ?? Promise.resolve(asPlan(items, base, options.audio)),
    open: async () => io,
    positionMs: () => position,
    onSnapshot: snapshot => snapshots.push(snapshot),
    onProgress: fraction => progress.push(fraction),
    onChange: () => { changes++; options.onChange?.(session); },
    onError: (message, canRetry) => { errors.push(message); retryable.push(canRetry); },
    schedule: callback => { timers.add(callback); return () => { timers.delete(callback); }; },
  });
  return {
    session, video, audio, io, snapshots, errors, retryable, progress, fetches, timers,
    get closes() { return closes; }, get seals() { return seals; }, get changes() { return changes; },
    setPosition(ms: number) { position = ms; },
  };
}

describe("resident time evidence", () => {
  test("nonzero origin, sorting, clamping and actual holes (including tiny ones)", () => {
    expect(takeIntervals([[109, 112], [99, 101], [104, 106], [106.001, 107]], 100, 10000)).toEqual([
      { startMs: 0, endMs: 1000 }, { startMs: 4000, endMs: 6000 },
      { startMs: 6001.000000000005, endMs: 7000 }, { startMs: 9000, endMs: 10000 },
    ]);
    expect(takeIntervals([[5, 6]], undefined, 10000)).toEqual([]);
    expect(takeIntervals([[0, 1]], 0, 0)).toEqual([]);
  });
  test("nonuniform bases, not equal-duration estimates, select the seek item", () => {
    const items = [{ seq: 1, baseMs: 0 }, { seq: 2, baseMs: 100 }, { seq: 3, baseMs: 9000 }];
    expect(itemIndex(items, 150, 10000)).toBe(1);
    expect(itemIndex(items, 8999, 10000)).toBe(1);
    expect(itemIndex(items, 9000, 10000)).toBe(2);
    expect(itemIndex(items, -1, 10000)).toBe(0);
  });
  test("planned total never shrinks to the first appended prefix; full coverage persists", async () => {
    const gate = deferred<ArrayBuffer | null>();
    const h = harness({ fetch: (_kind, item) => item.seq === 1 ? gate.promise : Promise.resolve(fragment(item.seq, item.seq + 1)) });
    const run = h.session.start(); await tick();
    expect(h.session.ranges).toEqual([{ startMs: 0, endMs: 1000 }]);
    expect(h.session.durationMs).toBe(3000);
    expect(h.seals).toBe(0);
    gate.resolve(fragment(1, 2)); await run;
    expect(h.session.ranges).toEqual([{ startMs: 0, endMs: 3000 }]);
    expect(h.progress.at(-1)).toBe(1);
    const count = h.snapshots.length;
    h.session.snapshot(); h.session.snapshot();
    expect(h.snapshots.length).toBe(count);
    h.session.dispose();
    expect(h.snapshots.at(-1)).toEqual({ sessionId: 1, durationMs: 3000, ranges: [] });
  });
  test("both tracks must finish; fetched video alone is not ready or completed", async () => {
    const video = new FakeBuffer(), audio = new FakeBuffer();
    video.automatic = audio.automatic = false;
    const h = harness({ video, sound: audio, audio: true, durations: [1000] });
    const run = h.session.start(); await tick();
    video.complete(); audio.complete(); await tick(); // init only
    expect(h.fetches).toEqual([["v", 0], ["a", 0]]);
    expect(h.session.completedItems).toBe(0);
    expect(h.session.ranges).toEqual([]);
    video.complete(); await tick();
    expect(h.session.completedItems).toBe(0);
    expect(h.session.origin).toBeUndefined();
    expect(h.seals).toBe(0);
    audio.complete(); await run;
    expect(h.session.completedItems).toBe(1);
    expect(h.session.ranges).toEqual([{ startMs: 0, endMs: 1000 }]);
    expect(h.seals).toBe(1);
    h.session.dispose();
  });
  test("audio/video and media-element intersections preserve disjoint resident spans", async () => {
    const h = harness({ audio: true, origin: 100 }); await h.session.start();
    h.video.resident = [[100, 101], [102, 103]];
    h.audio.resident = [[100.5, 102.5]];
    h.io.buffered = () => ranges([[100.75, 103]]);
    h.session.snapshot();
    expect(h.session.ranges).toEqual([{ startMs: 750, endMs: 1000 }, { startMs: 2000, endMs: 2500 }]);
    h.io.buffered = () => ranges([]); // all-track fallback, not video alone
    h.session.snapshot();
    expect(h.session.ranges[0].startMs).toBe(500);
    h.audio.resident = []; h.session.snapshot();
    expect(h.session.ranges).toEqual([]);
    h.session.dispose();
  });
  test("initial anchor precedes an early distant seek; absolute origin never moves on eviction", async () => {
    const gate = deferred<PlaybackPlan>();
    const durations = Array.from({ length: 100 }, (_, i) => i === 0 ? 100 : 1000);
    const h = harness({ durations, origin: 100, plan: gate.promise });
    h.session.seek(50000);
    const run = h.session.start();
    let base = 0;
    gate.resolve(asPlan(durations.map((d, seq) => { const item = { seq, baseMs: base }; base += d; return item; }), base));
    await run;
    expect(h.errors).toEqual([]);
    expect(h.fetches[0]).toEqual(["v", 0]);
    expect(h.fetches[1]).toEqual(["v", 48]); // real bases put 50s in item 50; two-item preroll
    expect(h.session.origin).toBe(100);
    expect(h.session.ranges[0].startMs).toBe(0);
    expect(h.session.ranges[0].endMs).toBeCloseTo(100, 6);
    expect(containsTime(h.session.ranges, 50000)).toBe(true);
    h.video.resident = h.video.resident.filter(([s]) => s !== 100);
    h.session.snapshot();
    expect(h.session.origin).toBe(100);
    expect(h.session.ranges[0].startMs).toBeGreaterThan(40000);
    h.session.dispose();
  });
  test("seek before plan resolution is clamped against the eventual authoritative duration", async () => {
    const h = harness(); h.session.seek(90000); await h.session.start();
    expect(h.errors).toEqual([]);
    expect(h.session.pendingSeekMs).toBe(2999);
    expect(containsTime(h.session.ranges, 2999)).toBe(true);
    h.session.dispose();
  });
  test("seek to start uses the initial common AV sample without fabricating leading coverage", async () => {
    const h = harness({ audio: true, fetch: async (kind, item) => fragment(item.seq + (kind === "a" ? 0.05 : 0), item.seq + 1) });
    h.session.seek(0); await h.session.start();
    expect(h.errors).toEqual([]);
    expect(h.session.origin).toBe(0);
    expect(h.session.pendingSeekMs).toBe(50);
    expect(h.session.ranges[0].startMs).toBe(50);
    h.session.settleSeek(); h.session.seek(0);
    expect(h.session.pendingSeekMs).toBe(50);
    h.session.dispose();
  });
  test("nonoverlapping required tracks do not silently skip the first fragment", async () => {
    const h = harness({ audio: true, fetch: async kind => kind === "v" ? fragment(0, 1) : fragment(2, 3) });
    await h.session.start();
    expect(h.errors[0]).toContain("no common playable");
    expect(h.seals).toBe(0); expect(h.session.ranges).toEqual([]);
  });
  test("legacy absolute-PTS fallback anchors the first item, never a mid-take append", async () => {
    const h = harness({ origin: 713, plan: Promise.resolve(asPlan([{ seq: 0 }, { seq: 1 }, { seq: 2 }], 3000)) });
    h.session.seek(2100); await h.session.start();
    expect(h.session.origin).toBe(713);
    expect(h.session.ranges).toEqual([{ startMs: 0, endMs: 3000 }]);
    h.session.dispose();
  });
});

describe("production fetch/append lifecycle", () => {
  // The audio track is decided by backend packet evidence before any media resource is opened
  // (see "bounded playback-plan evidence"); there is no init-error degrade path left to test.
  for (const missing of ["v", "a"] as const) {
    test(`null required ${missing} stops once, never counts success or seals a hole`, async () => {
      const h = harness({ audio: true, fetch: async (kind, item) => kind === missing && item.seq === 1 ? null : fragment(item.seq, item.seq + 1) });
      await h.session.start();
      expect(h.errors).toHaveLength(1);
      expect(h.errors[0]).toContain(missing === "v" ? "video" : "audio");
      expect(h.session.completedItems).toBe(1);
      expect(h.seals).toBe(0); expect(h.closes).toBe(1);
      const count = h.fetches.length;
      await h.session.fill(); await tick();
      expect(h.fetches.length).toBe(count); expect(h.timers.size).toBe(0);
    });
  }
  test("rejected fragment fails with an explicit error, not unhandled rejection or skip", async () => {
    const h = harness({ fetch: async () => { throw new Error("transport unavailable"); } });
    await h.session.start();
    expect(h.errors).toEqual(["transport unavailable"]);
    expect(h.session.completedItems).toBe(0); expect(h.seals).toBe(0);
    expect(h.session.ranges).toEqual([]);
  });
  test("zero-byte required media also fails", async () => {
    const h = harness({ fetch: async () => new ArrayBuffer(0) });
    await h.session.start(); expect(h.errors).toHaveLength(1); expect(h.seals).toBe(0);
  });
  test("synchronous non-quota append exception is terminal", async () => {
    const video = new FakeBuffer();
    video.beforeAppend = data => { if (data.byteLength === 16) throw new Error("append rejected"); };
    const h = harness({ video }); await h.session.start();
    expect(h.errors).toEqual(["append rejected"]); expect(h.seals).toBe(0);
    expect(h.session.completedItems).toBe(0); expect(video.listeners).toBe(0);
  });
  for (const track of ["video", "audio"] as const) {
    test(`${track} asynchronous error followed by updateend is failure, not success`, async () => {
      const h = harness({ audio: true });
      h[track].beforeAppend = data => {
        if (data.byteLength === 16) queueMicrotask(() => h[track].error());
      };
      await h.session.start();
      expect(h.errors).toHaveLength(1); expect(h.seals).toBe(0);
      expect(h.session.completedItems).toBe(0);
      expect(h.video.listeners).toBe(0); expect(h.audio.listeners).toBe(0);
    });
  }
  test("window remains bounded to 24 items ahead of the playhead", async () => {
    const h = harness({ durations: Array(100).fill(1000) });
    await h.session.start();
    expect(h.fetches).toHaveLength(24); expect(h.session.completedItems).toBe(24);
    expect(h.seals).toBe(0);
    h.setPosition(20000); await h.session.fill();
    expect(h.fetches).toHaveLength(44);
    h.session.dispose();
  });
  test("obsolete seek fetch cannot append or move the newer cursor", async () => {
    const old = deferred<ArrayBuffer | null>();
    const h = harness({ durations: Array(100).fill(1000), fetch: (_kind, item) => item.seq === 38 ? old.promise : Promise.resolve(fragment(item.seq, item.seq + 1)) });
    await h.session.start();
    h.session.seek(40000); await tick();
    h.session.seek(80000); old.resolve(fragment(38, 39)); await tick(1000);
    expect(h.errors).toEqual([]);
    expect(containsTime(h.session.ranges, 38500)).toBe(false);
    expect(containsTime(h.session.ranges, 80000)).toBe(true);
    expect(h.fetches.some(([, seq]) => seq === 78)).toBe(true);
    h.session.dispose();
  });
  test("obsolete seek rejection has no authority over the newer seek", async () => {
    const old = deferred<ArrayBuffer | null>();
    const h = harness({ durations: Array(100).fill(1000), fetch: (_kind, item) => item.seq === 38 ? old.promise : Promise.resolve(fragment(item.seq, item.seq + 1)) });
    await h.session.start();
    h.session.seek(40000); await tick();
    h.session.seek(80000); old.reject(new Error("obsolete request failed")); await tick(1000);
    expect(h.errors).toEqual([]);
    expect(containsTime(h.session.ranges, 80000)).toBe(true);
    h.session.dispose();
  });
  test("all bytes fetched does not make a genuine nonresident seek position ready", async () => {
    const h = harness({ fetch: async (_kind, item) => fragment(item.seq + 0.2, item.seq + 0.8) });
    await h.session.start();
    expect(h.progress.at(-1)).toBe(1);
    expect(h.session.seek(700)).toBe(false);
    await tick();
    expect(h.errors[0]).toContain("no playable audio/video range");
    expect(h.session.active).toBe(false);
  });
});

describe("endpoint requests versus genuine holes", () => {
  test("required track tails differ; only real per-item evidence admits an endpoint", () => {
    const items = [{ seq: 0, baseMs: 0 }, { seq: 1, baseMs: 1000 }, { seq: 2, baseMs: 2000 }];
    expect(residentEndpoint(items, [{ startMs: 0, endMs: 2979 }], 2999, 3000)).toBe(2979);
    // the whole covering fragment produced nothing — footage is missing, not merely short
    expect(residentEndpoint(items, [{ startMs: 0, endMs: 2000 }], 2999, 3000)).toBeUndefined();
    // resident media AFTER the request is an interior hole at any size
    expect(residentEndpoint(items, [{ startMs: 0, endMs: 600 }, { startMs: 1000, endMs: 3000 }], 700, 3000))
      .toBeUndefined();
    expect(residentEndpoint(items, [{ startMs: 1000, endMs: 3000 }], 999, 3000)).toBeUndefined();
    expect(residentEndpoint(items, [], 10, 3000)).toBeUndefined();
    // NONTERMINAL item: no later resident media is not a licence to snap backward into a hole.
    const long = [{ seq: 0, baseMs: 0 }, { seq: 1, baseMs: 1000 }, { seq: 2, baseMs: 9000 }];
    expect(residentEndpoint(long, [{ startMs: 0, endMs: 1300 }], 5000, 10_000)).toBeUndefined();
    expect(residentEndpoint(long, [{ startMs: 0, endMs: 8999 }], 8999.5, 10_000)).toBeUndefined();
    expect(residentEndpoint(long, [{ startMs: 0, endMs: 9979 }], 9999, 10_000)).toBe(9979);
    // legacy absolute-PTS items carry no bases: the plan's own division bounds it, not a constant
    const bare = [{ seq: 0 }, { seq: 1 }, { seq: 2 }];
    expect(residentEndpoint(bare, [{ startMs: 0, endMs: 2100 }], 2999, 3000)).toBe(2100);
    expect(residentEndpoint(bare, [{ startMs: 0, endMs: 1999 }], 2999, 3000)).toBeUndefined();
  });
  test("a full-width drag lands on the last commonly playable sample, not an error", async () => {
    // Authoritative duration 3000ms; the required audio track's last packet ends 21ms earlier.
    const h = harness({
      audio: true,
      fetch: async (kind, item) =>
        kind === "a" && item.seq === 2 ? fragment(2, 2.979) : fragment(item.seq, item.seq + 1),
    });
    h.session.seek(3000); // requested before any media exists
    expect(h.session.seekReady).toBe(false); // nothing is applied before the evidence is in
    await h.session.start();
    expect(h.errors).toEqual([]);
    expect(h.session.ranges[0].startMs).toBe(0);
    expect(h.session.ranges[0].endMs).toBeCloseTo(2979, 6);
    expect(h.session.seekReady).toBe(true);
    expect(h.session.pendingSeekMs).toBeCloseTo(2979, 6);
    h.session.settleSeek();
    expect(h.session.seek(3000)).toBe(false); // Timeline clamps a drag to the full duration
    await tick();
    expect(h.errors).toEqual([]);
    expect(h.session.active).toBe(true);
    expect(h.session.seekReady).toBe(true);
    expect(h.session.pendingSeekMs).toBeCloseTo(2979, 6);
    expect(h.session.durationMs).toBe(3000); // the authoritative total never shrinks to the tail
    h.session.settleSeek();
    expect(h.session.seekReady).toBe(false);
    h.session.dispose();
  });
  test("a long nonterminal fragment with nothing resident after it never snaps backward", async () => {
    // Item 1 spans 8s (1000..9000). Required audio stops 1.3s in and no later span is resident,
    // so the request sits in a real hole — the terminal-tail correction must not apply here.
    const h = harness({
      audio: true, durations: [1000, 8000, 1000],
      fetch: async (kind, item) => kind === "v"
        ? fragment([0, 1, 9][item.seq], [1, 9, 10][item.seq])
        : fragment([0, 1, 1.2][item.seq], [1, 1.2, 1.3][item.seq]),
    });
    await h.session.start();
    expect(h.errors).toEqual([]);
    expect(h.session.ranges).toEqual([{ startMs: 0, endMs: 1300 }]);
    h.session.seek(5000); await tick();
    expect(h.errors[0]).toContain("no playable audio/video range");
    expect(h.session.active).toBe(false);
  });
  test("an absent tail fragment stays an explicit failure instead of a quiet endpoint", async () => {
    const h = harness({
      audio: true,
      fetch: async (kind, item) =>
        kind === "a" && item.seq === 2 ? fragment(1.5, 2) : fragment(item.seq, item.seq + 1),
    });
    await h.session.start();
    expect(h.errors).toEqual([]);
    expect(h.session.ranges).toEqual([{ startMs: 0, endMs: 2000 }]);
    h.session.seek(3000); await tick();
    expect(h.errors[0]).toContain("no playable audio/video range");
    expect(h.session.active).toBe(false);
    expect(h.seals).toBe(1); // sealed by the complete fetch, never by the failed seek
  });
});

describe("bounded playback-plan evidence", () => {
  /** The backend contract of `get_playback_plan_evidence`: an EXACT selected-seq list bounded at
   *  5,000 per request, answering duration and audio-packet presence together. */
  const BACKEND_MAX = 5_000;
  /** An init segment stands in for its header: different bytes mean a different configuration. */
  const init = (track: "v" | "a", codec: string): InitEvidence => ({ data: `${track}:${codec}`, codec });
  const backend = (options: {
    gopMs?: number;
    audio?: (seq: number) => boolean;
    missing?: (seq: number) => boolean;
    audioHeader?: HeaderState;
    videoHeader?: HeaderState;
    /** The SELECTED media's own codec configuration, per requested sequence. */
    videoCodec?: (seq: number) => string;
    audioCodec?: (seq: number) => string;
    edit?: (rows: PlanEvidence["items"]) => PlanEvidence["items"];
  } = {}) => {
    const calls: number[][] = [];
    return {
      calls,
      page: async (seqs: number[]): Promise<PlanEvidence> => {
        calls.push(seqs);
        if (!seqs.length || seqs.length > BACKEND_MAX) {
          throw new Error(`A playback plan request is limited to ${BACKEND_MAX} GOP sequences (${seqs.length} requested).`);
        }
        const items: PlanEvidence["items"] = [], missing: number[] = [];
        for (const seq of seqs) {
          if (options.missing?.(seq)) { missing.push(seq); continue; }
          items.push({ seq, durationMs: options.gopMs ?? 40, hasAudio: options.audio ? options.audio(seq) : true });
        }
        const edited = options.edit ? options.edit(items) : items;
        const withAudio = edited.filter(item => item.hasAudio), without = edited.filter(item => !item.hasAudio);
        return {
          items: edited,
          missing,
          audio: !edited.length ? null : !without.length ? "required" : !withAudio.length ? "absent" : "mixed",
          audioHeader: options.audioHeader ?? "usable",
          videoHeader: options.videoHeader ?? "usable",
          // Built from THIS page's selected headers, exactly as the command does.
          videoInit: (options.videoHeader ?? "usable") !== "usable" ? null
            : init("v", options.videoCodec?.(seqs[0]) ?? "avc1.640028"),
          audioInit: (options.audioHeader ?? "usable") !== "usable" || !withAudio.length ? null
            : init("a", options.audioCodec?.(seqs[0]) ?? "mp4a.40.2"),
          sampleWithAudio: withAudio.slice(0, 4).map(item => item.seq),
          sampleWithoutAudio: without.slice(0, 4).map(item => item.seq),
        };
      },
    };
  };
  /** The production decoder is `b64ToBuf`; here a labelled buffer keeps the bytes comparable. */
  const decode = (data: string) => new TextEncoder().encode(data).buffer as ArrayBuffer;
  const text = (buffer: ArrayBuffer) => new TextDecoder().decode(buffer);
  const run = (seqs: number[], page: PlanEvidenceOptions["page"], extra: Partial<PlanEvidenceOptions> = {}) =>
    loadPlanEvidence({ seqs, page, alive: () => true, decode, ...extra });

  test("a take past the per-request bound is read completely, in order, with no duplicates", async () => {
    const { calls, page } = backend();
    const first = 700_000;
    const plan = await run(spanSeqs(first, first + 11_999), page);
    expect(plan.items).toHaveLength(12_000);
    expect(plan.durationMs).toBe(12_000 * 40);
    expect(plan.items.every((item, i) => item.seq === first + i && item.baseMs === i * 40)).toBe(true);
    expect(new Set(plan.items.map(item => item.seq)).size).toBe(12_000);
    expect(calls.map(call => [call[0], call.at(-1), call.length]))
      .toEqual([[700_000, 704_999, 5_000], [705_000, 709_999, 5_000], [710_000, 711_999, 2_000]]);
    // Every requested sequence asked for exactly once, and no request exceeds the backend bound.
    expect(calls.flat()).toEqual(spanSeqs(first, first + 11_999));
    expect(calls.every(call => call.length <= BACKEND_MAX)).toBe(true);
  });
  test("one unpaged request is refused by the backend rather than silently truncated", async () => {
    const { page } = backend();
    await expect(page(spanSeqs(0, 11_999))).rejects.toThrow("limited to 5000");
    // The production pager never issues one: an oversize selection is refused up front instead.
    expect(() => spanSeqs(0, TIMING_PAGE_SEQS * TIMING_PAGE_LIMIT)).toThrow("too large");
  });
  test("an omitted, reordered or non-positive sequence is a media defect, not reindexed", async () => {
    const attempt = (edit: (rows: PlanEvidence["items"]) => PlanEvidence["items"]) =>
      run(spanSeqs(0, 11_999), backend({ edit }).page);
    await expect(attempt(rows => rows.filter(row => row.seq !== 5_200))).rejects.toThrow("incomplete");
    await expect(attempt(rows => rows.map((row, i) =>
      row.seq === 5_200 ? rows[i + 1] : row.seq === 5_201 ? rows[i - 1] : row))).rejects.toThrow("incomplete");
    await expect(attempt(rows => rows.map(row =>
      row.seq === 5_200 ? { ...row, durationMs: 0 } : row))).rejects.toThrow("incomplete");
    await expect(attempt(rows => rows.map(row =>
      row.seq === 5_200 ? { ...row, durationMs: Number.NaN } : row))).rejects.toThrow("incomplete");
  });
  test("unresolvable media is reported as missing, never as a shorter take or as no audio", async () => {
    const { page } = backend({ missing: seq => seq === 6_400 });
    await expect(run(spanSeqs(0, 11_999), page)).rejects.toThrow("could not be read");
    const all = backend({ missing: () => true });
    await expect(run(spanSeqs(0, 9), all.page)).rejects.toThrow("could not be read");
  });
  test("a replaced session stops paging and its late page never becomes a plan", async () => {
    const { calls, page } = backend();
    let live = true;
    await expect(loadPlanEvidence({
      seqs: spanSeqs(0, 11_999), alive: () => live, decode,
      page: async seqs => { live = false; return page(seqs); },
    })).rejects.toThrow("Preview session replaced");
    expect(calls).toHaveLength(1);
  });
  test("a rejected, empty or unavailable response is an error, never a degraded plan", async () => {
    // A rejection on the FIRST page is still a failure: nothing may fall back to a legacy plan
    // with unknown audio and a globally-initialised track.
    await expect(run(spanSeqs(0, 10), async () => { throw new Error("ipc closed"); }))
      .rejects.toThrow("could not be read");
    // An older binary without the command reports exactly that, with the accurate action.
    const stale = run(spanSeqs(0, 10), async () => {
      throw new Error("Command get_playback_plan_evidence not found");
    });
    await expect(stale).rejects.toThrow("Update the app");
    await expect(stale).rejects.toThrow(/not found/);
    // An empty response plans nothing, so it cannot become a silent video-only preview.
    const empty = backend({ edit: () => [] });
    await expect(run(spanSeqs(0, 10), empty.page)).rejects.toThrow("empty");
    // A later page failing is equally fatal.
    const { page } = backend();
    await expect(run(spanSeqs(0, 11_999), async seqs =>
      seqs[0] > 0 ? Promise.reject(new Error("ipc closed")) : page(seqs))).rejects.toThrow("could not be read");
  });
  test("a failed plan opens no media resource and never touches the global init endpoint", async () => {
    for (const page of [
      async () => { throw new Error("Command get_playback_plan_evidence not found"); },
      async () => { throw new Error("ipc closed"); },
      backend({ edit: () => [] }).page,
    ]) {
      const h = harness({ plan: run(spanSeqs(0, 3), page) as Promise<PlaybackPlan> });
      await h.session.start();
      expect(h.errors).toHaveLength(1);
      expect(h.retryable).toEqual([true]); // a read failure is retryable, unlike unsupported media
      expect(h.fetches).toEqual([]);
      expect(h.video.appends).toBe(0);
      expect(h.closes).toBe(0); // open() was never reached, so no MediaSource/init was requested
    }
  });
  test("audio evidence: every GOP, none, or a genuinely mixed layout", async () => {
    const seqs = spanSeqs(0, 9);
    expect((await run(seqs, backend().page)).audio).toBe("required");
    expect((await run(seqs, backend({ audio: () => false }).page)).audio).toBe("absent");
    // A recording with audio does not make the NEXT, audio-less one look playable with audio.
    const later = await run(spanSeqs(900, 909), backend({ audio: () => false }).page);
    expect(later.audio).toBe("absent");
    const mixed = run(seqs, backend({ audio: seq => seq < 4 }).page);
    await expect(mixed).rejects.toThrow(UnsupportedMediaError);
    await expect(mixed).rejects.toThrow("only part of its media");
    await expect(mixed).rejects.toThrow("Return to live");
    // Never a promise about what export does with the take.
    await mixed.catch((error: Error) => expect(error.message).not.toContain("xport"));
  });
  test("required audio needs its own header evidence; absent audio needs no audio init at all", async () => {
    const seqs = spanSeqs(0, 9);
    // `settled` = re-reading the same recording must reproduce this verdict, so Retry is not
    // offered. Only `unreadable` can be a failure of the read rather than of the recording.
    const cases: Array<[HeaderState, string, boolean]> = [
      ["missing", "not recorded", true],
      ["divergent", "more than one audio configuration", true],
      ["unknown", "does not say which audio configuration", true],
      ["unreadable", "cannot be read", false],
    ];
    for (const [state, message, settled] of cases) {
      const attempt = run(seqs, backend({ audioHeader: state }).page);
      await expect(attempt).rejects.toThrow(message);
      await attempt.catch((error: unknown) => {
        expect(error instanceof UnsupportedMediaError).toBe(settled);
        // The two copies never both appear: a settled verdict must not invite a retry.
        expect((error as Error).message.includes("Retry to load again")).toBe(!settled);
      });
    }
    // Entirely video-only media needs no audio init: a usable AAC configuration lying around is
    // not consulted, and an unusable or unattributable one does not block playback either.
    for (const audioHeader of ["usable", "missing", "unreadable", "divergent", "unknown"] as HeaderState[]) {
      const plan = await run(seqs, backend({ audio: () => false, audioHeader }).page);
      expect(plan.audio).toBe("absent");
      expect(plan.init.audio).toBeUndefined();
      expect(text(plan.init.video.data)).toBe("v:avc1.640028");
    }
  });
  test("video is never optional: an unusable video header is an error, not a guessed codec", async () => {
    const seqs = spanSeqs(0, 9);
    for (const [state, message, settled] of [
      ["missing", "not recorded", true],
      ["unreadable", "cannot be read", false],
      ["divergent", "more than one video configuration", true],
      ["unknown", "does not say which video configuration", true],
    ] as Array<[HeaderState, string, boolean]>) {
      const attempt = run(seqs, backend({ videoHeader: state }).page);
      await expect(attempt).rejects.toThrow(message);
      await attempt.catch((error: unknown) => {
        expect(error instanceof UnsupportedMediaError).toBe(settled);
        expect((error as Error).message.includes("Retry to load again")).toBe(!settled);
      });
    }
  });
  test("unattributable provenance is its own verdict, not a configuration change", async () => {
    // The recording never wrote down which configuration part of this selection belongs to.
    // That is NOT evidence of two configurations, and the copy must not claim it is.
    const attempt = run(spanSeqs(0, 9), backend({ videoHeader: "unknown" }).page);
    await attempt.catch((error: Error) => {
      expect(error.message).toContain("does not say which video configuration");
      expect(error.message).toContain("Exporting this take may still work.");
      expect(error.message).not.toContain("more than one");
      expect(error.message).not.toContain("was not recorded with its media");
      expect(error.message).not.toContain("cannot be read");
    });
    // It reaches the viewer as unsupported media, with no Retry and nothing opened or fetched.
    const h = harness({ plan: attempt as Promise<PlaybackPlan> });
    await h.session.start();
    expect(h.retryable).toEqual([false]);
    expect(h.fetches).toEqual([]);
    expect(h.video.appends).toBe(0);
    expect(h.closes).toBe(0);
  });
  test("a take is initialised from ITS OWN headers, not a newer recording's configuration", async () => {
    // The selection was recorded with configuration A; a later, unselected recording latched B.
    const selection = backend({ videoCodec: () => "avc1.42C01E", audioCodec: () => "mp4a.40.5" });
    const plan = await run(spanSeqs(0, 9), selection.page);
    expect(plan.init.video.codec).toBe("avc1.42C01E");
    expect(text(plan.init.video.data)).toBe("v:avc1.42C01E");
    expect(plan.init.audio?.codec).toBe("mp4a.40.5");
    expect(text(plan.init.audio!.data)).toBe("a:mp4a.40.5");
  });
  test("pages that disagree on the actual header evidence are rejected, not just on status", async () => {
    // Both pages report "usable": only comparing the status word would accept two different
    // configurations and initialise the take from whichever arrived first.
    const first = backend().page, second = backend({ videoCodec: () => "avc1.42C01E" }).page;
    await expect(run(spanSeqs(0, 11_999), seqs => (seqs[0] === 0 ? first : second)(seqs)))
      .rejects.toThrow("changes codec configuration partway through");
    const audio = backend({ audioCodec: () => "mp4a.40.5" }).page;
    await expect(run(spanSeqs(0, 11_999), seqs => (seqs[0] === 0 ? first : audio)(seqs)))
      .rejects.toThrow("changes codec configuration partway through");
    // Identical evidence across pages is one take, not a divergence.
    const same = backend({ videoCodec: () => "avc1.42C01E" });
    expect((await run(spanSeqs(0, 11_999), same.page)).init.video.codec).toBe("avc1.42C01E");
  });
  test("the audio SourceBuffer follows packet evidence, and nothing is fetched to discover it", async () => {
    // The plan itself decides the tracks: TakePlayer opens `plan.init.video` / `plan.init.audio`
    // and never calls an init endpoint, so there is no error left to catch and reinterpret.
    const required = await run(spanSeqs(0, 3), backend().page);
    expect(required.audio).toBe("required");
    expect(required.init.audio?.codec).toBe("mp4a.40.2");
    const videoOnly = await run(spanSeqs(0, 3), backend({ audio: () => false }).page);
    expect(videoOnly.audio).toBe("absent");
    expect(videoOnly.init.audio).toBeUndefined();
    expect(videoOnly.init.video.codec).toBe("avc1.640028");
  });
  test("an assembled selection is requested exactly, keeping its own bases and duration", async () => {
    const assembled = [{ seq: 3, baseMs: 0 }, { seq: 9, baseMs: 500 }, { seq: 40, baseMs: 900 }];
    const { calls, page } = backend({ gopMs: 999 });
    const plan = await run(assembled.map(item => item.seq), page, {
      keep: { items: assembled, durationMs: 1_400 },
    });
    // Excluded GOPs between the selected ones are never requested or planned, so a record in
    // another codec epoch between 3 and 40 cannot make this selection look divergent.
    expect(calls).toEqual([[3, 9, 40]]);
    expect(plan.items).toEqual(assembled);
    expect(plan.durationMs).toBe(1_400);
    expect(plan.audio).toBe("required");
    expect(plan.init.video.codec).toBe("avc1.640028");
    expect(plan.init.audio?.codec).toBe("mp4a.40.2");
  });
  test("selected records in genuinely different codec epochs are rejected", async () => {
    // Same exact selection, but the backend now finds two assignments among the SELECTED records.
    const { page } = backend({ videoHeader: "divergent" });
    await expect(run([3, 9, 40], page, { keep: { items: [{ seq: 3 }, { seq: 9 }, { seq: 40 }], durationMs: 1_400 } }))
      .rejects.toThrow("more than one video configuration");
  });
  test("an unsupported layout fails before any media resource is opened, with no Retry", async () => {
    const { page } = backend({ audio: seq => seq < 2 });
    const h = harness({ plan: run(spanSeqs(0, 3), page) as Promise<PlaybackPlan> });
    await h.session.start();
    expect(h.errors[0]).toContain("only part of its media");
    expect(h.retryable).toEqual([false]);
    expect(h.fetches).toEqual([]);      // nothing fetched
    expect(h.video.appends).toBe(0);    // no SourceBuffer received an init
    expect(h.closes).toBe(0);           // open() was never reached
    // An ordinary media failure keeps Retry.
    const other = harness({ plan: Promise.reject(new Error("Media append or removal failed. Retry to load again.")) });
    await other.session.start();
    expect(other.retryable).toEqual([true]);
  });
  test("a mixed layout split across pages is unsupported media, whichever page carries audio", async () => {
    // Two real pages. Page-boundary-aligned audio makes the per-page audio evidence differ
    // legitimately; that is the signature of a MIXED layout, not of a codec change.
    const seqs = spanSeqs(0, TIMING_PAGE_SEQS + 999);
    const audioFirstPage = (seq: number) => seq < TIMING_PAGE_SEQS;
    const audioLastPage = (seq: number) => seq >= TIMING_PAGE_SEQS;
    for (const audio of [audioFirstPage, audioLastPage]) {
      const { calls, page } = backend({ audio });
      const attempt = run(seqs, page);
      await expect(attempt).rejects.toThrow(UnsupportedMediaError);
      await expect(attempt).rejects.toThrow("only part of its media");
      // Not misreported as a retryable configuration change.
      await attempt.catch((error: Error) => expect(error.message).not.toContain("codec configuration"));
      expect(calls).toHaveLength(2); // the verdict needs both pages, and takes both
      // And it still fails before anything is opened or fetched, at either segmentation.
      const h = harness({ plan: run(seqs, backend({ audio }).page) as Promise<PlaybackPlan> });
      await h.session.start();
      expect(h.retryable).toEqual([false]);
      expect(h.fetches).toEqual([]);
      expect(h.video.appends).toBe(0);
      expect(h.closes).toBe(0);
    }
  });
  test("required audio still enforces cross-page byte identity, and video divergence stays distinct", async () => {
    const seqs = spanSeqs(0, TIMING_PAGE_SEQS + 999);
    const first = backend().page;
    // Audio everywhere, but the second page's audio init differs: a real configuration change.
    const attempt = run(seqs, s => (s[0] === 0 ? first : backend({ audioCodec: () => "mp4a.40.5" }).page)(s));
    await expect(attempt).rejects.toThrow("changes codec configuration partway through");
    // Its copy says Return to live, so it must not also be offered a Retry that cannot succeed.
    await attempt.catch((error: unknown) => expect(error instanceof UnsupportedMediaError).toBe(true));
    // A video divergence is reported as video, never folded into the audio verdict.
    await expect(run(seqs, backend({ videoHeader: "divergent" }).page))
      .rejects.toThrow("more than one video configuration");
    // Video-only media across both pages needs no audio evidence agreement at all.
    const silent = await run(seqs, backend({ audio: () => false }).page);
    expect(silent.audio).toBe("absent");
    expect(silent.init.audio).toBeUndefined();
  });
  test("the paged plan drives real fetching: real bases, bounded window, resident seek target", async () => {
    const { page } = backend({ gopMs: 40 });
    const first = 700_000;
    const plan = await run(spanSeqs(first, first + 10_499), page);
    const h = harness({
      plan: Promise.resolve(plan),
      fetch: async (_kind, item) => {
        const base = plan.items[item.seq - first]!.baseMs! / 1000;
        return fragment(base, base + 0.04);
      },
    });
    h.session.seek(400_000);
    await h.session.start();
    expect(h.errors).toEqual([]);
    expect(h.session.durationMs).toBe(10_500 * 40);
    expect(h.fetches[0]).toEqual(["v", first]); // origin anchored on the initial item
    expect(h.fetches[1]).toEqual(["v", first + 9_998]); // 400_000ms is item 10_000; two-item preroll
    expect(h.fetches).toHaveLength(27); // the anchor plus exactly the 26-item preroll window
    expect(containsTime(h.session.ranges, 400_000)).toBe(true);
    expect(h.session.origin).toBe(0);
    h.session.dispose();
  });
});

describe("quota removal and resident recovery", () => {
  test("one verified removal retries once, removal updateend is not an appended GOP", async () => {
    const video = new FakeBuffer(); let didThrow = false;
    const h = harness({ video, durations: Array(20).fill(1000) }); h.setPosition(15000);
    video.beforeAppend = data => {
      if (data.byteLength === 16 && new Float64Array(data)[0] === 11 && !didThrow) { didThrow = true; throw quota(); }
    };
    await h.session.start();
    expect(h.errors).toEqual([]); expect(video.removals).toBe(1);
    expect(video.appends).toBe(22); // init + 20 media + exactly one retry
    expect(h.session.completedItems).toBe(20); expect(h.seals).toBe(1);
    expect(h.snapshots.some(s => s.ranges[0]?.startMs === 10000 && s.ranges[0]?.endMs === 11000)).toBe(true);
    expect(h.session.origin).toBe(0);
    expect(h.session.seek(5000)).toBe(true); // historical success is NOT current residency
    h.session.dispose();
    const recovery = harness({ durations: Array(20).fill(1000), id: 2 });
    recovery.session.seek(5000); await recovery.session.start();
    expect(recovery.fetches).toContainEqual(["v", 5]);
    expect(containsTime(recovery.session.ranges, 5000)).toBe(true);
    expect(recovery.session.origin).toBe(0); recovery.session.dispose();
  });
  test("quota with no removable range fails without a retry timer", async () => {
    const video = new FakeBuffer(); video.beforeAppend = () => { throw quota(); };
    const h = harness({ video }); await h.session.start();
    expect(h.errors[0]).toContain("no older media");
    expect(video.appends).toBe(1); expect(video.removals).toBe(0);
    expect(h.timers.size).toBe(0);
  });
  test("removal without progress fails instead of cycling", async () => {
    const video = new FakeBuffer(); video.removeProgress = false;
    video.beforeAppend = data => {
      if (data.byteLength === 16 && new Float64Array(data)[0] === 1) throw quota();
    };
    const h = harness({ video }); h.setPosition(10000); await h.session.start();
    expect(h.errors[0]).toContain("could not release");
    expect(video.removals).toBe(1); expect(video.appends).toBe(3);
    expect(h.session.completedItems).toBe(1); expect(h.seals).toBe(0);
  });
  test("second quota exception after successful removal terminates", async () => {
    const video = new FakeBuffer();
    video.beforeAppend = data => {
      if (data.byteLength === 16 && new Float64Array(data)[0] === 1) throw quota();
    };
    const h = harness({ video }); h.setPosition(10000); await h.session.start();
    expect(h.errors).toHaveLength(1); expect(video.removals).toBe(1);
    expect(video.appends).toBe(4); expect(h.timers.size).toBe(0); expect(h.seals).toBe(0);
  });
});

describe("session ownership, Retry and play intent", () => {
  test("late plan after disposal cannot open, publish a duration, or fetch", async () => {
    const plan = deferred<PlaybackPlan>(); const h = harness({ plan: plan.promise });
    const run = h.session.start(); h.session.dispose();
    const count = h.snapshots.length;
    plan.resolve(asPlan([{ seq: 0, baseMs: 0 }], 1000)); await run;
    expect(h.snapshots.length).toBe(count); expect(h.session.durationMs).toBe(0);
    expect(h.fetches).toEqual([]); expect(h.closes).toBe(0); expect(h.timers.size).toBe(0);
  });
  test("late open resource is closed after replacement, never installed", async () => {
    const old = deferred<PlaybackIO>(); const h = harness();
    const session = new PlaybackBuffer({
      sessionId: 8, loadPlan: async () => asPlan([{ seq: 0 }], 1000),
      open: () => old.promise, positionMs: () => 0,
      onSnapshot: () => {}, onChange: () => {}, onError: () => { throw new Error("stale error"); },
    });
    const run = session.start(); await tick(); session.dispose(); old.resolve(h.io); await run; await tick();
    expect(h.closes).toBe(1); expect(h.fetches).toEqual([]);
    h.session.dispose();
  });
  test("Retry is a fresh owner; late fetch/error/event/play cannot touch it", async () => {
    const bytes = deferred<ArrayBuffer | null>();
    const old = harness({ fetch: () => bytes.promise });
    const run = old.session.start(); await tick();
    let calls = 0;
    const staleEvent = old.session.guard(() => calls++);
    old.session.dispose();
    const replacement = harness({ id: 2 }); await replacement.session.start();
    const newSnapshots = replacement.snapshots.length;
    bytes.reject(new Error("old fetch failed")); staleEvent();
    old.video.dispatchEvent(new Event("updateend")); old.video.error(); await run;
    expect(calls).toBe(0); expect(old.errors).toEqual([]);
    expect(replacement.errors).toEqual([]); expect(replacement.snapshots.length).toBe(newSnapshots);
    expect(replacement.session.completedItems).toBe(3);
    expect(old.timers.size).toBe(0); expect(old.video.listeners).toBe(0);
    replacement.session.dispose();
  });
  test("disposal during append removes listeners and cannot complete/seal the old item", async () => {
    const video = new FakeBuffer(); video.automatic = false;
    const h = harness({ video }); const run = h.session.start(); await tick();
    video.complete(); await tick(); // waiting on first media append
    h.session.dispose(); video.complete(); await run;
    expect(h.session.completedItems).toBe(0); expect(h.seals).toBe(0);
    expect(video.listeners).toBe(0); expect(h.timers.size).toBe(0);
    expect(h.snapshots.at(-1)?.ranges).toEqual([]);
  });
  test("hung update timeout is bounded, cancels owned timers and requires intentional retry", async () => {
    const video = new FakeBuffer(); video.automatic = false;
    const h = harness({ video }); const run = h.session.start(); await tick();
    expect(h.timers.size).toBe(1);
    [...h.timers][0](); await run;
    expect(h.errors[0]).toContain("timed out"); expect(h.timers.size).toBe(0);
    video.complete(); await tick(); expect(h.session.completedItems).toBe(0);
    const retry = harness({ id: 2 }); await retry.session.start();
    expect(retry.errors).toEqual([]); expect(retry.session.completedItems).toBe(3);
    retry.session.dispose();
  });
  test("paused selection does not play; pending seek keeps play intent gated until resident", async () => {
    const h = harness(); let plays = 0;
    const play = async () => { plays++; };
    h.session.play(true, play, () => {}); // no origin yet
    await h.session.start();
    h.session.play(false, play, () => {}); // startPaused
    expect(plays).toBe(0);
    h.session.seek(1500);
    h.session.play(true, play, () => {}); // seek not yet applied to element
    expect(plays).toBe(0);
    h.session.settleSeek(); h.session.play(true, play, () => {}); await tick();
    expect(plays).toBe(1); h.session.dispose();
  });
  test("pause, newer seek, and disposal invalidate pending play rejections", async () => {
    const h = harness(); await h.session.start();
    let failures = 0;
    for (const action of [() => h.session.cancelPlay(), () => h.session.seek(1500), () => h.session.dispose()]) {
      const p = deferred<void>();
      h.session.settleSeek();
      h.session.play(true, () => p.promise, () => failures++);
      action(); p.reject(new Error("late play rejection")); await tick();
    }
    expect(failures).toBe(0);
  });
  test("disposed timeout callback and successful old play promise cannot affect replacement", async () => {
    const bytes = deferred<ArrayBuffer | null>(); const h = harness({ fetch: () => bytes.promise });
    const run = h.session.start(); await tick();
    const oldTimeout = [...h.timers][0]; h.session.dispose();
    const replacement = harness({ id: 2 }); await replacement.session.start();
    oldTimeout(); bytes.resolve(fragment(0, 1)); await run;
    expect(h.errors).toEqual([]); expect(replacement.errors).toEqual([]);
    const play = deferred<void>();
    replacement.session.play(true, () => play.promise, () => { throw new Error("stale play"); });
    replacement.session.dispose(); play.resolve(); await tick();
    expect(replacement.session.active).toBe(false);
    expect(replacement.snapshots.at(-1)?.ranges).toEqual([]);
  });
  test("current blocked play reports once and a later explicit Play can try again", async () => {
    const h = harness(); await h.session.start(); let failures = 0, plays = 0;
    h.session.play(true, async () => { throw new Error("gesture needed"); }, () => failures++); await tick();
    h.session.play(true, async () => { plays++; }, () => failures++); await tick();
    expect(failures).toBe(1); expect(plays).toBe(1); h.session.dispose();
  });
});

describe("transport presentation contract (not native render qualification)", () => {
  test("phase text does not claim throughput or collapse waiting into fetching", () => {
    expect(playbackStatusText("loading")).toBe("Loading preview…");
    expect(playbackStatusText("seeking")).toBe("Seeking…");
    expect(playbackStatusText("waiting")).toBe("Waiting for playback…");
    expect(playbackStatusText("error")).toBe("Playback failed");
    expect(playbackStatusText("ready")).toBe("");
  });
  test("resident lane consumes intervals at 100% and is separate from elapsed geometry", () => {
    // Supplemental markup assertion only. Lifecycle tests above exercise the production IO seam.
    const source = readFileSync(new URL("../src/components/shared/Timeline.tsx", import.meta.url), "utf8");
    expect(source).not.toContain("loadedFrac");
    expect(source).toContain("each={props.bufferedRanges ?? []}");
    expect(source).toContain("top-0 h-1 rounded-full bg-accent");
    expect(source).toContain("bottom-0 h-0.5 overflow-hidden");
    expect(source).toContain('role="status" aria-live="polite"');
    expect(source).toContain('props.playbackStatus === "error" && props.canRetry !== false && props.onRetry');
  });
  test("retryability reaches the transport with the status, and never resurrects Retry", () => {
    // The production seam (session-owned `onError(message, canRetry)`) is exercised by the
    // lifecycle tests above; only the component wiring is asserted from source here.
    const player = readFileSync(new URL("../src/components/modules/Viewport/TakePlayer.tsx", import.meta.url), "utf8");
    // Status reports carry retryability from the same session that decided it.
    expect(player).toContain("onStatus?: (status: PlaybackStatus, canRetry: boolean) => void");
    expect(player).toContain("props.onStatus?.(s, retryable())");
    expect(player).toContain("props.onStatus?.(status(), retryable())");
    // Programmatic retry is guarded, not only the button.
    expect(player).toContain('retry: () => { if (state() === "error" && retryable()) start(');
    const capture = readFileSync(new URL("../src/components/modes/CaptureEdit.tsx", import.meta.url), "utf8");
    expect(capture).toContain("const [playbackRetryable, setPlaybackRetryable] = createSignal(true)");
    expect(capture).toContain("setPlaybackRetryable(canRetry)");
    expect(capture).toContain("canRetry={session() ? playbackRetryable() : true}");
    // A replaced or ended session resets it alongside the status it travels with.
    const reset = capture.slice(capture.indexOf("createEffect(on(session, ()"));
    expect(reset.indexOf("setPlaybackRetryable(true)")).toBeGreaterThan(-1);
    expect(reset.indexOf("setPlaybackRetryable(true)")).toBeLessThan(reset.indexOf("}));"));
  });
});

describe("old recording real durations, fragment slots, and mark alignment", () => {
  test("plan items carry real per-GOP slot lengths and deliver them identically to fragment fetches", async () => {
    const seqs = Array.from({ length: 12 }, (_, i) => 10 + i);
    const plan = await loadPlanEvidence({
      seqs,
      alive: () => true,
      decode: () => new ArrayBuffer(4),
      page: async (pageSeqs) => ({
        items: pageSeqs.map((seq) => ({
          seq,
          durationMs: 1000,
          storedDurationMs: 966,
          hasAudio: true,
        })),
        missing: [],
        audio: "required",
        audioHeader: "usable",
        videoHeader: "usable",
        videoInit: { data: "AQ==", codec: "avc1.42C01E" },
        audioInit: { data: "AQ==", codec: "mp4a.40.2" },
        sampleWithAudio: [10],
        sampleWithoutAudio: [],
      }),
    });

    expect(plan.durationMs).toBe(12_000);
    expect(plan.items.length).toBe(12);
    for (let i = 0; i < plan.items.length; i++) {
      expect(plan.items[i].baseMs).toBe(i * 1000);
      expect(plan.items[i].durationMs).toBe(1000);
      expect(plan.items[i].storedDurationMs).toBe(966);
      if (i + 1 < plan.items.length) {
        expect(plan.items[i].baseMs! + plan.items[i].durationMs!).toBe(plan.items[i + 1].baseMs);
      }
    }

    const seen: Array<{ kind: "v" | "a"; seq: number; baseMs?: number; durationMs?: number }> = [];
    let announcedPlan: readonly PlaybackItem[] | undefined;
    const videoBuf = new FakeBuffer();
    const audioBuf = new FakeBuffer();
    const session = new PlaybackBuffer({
      sessionId: 1,
      loadPlan: async () => plan,
      open: async () => ({
        video: { buffer: videoBuf, init: plan.init.video.data },
        audio: { buffer: audioBuf, init: plan.init.audio!.data },
        fetch: async (kind, item) => {
          seen.push({ kind, seq: item.seq, baseMs: item.baseMs, durationMs: item.durationMs });
          const start = (item.baseMs ?? 0) / 1000;
          const end = start + (item.durationMs ?? 1000) / 1000;
          return fragment(start, end);
        },
        buffered: () => videoBuf.buffered,
        currentTime: () => 0,
        seal: () => {},
        close: () => {},
      }),
      positionMs: () => 0,
      onSnapshot: () => {},
      onPlan: (items) => { announcedPlan = items; },
      onChange: () => {},
      onError: (msg) => { throw new Error(msg); },
    });
    await session.start();
    await tick();
    session.dispose();

    expect(announcedPlan?.length).toBe(12);
    expect(seen.length).toBeGreaterThan(0);
    for (const req of seen) {
      const idx = req.seq - 10;
      expect(req.baseMs).toBe(plan.items[idx].baseMs);
      expect(req.durationMs).toBe(plan.items[idx].durationMs);
    }
  });

  test("assembled keep plans preserve per-item slot durations alongside real total duration", async () => {
    const keepItems: PlaybackItem[] = [
      { seq: 1, baseMs: 0, durationMs: 1000 },
      { seq: 2, baseMs: 1000, durationMs: 480 },
      { seq: 9, baseMs: 1480, durationMs: 1000 },
    ];
    const plan = await loadPlanEvidence({
      seqs: [1, 2, 9],
      alive: () => true,
      decode: () => new ArrayBuffer(4),
      keep: { items: keepItems, durationMs: 2480 },
      page: async () => ({
        items: [
          { seq: 1, durationMs: 1000, storedDurationMs: 960, hasAudio: true },
          { seq: 2, durationMs: 480, storedDurationMs: 440, hasAudio: true },
          { seq: 9, durationMs: 1000, storedDurationMs: 960, hasAudio: true },
        ],
        missing: [],
        audio: "required",
        audioHeader: "usable",
        videoHeader: "usable",
        videoInit: { data: "AQ==", codec: "avc1.42C01E" },
        audioInit: { data: "AQ==", codec: "mp4a.40.2" },
        sampleWithAudio: [1],
        sampleWithoutAudio: [],
      }),
    });
    expect(plan.durationMs).toBe(2480);
    expect(plan.items.map((x) => [x.seq, x.baseMs, x.durationMs])).toEqual([
      [1, 0, 1000],
      [2, 1000, 480],
      [9, 1480, 1000],
    ]);
  });

  test("stored markers on an old recording map to the exact export chapter picture and round-trip", () => {
    const oldItems: PlaybackItem[] = Array.from({ length: 12 }, (_, i) => ({
      seq: i,
      baseMs: i * 1000,
      durationMs: 1000,
      storedDurationMs: 966,
    }));
    // Mark recorded at start of GOP 10 on alpha.18 stored axis (10 * 966 = 9660) stands at 10,000 ms (matching OutputClock::file_ms(10, 0)).
    expect(storedToPlaybackMs(oldItems, 10 * 966)).toBe(10_000);
    expect(storedToPlaybackMs(oldItems, 10 * 966 + 500)).toBe(10_500);
    // Placing a new mark at 10,500 ms during preview stores 10,160 ms, which maps right back to 10,500 ms.
    const storedBack = playbackToStoredMs(oldItems, 10_500);
    expect(storedBack).toBe(10 * 966 + 500);
    expect(storedToPlaybackMs(oldItems, storedBack)).toBe(10_500);
    // End of an old Take maps to the stored end without cutting playback short.
    expect(playbackToStoredMs(oldItems, 11_999)).toBe(12 * 966);
    expect(playbackToStoredMs(oldItems, 11_592)).toBeLessThan(12 * 966);

    // New recordings (storedDurationMs === durationMs) are an exact identity.
    const newItems: PlaybackItem[] = Array.from({ length: 12 }, (_, i) => ({
      seq: i,
      baseMs: i * 1000,
      durationMs: 1000,
      storedDurationMs: 1000,
    }));
    for (const ms of [0, 350, 5000, 10_500, 11_999]) {
      expect(storedToPlaybackMs(newItems, ms)).toBe(ms);
      expect(playbackToStoredMs(newItems, ms)).toBe(ms);
    }
  });

  test("TakePlayer, ExportPrep, CaptureEdit, and LibraryPlayer pass slot lengths and real durations", () => {
    const player = readFileSync(new URL("../src/components/modules/Viewport/TakePlayer.tsx", import.meta.url), "utf8");
    expect(player).toContain("fetchFragment(transport, kind, item.seq, item.baseMs, item.durationMs)");
    const exportPrep = readFileSync(new URL("../src/components/modes/ExportPrep.tsx", import.meta.url), "utf8");
    expect(exportPrep).toContain("plan={plan().items}");
    expect(exportPrep).toContain("durationMs={plan().durationMs}");
    const capture = readFileSync(new URL("../src/components/modes/CaptureEdit.tsx", import.meta.url), "utf8");
    expect(capture).toContain("storedToPlaybackMs(plan, m.positionMs)");
    expect(capture).toContain("playbackToStoredMs(plan, playheadMs())");
    const libPlayer = readFileSync(new URL("../src/components/library/LibraryPlayer.tsx", import.meta.url), "utf8");
    expect(libPlayer).toContain("storedToPlaybackMs(planItems, clamped)");
    expect(libPlayer).toContain("playbackToStoredMs(planItems, ms)");
  });

  test("Segment list and Export-Prep view models use real Take durations, convert old marker times with storedToPlaybackMs, and guard running/stale entries", () => {
    const project = structuredClone(demoProject);
    const oldItems = Array.from({ length: 60 }, (_, seq) => ({
      seq,
      baseMs: seq * 1000,
      durationMs: 1000,
      storedDurationMs: 967,
    }));
    project.recordingTakeId = 4;
    project.segments = [
      {
        ...project.segments[0],
        id: 1,
        label: "Intro",
        takes: [
          {
            ...project.segments[0].takes[0],
            id: 1,
            segmentId: 1,
            state: "active",
            durationMs: 58_020,
            bufferRange: { firstGopIndex: 0, lastGopIndex: 59, startTimestampMs: 0, endTimestampMs: 59_000 },
            markers: [
              {
                id: 501,
                takeId: 1,
                positionMs: 29_010, // stored axis midpoint (30 * 967ms) -> 30,000ms on real axis
                type: "flag",
                label: "Halfway",
                createdAt: "2026-05-26T00:00:00.000Z",
                modifiedAt: "2026-05-26T00:00:00.000Z",
              },
            ],
          },
          {
            ...project.segments[0].takes[0],
            id: 2,
            segmentId: 1,
            state: "active",
            durationMs: 11_604,
            bufferRange: { firstGopIndex: 60, lastGopIndex: 71, startTimestampMs: 60_000, endTimestampMs: 71_000 },
            markers: [],
          },
          {
            ...project.segments[0].takes[0],
            id: 3,
            segmentId: 1,
            state: "alternative",
            durationMs: 5_000,
            bufferRange: { firstGopIndex: 72, lastGopIndex: 76, startTimestampMs: 72_000, endTimestampMs: 76_000 },
            markers: [],
          },
          {
            ...project.segments[0].takes[0],
            id: 4,
            segmentId: 1,
            state: "active",
            durationMs: 4_000,
            bufferRange: { firstGopIndex: 77, lastGopIndex: 80, startTimestampMs: 77_000, endTimestampMs: 80_000 },
            markers: [],
          },
        ],
      },
    ];
    const realDurations = {
      1: {
        durationMs: 60_000,
        firstGopIndex: 0,
        lastGopIndex: 59,
        storedDurationMs: 58_020,
        items: oldItems,
      },
      // Stale entry for Take 2 (wrong lastGopIndex) must be ignored.
      2: {
        durationMs: 12_000,
        firstGopIndex: 60,
        lastGopIndex: 70,
        storedDurationMs: 11_604,
      },
      // Entry for running Take 4 must never be used while Take 4 is recording.
      4: {
        durationMs: 9_000,
        firstGopIndex: 77,
        lastGopIndex: 80,
        storedDurationMs: 4_000,
      },
    };

    const tiles = takeTiles(project, 1, realDurations);
    expect(tiles.map((t) => [t.takeId, t.dur, t.durMs])).toEqual([
      [1, fmtClock(60_000), 60_000],
      [2, fmtClock(11_604), 11_604],
      [3, fmtClock(5_000), 5_000],
      [4, fmtClock(4_000), 4_000],
    ]);

    const lanes = exportLanes(project, realDurations);
    expect(lanes[0].markers[0].time).toBe(fmtChapter(30_000));
    expect(lanes[0].dur).toBe(fmtChapter(60_000 + 11_604 + 4_000));
    expect(totalOutputMs(project, realDurations)).toBe(60_000 + 11_604 + 4_000);
    expect(project.segments[0].takes[0].durationMs).toBe(58_020);
  });
});
