import { describe, expect, test } from "bun:test";
import golden from "./fixtures/delay-lookback.json";
import { parseRequest, parseReply, type Reject, type Request, type Reply, type Target } from "../src/types/delayLoop";
import { stageBytes, stageThumb, StageHttpError } from "../src/ipc/delayLoop";
import { createStage, type StageIO, type StageStatus } from "../src/lib/delayStage";
import { createPublicPlayback } from "../src/lib/publicPlayback";
import { createTiles, createWallClock, glide, paintStrip, stripLayout } from "../src/lib/delayFilmstrip";

const ready = golden.replies[1] as Extract<Reply, { kind: "replay_window" }>;
const plan = ready.plan!, replay = ready.target, live = golden.requests[0].target as Target;
// Live Delay starts a new decoder at its own preroll, unlike replay's stable origin.
const liveRows = plan.stage.rows.map((row, i) => ({ ...row, n: i + 1,
  v_start_ms: row.v_start_ms - 1000, a_start_ms: row.a_start_ms - 1000,
  v_end_ms: row.v_end_ms - 1000, a_end_ms: row.a_end_ms - 1000,
  video_pts_ms: row.video_pts_ms.map(t => t - 1000) }));
const idle = { ...live, reader: null, revision: "0" };
const settle = () => new Promise<void>(resolve => setImmediate(resolve));
const signal = new AbortController().signal;

describe("golden replay wire", () => {
  test("every literal variant round-trips without coercion", () => {
    for (const r of golden.requests) expect(parseRequest(r)).toEqual(r);
    for (const r of golden.replies) expect(parseReply(r)).toEqual(r);
    expect(ready.bounds.axis.fence).toMatchObject({ ring_generation: "0", publisher_epoch: "9007199254740993", codec_epoch: "18446744073709551615" });
  });
  test("required nulls, exact nested keys, unique visible IDs and the hard wall", () => {
    const frames = golden.requests[6], pending = golden.replies[2];
    const { visible_ms, ...omitted } = golden.requests[3];
    const { plan: missing, ...withoutPlan } = pending;
    expect([visible_ms, missing]).toEqual([null, null]);
    for (const r of [omitted, { ...frames, generation: 0 }, { ...frames, basis_plan_id: null }, { ...frames, visible: [] },
      { ...frames, visible: [{ seq: "1" }, { seq: "1" }] }, { ...frames, visible: [{ seq: "1", extra: 0 }] },
      { ...frames, visible: Array.from({ length: 13 }, (_, i) => ({ seq: String(i) })) },
      { ...golden.requests[1], switch_id: "A".repeat(32) }]) expect(() => parseRequest(r)).toThrow();
    for (const r of [withoutPlan, { ...ready, extra: false }, { ...ready, plan: { ...plan, stage: null } },
      { ...ready, bounds: { ...ready.bounds, keys: Array(91).fill(ready.bounds.keys[0]) } },
      { ...ready, bounds: { ...ready.bounds, oldest_ms: 21999 } }, { ...ready, bounds: { ...ready.bounds, safe_end_ms: 22001 } },
      { ...ready, plan: { ...plan, range: { ...plan.range, end_ms: 22001 } } }]) expect(() => parseReply(r)).toThrow();
  });
});
const headers = { "content-type": "image/jpeg", "cache-control": "no-store", "x-rf-proto": "1", "x-rf-plan": plan.plan_id,
  "x-rf-seq": plan.target_seq, "x-rf-generation": "9", "x-rf-pts-ms": "12000" };
test("thumbnail routes, headers and streamed body bounds; non-200 media has typed status", async () => {
  let url = "", size = 65536, h = { ...headers };
  const io = { windows: false, async fetch(path: string) {
    url = path;
    return new Response(new ReadableStream({ start(c) { c.enqueue(new Uint8Array(size)); c.close(); } }), { headers: h });
  } };
  const read = () => stageThumb(io, signal, replay, plan.plan_id, "9", plan.target_seq);
  expect((await read()).bytes.length).toBe(65536);
  const route = `/stage/v1/${replay.reader}/2/${plan.plan_id}/9/thumb/${plan.target_seq}`;
  expect(url).toBe(`rfcache://localhost${route}`);
  io.windows = true; size = 1; expect((await read()).ptsMs).toBe(12000);
  expect(url).toBe(`http://rfcache.localhost${route}`);
  for (const n of [0, 65537]) { size = n; await expect(read()).rejects.toThrow(); }
  size = 1;
  for (const key of Object.keys(headers)) { h = { ...headers, [key]: "wrong" }; await expect(read()).rejects.toThrow(); }
  for (const pts of ["-1", "2.5", "012", "9007199254740993"]) {
    h = { ...headers, "x-rf-pts-ms": pts }; await expect(read()).rejects.toThrow();
  }
  io.fetch = async () => new Response(null, { status: 410 });
  await expect(stageBytes(io, signal, replay, plan, "v", null, new Uint8Array(1))).rejects.toEqual(new StageHttpError(410));
});

function ranges(start = 0, end = 0) { return { length: +(end > start), start: () => start, end: () => end }; }
function bench(plain = false) {
  const requests: Request[] = [], ops: string[] = [], statuses: StageStatus[] = [];
  const deadlines = new Map<() => void, number>();
  let now = 0, id = 0, owner: Target = idle, updating = false, ordinal = 0;
  const opts = { duration: 1000, skew: 0, safeEnd: 21000, oldest: 1000, wall: 11200, reject: undefined as Reject | undefined, entry: false, hold: false, evicted: false, gone: 0, silent: false, pending: false, blockReturn: false, rejectReturn: undefined as Reject | undefined, anchored: false };
  let finishEntry: () => void, finishSeek: () => void;
  function advance(ms: number) {
    now += ms;
    for (const [fire, at] of deadlines) if (at <= now) { deadlines.delete(fire); fire(); }
  }
  class Buffer extends EventTarget {
    buffered = ranges(); updating = false; mode = "sequence";
    constructor(readonly name: string) { super(); }
    update(change: () => void) {
      if (updating) throw new Error("overlapping writers");
      updating = this.updating = true;
      queueMicrotask(() => { change(); updating = this.updating = false; this.dispatchEvent(new Event("updateend")); });
    }
    appendBuffer(bytes: Uint8Array) {
      const n = bytes[0]; ops.push(`append ${this.name} ${n}`);
      const duration = owner.reader === replay.reader ? opts.duration / 1000 : 1;
      const skew = owner.reader === replay.reader && this.name === "a" ? opts.skew / 1000 : 0;
      this.update(() => { if (n !== 255) this.buffered = ranges(this.buffered.length ? this.buffered.start() : n * duration + skew,
        (n + 1) * duration + skew); });
    }
    remove(_: number, end: number) {
      ops.push(`remove ${this.name} ${end}`);
      this.update(() => { this.buffered = ranges(end, this.buffered.end()); });
    }
  }
  class Source extends EventTarget {
    sourceBuffers: Buffer[] = [];
    addSourceBuffer(mime: string) {
      const b = new Buffer(mime.startsWith("video") ? "v" : "a"); this.sourceBuffers.push(b); return b;
    }
    removeSourceBuffer(b: Buffer) { this.sourceBuffers.splice(this.sourceBuffers.indexOf(b), 1); }
  }
  class Video extends EventTarget {
    source = new Source(); muted = false; paused = true; rate = 1; t = 0;
    callback?: VideoFrameRequestCallback;
    set src(_: string) { queueMicrotask(() => this.source.dispatchEvent(new Event("sourceopen"))); }
    get buffered() { return this.source.sourceBuffers[0].buffered; }
    set currentTime(t: number) { ops.push(`seek ${t} ${!!this.callback}`); this.t = t; }
    get currentTime() { return this.t; }
    set playbackRate(rate: number) { ops.push(`rate ${rate} ${this.muted}`); this.rate = rate; }
    get playbackRate() { return this.rate; }
    pause() { this.paused = true; }
    async play() { this.paused = false; }
    requestVideoFrameCallback(cb: VideoFrameRequestCallback) { this.callback = cb; return 1; }
    cancelVideoFrameCallback() { this.callback = undefined; }
    removeAttribute() {}
    load() {}
    present(t = this.t) {
      this.t = t;
      const cb = this.callback; this.callback = undefined;
      cb?.(now, { mediaTime: t, presentedFrames: ++ordinal, presentationTime: now } as VideoFrameCallbackMetadata);
    }
  }
  const videos: Video[] = [];
  const io: StageIO = {
    windows: false, now: () => now, timer(ms, cb) {
      const fire = () => cb(); deadlines.set(fire, now + ms); return () => deadlines.delete(fire);
    }, supports: () => true,
    create() {
      const video = new Video(); videos.push(video);
      return { video, source: video.source, url: "blob:fake", release() { ops.push("released"); } } as unknown as ReturnType<StageIO["create"]>;
    },
    async fetch(url) {
      if (url.endsWith("/health")) return new Response(null, { status: 204, headers: { "x-rf-proto": "1" } });
      const [reader, , id, , track, seq] = url.split("/delay/v1/")[1].split("/");
      if (reader !== owner.reader) throw new Error("unowned");
      if (reader === replay.reader && opts.gone > 0) { opts.gone--; return new Response(null, { status: 410 }); }
      const n = !seq ? 255 : reader === replay.reader ? Number(seq) : Number(BigInt(seq) - BigInt(plan.first_seq));
      return new Response(new Uint8Array([n]), { headers: { "x-rf-proto": "1", "x-rf-plan": id, "cache-control": "no-store",
        "content-type": track === "v" ? "video/mp4" : "audio/mp4", ...(seq ? { "x-rf-seq": seq } : {}) } });
    },
  };
  function snapshot(): Reply {
    return { kind: "snapshot", mode: "stage", target: owner, node_ms: now, configured_delay_ms: 12000,
      ...(opts.anchored ? { anchor_seq: "7", anchor_axis: plan.range.axis } : {}), buffer_sufficient: true, completed_start_ms: 22200, edge_pts_ms: 23200, edge_arrival_ms: now, consecutive_underruns: 0,
      state: { kind: "ready", plan: { ...plan, planned_target_ms: 11200, stage: { ...plan.stage, origin_ms: 10000, rows: liveRows },
        range: { ...plan.range, start_ms: 10000, end_ms: 14000 },
        plan_id: String(++id), expires_node_ms: now + 1000 } } };
  }
  function windowReply(cursor: number): Reply {
    const { duration, skew, safeEnd } = opts;
    const first = Math.floor(cursor / duration) - 1;
    const rows = Array.from({ length: Math.min(12, Math.floor((Math.min(safeEnd, cursor + 4000) - skew) / duration) - first) }, (_, i) => {
      const start = (first + i) * duration;
      return { seq: String(first + i), n: first + i + 1, v_start_ms: start, v_end_ms: start + duration,
        a_start_ms: start + skew, a_end_ms: start + duration + skew,
        video_pts_ms: Array.from({ length: duration * 30 / 1000 }, (_, j) => start + Math.round(j * 1000 / 30)) };
    });
    return { ...ready, node_ms: now, cursor_ms: cursor, bounds: { ...ready.bounds, oldest_ms: opts.oldest, safe_end_ms: safeEnd },
      plan: opts.pending ? null : {
        ...plan, plan_id: String(++id), range: { ...plan.range, start_ms: first * duration, end_ms: rows.at(-1)!.a_end_ms },
        first_seq: rows[0].seq, target_seq: rows[1].seq, last_seq: rows.at(-1)!.seq, planned_target_ms: cursor,
        expires_node_ms: now + 1000, stage: { ...plan.stage, origin_ms: 0, rows },
      } };
  }
  const port = { async step(r: Request): Promise<Reply> {
    requests.push(parseRequest(r));
    switch (r.op) {
      case "clock": return { kind: "clocked", node_ms: now };
      case "start": {
        const revision = String(BigInt(r.target.revision) + 1n);
        owner = { ...live, revision, reader: `${live.reader!.split("-")[0]}-${revision}` };
        return snapshot();
      }
      case "query": return snapshot();
      case "feedback": return { kind: "accepted", target: owner, node_ms: now, drift_ms: null };
      case "look_back":
        if (!opts.reject) owner = replay;
        if (opts.entry) await new Promise<void>(r => { finishEntry = r; });
        if (opts.reject) return { kind: "rejected", reason: opts.reject };
        return windowReply(r.cursor_ms);
      case "replay_window":
        if (opts.hold) await new Promise<void>(r => { finishSeek = r; });
        return opts.evicted ? { kind: "replay_lost", target: replay, reason: "evicted" } : windowReply(r.cursor_ms);
      case "return_live":
        if (opts.blockReturn) return new Promise(() => {});
        if (opts.rejectReturn) return { kind: "rejected", reason: opts.rejectReturn };
        owner = { ...live, revision: "3", reader: `${"1".repeat(32)}-3` }; return snapshot();
      case "replay_bounds": return { kind: "replay_bounds", target: owner, node_ms: now, bounds: { ...ready.bounds, oldest_ms: opts.oldest, wall_ms: opts.wall } };
      case "frames": return { kind: "frames_set", target: r.target, generation: r.generation };
      case "stop": case "cancel_switch":
        owner = { ...idle, revision: String(BigInt(owner.revision) + 1n) };
        return { kind: "stopped", target: owner };
      default: throw new Error(r.op);
    }
  } };
  const show = (s: StageStatus) => statuses.push(s);
  const player = (plain ? createStage(port, idle, 12000, io, show) :
    createPublicPlayback(port, idle, 12000, io, show, () => opts.silent)) as ReturnType<typeof createPublicPlayback>;
  async function start() {
    await player.tick(); await settle();
    videos[0].present(1.2); videos[0].present(1.233);
    expect(statuses.at(-1)).toBe("playing");
  }
  // Half a second of steady frames ends the start-up allowance.
  function establish(video = videos[0]) {
    for (let i = 1; i <= 5; i++) { advance(100); video.present(1.233 + i / 10); }
  }
  return { requests, statuses, player, io, port, videos, advance, ops, opts, start, establish,
    entry: () => finishEntry(), seek: () => finishSeek(), count: (op: string) => requests.filter(r => r.op === op).length };
}

test("stage_is_stage: untouched Live Delay has identical requests, feedback, media and teardown", async () => {
  const a = bench(true), b = bench();
  for (const t of [a, b]) { await t.start(); await t.player.tick(); await settle(); await t.player.stop(); }
  expect(b.requests).toEqual(a.requests); expect(b.ops).toEqual(a.ops); expect(b.statuses).toEqual(a.statuses);
});
test("tucking before the first tile revokes demand immediately, even on Live Delay", async () => {
  const b = bench(); await b.start(); b.player.toggleFrames(); b.player.toggleFrames();
  expect(b.requests.at(-1)).toMatchObject({ op: "frames", target: live, basis_plan_id: null, visible: [] });
  await settle(); await b.player.tick();
  expect(b.count("frames")).toBe(1); expect(b.player.frames()).toBe(false);
});
test("Live during entry consumes exactly the won successor without a second start", async () => {
  const b = bench(); await b.start(); b.opts.entry = true;
  b.player.rewind10s(); await settle(); b.player.returnLive(); b.entry(); await settle();
  expect(b.requests.find(r => r.op === "look_back")).toMatchObject({ cursor_ms: 1200, target: live });
  const switches = b.requests.filter(r => "switch_id" in r);
  expect(switches[1]).toMatchObject({ op: "return_live", target: replay });
  expect(new Set(switches.map(r => r.switch_id)).size).toBe(2);
  expect(b.count("start")).toBe(1); expect(b.count("stop")).toBe(0);
  expect(b.videos).toHaveLength(2); expect(b.statuses).not.toContain("stopped");
  await b.player.stop(); expect(b.requests.at(-1)).toMatchObject({ op: "stop", target: { revision: "3" } });
});
test("a first player that fails after Look-Back goes on from the same moment, and does not hold a new one", async () => {
  const b = bench(); b.opts.anchored = true; await b.start();
  b.player.rewind10s(); await settle(); b.player.returnLive(); await settle();
  expect(b.videos).toHaveLength(3); expect(b.count("start")).toBe(1);
  b.videos[2].dispatchEvent(new Event("error")); // Before it has shown a single picture.
  b.advance(250); await b.player.tick(); await settle();
  expect(b.requests.filter(r => r.op === "start").at(-1)).toMatchObject({ delay_ms: 12000, anchor: "held", from: { seq: "7", axis: plan.range.axis, play: true } });
  expect(b.count("start")).toBe(2); await b.player.stop();
});
test("uncertain teardown and return timeout cancel the exact predecessor and nonce", async () => {
  for (const entering of [true, false]) {
    const b = bench(); await b.start(); b.opts.entry = entering; b.opts.blockReturn = !entering;
    b.player.rewind10s(); await settle();
    if (entering) await b.player.stop();
    else { b.player.returnLive(); b.advance(1000); }
    const r = b.requests.find(
      (req): req is Extract<Request, { op: "look_back" | "return_live" }> =>
        req.op === (entering ? "look_back" : "return_live"),
    )!;
    expect(b.requests.at(-1)).toEqual({ op: "cancel_switch", target: r.target, switch_id: r.switch_id });
    if (entering) { b.entry(); await settle(); expect(b.videos).toHaveLength(1); }
  }
});
test("paused in-place seek resets both tracks, primes in-range, verifies callback, and preempts a pending seek", async () => {
  const b = bench(); await b.start(); b.player.togglePause(); await settle();
  const video = b.videos[1]; video.present(); expect(b.player.shield()).toBe(false);
  b.ops.length = 0; b.player.scrubTo(5200); await settle();
  expect(b.videos).toHaveLength(2);
  expect(b.ops.slice(0, 11)).toEqual(["rate 1 true", "remove v Infinity", "remove a Infinity", "append v 255", "append a 255",
    "append v 4", "append a 4", "append v 5", "append a 5", "seek 4 false", "seek 5.2 true"]);
  video.present(5); expect(b.player.shield()).toBe(true);
  video.present(5.201); expect(b.player.shield()).toBe(false); expect(video.paused).toBe(true);
  b.opts.hold = true; b.player.scrubTo(6100); b.player.returnLive(); await settle();
  expect(b.count("return_live")).toBe(1); b.seek(); await settle(); expect(b.videos).toHaveLength(3);
  expect(b.player.mode()).toBe("live");
});
test("slow rate changes mute first, scale the watchdog, then restore sound only on verified playback", async () => {
  for (const silent of [true, false]) {
    const b = bench(); await b.start(); b.opts.silent = silent; b.player.setSpeed(.25); await settle();
    const video = b.videos[1]; video.present(); b.advance(400); video.present(11.267);
    expect(b.player.mode()).toBe("replay"); expect(video.muted).toBe(true);
    b.player.setSpeed(.5); video.present(11.3); expect(video.muted).toBe(true);
    b.player.setSpeed(1); expect(video.muted).toBe(true); video.present(11.333); expect(video.muted).toBe(silent);
    expect(b.ops.filter(o => o.startsWith("rate"))).toEqual(["rate 0.25 true", "rate 0.5 true", "rate 1 true"]);
  }
});
test("eviction shields immediately; 410 renews once and repeated failure returns cleanly", async () => {
  for (const n of [0, 1, 2]) {
    const b = bench(); await b.start(); b.opts.gone = n; b.player.rewind10s(); await settle();
    if (!n) { b.opts.evicted = true; await b.player.tick(); await settle(); }
    expect(b.count("replay_window")).toBe(1);
    expect(b.count("return_live")).toBe(n === 1 ? 0 : 1);
    if (n !== 1) expect(b.player.notice()).toBe("That moment has passed. Returning to Live.");
  }
});
test("pending window retries while paused; a hung renewal cannot extend the lease", async () => {
  const b = bench(); await b.start(); b.opts.pending = true; b.player.togglePause(); await settle();
  expect(b.videos).toHaveLength(1); b.opts.pending = false; b.advance(250); await b.player.tick(); await settle();
  expect(b.videos).toHaveLength(2); b.videos[1].present(); b.opts.hold = true; void b.player.tick();
  b.advance(1000); expect(b.count("return_live")).toBe(1);
});
test("untouched shortcut returns at entry wall; deliberate slow motion takes over", async () => {
  for (const deliberate of [false, true]) {
    const b = bench(); await b.start(); b.player.rewind10s(); await settle();
    const video = b.videos[1]; video.present();
    if (deliberate) b.player.setSpeed(.5);
    for (let i = 1; i <= 50; i++) {
      b.advance(200); video.present(1.2 + i * .2);
      if (i < 50) { await b.player.tick(); await settle(); expect(b.count("return_live")).toBe(0); }
    }
    expect(b.count("return_live")).toBe(deliberate ? 0 : 1);
  }
});
test("a speed change may stay silent for a moment or report an odd time, but not for longer than a second", async () => {
  for (const chosen of [false, true]) {
    const b = bench(); await b.start(); b.player.toggleFrames(); await settle(); b.player.scrubTo(5000); await settle();
    const video = b.videos[1]; video.present();
    if (chosen) { b.player.choose(false); b.player.playPart({ start_ms: 5000, end_ms: 8000 }); await settle(); video.present(); }
    else b.player.togglePause();
    b.advance(33); video.present(5.033);
    // A frame already on its way, a moment between two frames, one just before the last, then nothing for a while.
    b.player.setSpeed(.5); video.present(5.067); video.present(5.08); video.present(5.033); expect(b.player.mode()).toBe("replay");
    for (let i = 0; i < 3; i++) { b.advance(250); await b.player.tick(); await settle(); }
    expect(b.player.mode()).toBe("replay"); expect(b.player.shield()).toBe(false);
    video.present(5.1); expect(b.player.cursor()).toBe(5100);
    // A second after the change, the usual limits are back.
    b.advance(260); video.present(5.133); video.present(5.15); expect(b.player.mode()).toBe("returning"); await settle(); await b.player.stop();

    const c = bench(); await c.start(); c.player.toggleFrames(); await settle(); c.player.scrubTo(5000); await settle();
    c.videos[1].present(); c.player.togglePause(); c.player.setSpeed(.25);
    for (let i = 0; i < 4; i++) { c.advance(250); if (c.player.mode() === "replay") await c.player.tick(); await settle(); }
    expect(c.player.mode()).not.toBe("replay"); await c.player.stop();
  }
});
test("manual pause renews every 250 ms, warns at 55 s and returns at 60 s", async () => {
  const b = bench(); await b.start(); b.player.rewind10s(); await settle(); b.videos[1].present(); b.player.togglePause();
  for (let i = 1; i <= 240; i++) {
    b.advance(250); await b.player.tick();
    if (i === 219) expect(b.player.notice()).toBe("");
    if (i === 220) expect(b.player.notice()).toBe("Returning to Live in 5 seconds");
    if (i < 240) expect(b.count("return_live")).toBe(0);
  }
  expect(b.count("replay_window")).toBe(239); expect(b.count("return_live")).toBe(1);
});

test("a chosen part repeats from its start without putting off the return to Live", async () => {
  const b = bench(); await b.start(); b.player.toggleFrames(); await settle(); b.player.scrubTo(5000); await settle();
  const video = b.videos[1]; video.present();
  b.player.choose(false); b.player.playPart({ start_ms: 5000, end_ms: 7000 }); await settle(); video.present();
  expect(b.player.paused()).toBe(false); expect(b.player.choosing()).toBe(true);
  let repeats = 0;
  for (let at = 0; at < 60_000 && b.player.mode() === "replay"; at += 100) {
    b.advance(100); if (b.player.mode() !== "replay") break;
    video.present(Math.round((video.t + 0.1) * 10) / 10);
    expect(b.player.cursor()).toBeLessThan(7001);
    expect(b.player.shield()).toBe(false);
    if (b.player.jumping()) {
      expect(b.player.cursor()).toBe(5000);
      repeats++;
      video.present();
      expect(b.player.jumping()).toBe(false);
    }
    if (at % 200 === 0) await b.player.tick();
    await settle();
  }
  expect(repeats).toBeGreaterThan(20);
  expect(b.count("return_live")).toBe(1); expect(b.player.choosing()).toBe(false); await b.player.stop();
});
test("a buffered chosen part up to 12 seconds repeats in place without emptying buffers, seeking windows, changing speed or shielding", async () => {
  for (const part of [{ start_ms: 5000, end_ms: 11_000 }, { start_ms: 5000, end_ms: 17_000 }]) {
    const b = bench(); await b.start(); b.opts.skew = 20; b.player.toggleFrames(); await settle();
    b.player.scrubTo(part.start_ms); await settle();
    const video = b.videos[1]; video.present();
    b.player.choose(false); b.player.playPart(part); await settle(); video.present();
    video.present(part.start_ms / 1000 + 0.1);
    expect(video.muted).toBe(false);
    let repeats = 0, opsAtFirstRepeat = 0, seekWindowsBefore = 0;
    for (let step = 0; step < 400 && repeats < 3; step++) {
      b.advance(100);
      const next = Math.round((video.t + 0.1) * 10) / 10;
      video.present(next);
      if (b.player.jumping()) {
        expect(b.player.shield()).toBe(false);
        expect(b.player.cursor()).toBe(part.start_ms);
        expect(video.paused).toBe(false);
        expect(video.muted).toBe(false);
        if (repeats === 0) {
          opsAtFirstRepeat = b.ops.length;
          seekWindowsBefore = b.requests.filter(r => r.op === "replay_window" && r.seek).length;
        }
        // A stray pre-loop frame racing the seek is ignored; the frame at the part start clears the jump.
        video.present(part.end_ms / 1000);
        expect(b.player.jumping()).toBe(true);
        video.present(part.start_ms / 1000);
        expect(b.player.jumping()).toBe(false);
        expect(b.player.cursor()).toBe(part.start_ms);
        repeats++;
      }
      if (step % 2 === 0) await b.player.tick();
      await settle();
    }
    expect(repeats).toBe(3);
    const afterFirst = b.ops.slice(opsAtFirstRepeat);
    expect(afterFirst.filter(op => op.startsWith("remove"))).toEqual([]);
    expect(afterFirst.filter(op => op.startsWith("append"))).toEqual([]);
    expect(afterFirst.filter(op => op.startsWith("rate"))).toEqual([]);
    expect(afterFirst.filter(op => op.startsWith("seek"))).toEqual(["seek 5 true", "seek 5 true"]);
    expect(b.requests.filter(r => r.op === "replay_window" && r.seek)).toHaveLength(seekWindowsBefore);
    b.player.returnLive(); await settle();
    expect(b.player.mode()).toBe("live");
    await b.player.stop();
  }
});
test("a repeat falls back to a full seek when the start was evicted or an in-buffer jump stalls", async () => {
  // Evicted start: 400 ms GOPs over 8 seconds exceed the 16-pair resident budget.
  const evicted = bench(); await evicted.start(); evicted.opts.duration = 400; evicted.opts.safeEnd = 21_000;
  evicted.player.toggleFrames(); await settle(); evicted.player.scrubTo(4000); await settle();
  const v1 = evicted.videos[1]; v1.present();
  evicted.player.choose(false); evicted.player.playPart({ start_ms: 4000, end_ms: 12_000 }); await settle(); v1.present();
  let fellBack = false;
  for (let step = 0; step < 90 && !fellBack; step++) {
    evicted.advance(100);
    v1.present(Math.round((v1.t + 0.1) * 10) / 10);
    if (evicted.player.shield()) { fellBack = true; expect(evicted.player.cursor()).toBe(4000); }
    if (step % 2 === 0) await evicted.player.tick();
    await settle();
  }
  expect(fellBack).toBe(true);
  await evicted.player.stop();

  // Stalled in-buffer jump: falls back to a full seek after 550 ms instead of dropping to Live.
  const stalled = bench(); await stalled.start(); stalled.player.toggleFrames(); await settle();
  stalled.player.scrubTo(5000); await settle();
  const v2 = stalled.videos[1]; v2.present();
  stalled.player.choose(false); stalled.player.playPart({ start_ms: 5000, end_ms: 7000 }); await settle(); v2.present();
  for (let i = 1; i <= 20; i++) {
    stalled.advance(100);
    v2.present(Math.round((v2.t + 0.1) * 10) / 10);
    if (stalled.player.jumping()) break;
    if (i % 2 === 0) await stalled.player.tick();
    await settle();
  }
  expect(stalled.player.jumping()).toBe(true);
  expect(stalled.player.shield()).toBe(false);
  stalled.advance(550); await settle();
  expect(stalled.player.mode()).toBe("replay");
  expect(stalled.player.jumping()).toBe(false);
  expect(stalled.player.shield()).toBe(true);
  expect(stalled.count("return_live")).toBe(0);
  v2.present(); expect(stalled.player.shield()).toBe(false); expect(stalled.player.cursor()).toBe(5000);
  await stalled.player.stop();
});
test("a player error in Look-Back gets a new player at the same place, and only one that shows nothing returns to Live", async () => {
  for (const part of [undefined, { start_ms: 5000, end_ms: 8000 }]) {
    const b = bench(); await b.start(); b.player.toggleFrames(); await settle(); b.player.scrubTo(6000); await settle();
    b.videos[1].present();
    if (part) { b.player.choose(false); b.player.playPart(part); await settle(); b.videos[1].present(); b.videos[1].present(5.1); }
    b.videos[1].dispatchEvent(new Event("error")); await settle();
    expect(b.count("return_live")).toBe(0); expect(b.player.shield()).toBe(true);
    expect(b.videos).toHaveLength(3); expect(b.videos[1].paused).toBe(true);
    b.videos[2].present(); expect(b.player.shield()).toBe(false);
    expect(b.player.cursor()).toBe(part ? 5000 : 6000); expect(b.videos[2].paused).toBe(!part);
    b.videos[2].dispatchEvent(new Event("error")); await settle(); expect(b.videos).toHaveLength(4);
    b.videos[3].dispatchEvent(new Event("error")); await settle();
    expect(b.count("return_live")).toBe(1); await b.player.stop();
  }
});
test("holding a handle never returns to Live, and letting go starts the full wait again", async () => {
  const b = bench(); await b.start(); b.player.togglePause(); await settle(); b.videos[1].present(); b.player.choose(true);
  const wait = async (ms: number) => { for (let i = 0; i < ms; i += 250) { b.advance(250); await b.player.tick(); await settle(); } };
  await wait(90_000);
  expect(b.count("return_live")).toBe(0); expect(b.player.notice()).toBe("");
  b.player.choose(false); await wait(59_500); expect(b.count("return_live")).toBe(0);
  await wait(500); expect(b.count("return_live")).toBe(1); await b.player.stop();
});

test("opening Frames waits behind the Stage query and the next tick waits for the peek", async () => {
  const b = bench(); await b.start();
  let releaseQuery!: () => void, releasePeek!: () => void;
  const step = b.port.step;
  b.port.step = async r => {
    const result = step(r);
    if (r.op === "query" && !releaseQuery) await new Promise<void>(resolve => { releaseQuery = resolve; });
    if (r.op === "replay_bounds" && !releasePeek) await new Promise<void>(resolve => { releasePeek = resolve; });
    return result;
  };
  const tick = b.player.tick(); await settle(); b.player.toggleFrames();
  expect(b.count("replay_bounds")).toBe(0);
  releaseQuery(); await tick; await settle(); expect(b.count("replay_bounds")).toBe(1);
  const next = b.player.tick(); await settle(); expect(b.count("query")).toBe(1);
  releasePeek(); await next; expect(b.count("query")).toBe(2);
  expect(b.statuses.at(-1)).toBe("playing"); await b.player.stop();
});

test("Home before bounds uses the oldest retained GOP; a rejected switch leaves Stage running", async () => {
  const b = bench(); await b.start(); b.opts.reject = "stale_plan"; b.opts.oldest = 7000;
  b.player.toggleFrames(); b.player.scrubBy(-Number.MAX_SAFE_INTEGER);
  expect(b.count("look_back")).toBe(0); expect(b.player.mode()).toBe("live");
  await settle();
  expect(b.requests.find(r => r.op === "look_back")).toMatchObject({ cursor_ms: 7000 });
  expect(b.player.mode()).toBe("live"); expect(b.player.shield()).toBe(false);
  expect(b.ops).not.toContain("released"); expect(b.videos[0].paused).toBe(false);
  await b.player.tick(); expect(b.count("query")).toBe(1);
  expect(b.count("cancel_switch") + b.count("stop")).toBe(0); await b.player.stop();
});

for (const reason of ["denied", "stale_view"] as const) {
  test(`Look-Back ${reason} stops without uncovering the predecessor`, async () => {
    const b = bench(); await b.start(); b.opts.entry = true; b.opts.reject = reason;
    b.player.togglePause(); await settle(); expect(b.player.shield()).toBe(true);
    b.entry(); await settle();
    expect(b.player.shield()).toBe(true); expect(b.statuses.at(-1)).toBe("stopped");
    expect(b.videos[0].paused && b.videos[0].muted).toBe(true); expect(b.ops).toContain("released");
    expect(b.requests.at(-1)).toEqual({ op: "stop", target: live });
    b.advance(1000); await b.player.tick(); await b.player.stop();
    expect(b.count("stop")).toBe(1); expect(b.count("query")).toBe(0);
    expect(b.statuses.at(-1)).toBe("stopped"); expect(b.player.shield()).toBe(true);
  });
}

for (const failure of ["entry rejected", "entry unanswered", "return rejected", "return unanswered"] as const) {
  test(`Look-Back with its ${failure} stays covered, gives the reader back once and returns to Live Delay`, async () => {
    const b = bench(), entry = failure.startsWith("entry"); await b.start(); b.establish();
    if (failure === "entry rejected") b.opts.reject = "unavailable";
    if (failure === "entry unanswered") b.opts.entry = true;
    b.opts.blockReturn = failure === "return unanswered";
    if (failure === "return rejected") b.opts.rejectReturn = "busy";
    b.player.rewind10s(); await settle();
    if (!entry) { b.videos[1].present(); b.player.returnLive(); await settle(); }
    if (failure.endsWith("unanswered")) { b.advance(1000); await settle(); }
    expect(b.player.mode()).toBe("live"); expect(b.statuses.at(-1)).toBe("warming"); expect(b.statuses).not.toContain("stopped");
    expect(b.count("cancel_switch") + b.count("stop")).toBe(1);
    expect(b.videos.every(v => v.paused && v.muted)).toBe(true);
    const videos = b.videos.length; b.advance(4999); await b.player.tick(); await settle(); expect(b.videos).toHaveLength(videos);
    b.opts.entry = false; b.opts.reject = undefined;
    b.advance(1); await b.player.tick(); await settle();
    expect(b.count("start")).toBe(2); expect(b.videos).toHaveLength(videos + 1);
    const video = b.videos.at(-1)!; video.present(1.2); video.present(1.233);
    expect(b.statuses.at(-1)).toBe("playing"); expect(b.player.shield()).toBe(false); expect(b.player.delay).toBe(12000);
    await b.player.stop();
  });
}

test("a retiring Stage watchdog cannot cover a winning Look-Back or disable controls", async () => {
  const b = bench(); await b.start(); b.establish(); b.opts.entry = true;
  b.player.rewind10s(); await settle(); b.advance(250);
  expect(b.ops).toContain("released"); expect(b.player.mode()).toBe("entering");
  expect(b.statuses).not.toContain("warming"); expect(b.player.shield()).toBe(true);
  b.entry(); await settle(); expect(b.player.shield()).toBe(true);
  const before = b.statuses.length;
  b.videos[1].present();
  expect(b.statuses.slice(before)).toEqual(["playing"]); expect(b.player.shield()).toBe(false);
  expect(b.player.frames()).toBe(true); expect(b.player.mode()).toBe("replay");
  b.player.togglePause(); expect(b.videos[1].paused).toBe(true);
  await b.player.stop();
});

test("entering Look-Back from a start that has just appeared keeps the entry covered", async () => {
  const b = bench(); await b.start(); b.opts.entry = true;
  b.player.rewind10s(); await settle(); b.advance(250);
  expect(b.player.mode()).toBe("entering"); expect(b.player.shield()).toBe(true);
  expect(b.statuses).not.toContain("warming");
  b.entry(); await settle(); b.videos[1].present();
  expect(b.player.mode()).toBe("replay"); expect(b.player.shield()).toBe(false);
  expect(b.videos[0].paused && b.videos[0].muted).toBe(true); await b.player.stop();
});

test("a slow return from Look-Back keeps its one new player and says it is starting", async () => {
  const b = bench(); await b.start(); b.player.rewind10s(); await settle(); b.videos[1].present();
  b.player.returnLive(); await settle();
  for (let i = 0; i < 6; i++) { b.advance(250); await b.player.tick(); await settle(); }
  expect(b.videos).toHaveLength(3); expect(b.count("start")).toBe(1);
  expect(b.statuses.at(-1)).toBe("warming"); expect(b.player.warmup()).toBeUndefined();
  for (let i = 0; i <= 6; i++) { b.advance(100); b.videos[2].present(b.videos[2].currentTime + (i ? 0.1 : 0)); }
  expect(b.statuses.at(-1)).toBe("playing"); expect(b.videos).toHaveLength(3); await b.player.stop();
});

test("a recoverable rejection restores warming if Stage already lost its decoder", async () => {
  const b = bench(); await b.start(); b.establish(); b.opts.entry = true; b.opts.reject = "busy";
  b.player.togglePause(); await settle(); b.advance(250); b.entry(); await settle();
  expect(b.player.mode()).toBe("live"); expect(b.statuses.at(-1)).toBe("warming");
  expect(b.count("stop")).toBe(0); await b.player.stop();
});

test("tuck discards Live history and reopening defers ArrowLeft and Home until fresh bounds", async () => {
  for (const [delta, expected] of [[-1000, 12000], [-Number.MAX_SAFE_INTEGER, 6000]]) {
    const b = bench(); await b.start(); b.player.toggleFrames(); await settle();
    expect(b.player.bounds()?.oldest_ms).toBe(1000);
    b.player.toggleFrames(); expect(b.player.bounds()).toBeUndefined();
    b.opts.oldest = 6000; b.opts.wall = 13000;
    b.player.toggleFrames(); b.player.scrubBy(delta); expect(b.count("look_back")).toBe(0);
    await settle(); expect(b.requests.find(r => r.op === "look_back")).toMatchObject({ cursor_ms: expected });
    await b.player.stop();
  }
});

test("preroll supplies AAC coverage at a target IDR and WebKit placement differs from final seek", async () => {
  const b = bench(); await b.start(); b.opts.skew = 20; b.ops.length = 0;
  b.player.scrubTo(5000); await settle();
  expect(b.ops).toContain("append v 4"); expect(b.ops).toContain("append a 4");
  expect(b.ops.filter(o => o.startsWith("seek"))).toEqual(["seek 4.02 false", "seek 5 true"]);
  b.videos[1].present(); expect(b.player.shield()).toBe(false); await b.player.stop();
});

test("renewing metadata cannot shield a hung init or fragment GET for more than one second", async () => {
  for (const path of ["/init/v", "/frag/a/"]) {
    const b = bench(); await b.start(); const fetch = b.io.fetch;
    let hung: AbortSignal | undefined;
    b.io.fetch = (url, init) => {
      if (url.includes(replay.reader!) && url.includes(path)) { hung = init.signal!; return new Promise(() => {}); }
      return fetch(url, init);
    };
    b.player.togglePause(); await settle(); expect(hung?.aborted).toBe(false);
    for (let i = 0; i < 3; i++) { b.advance(250); await b.player.tick(); }
    expect(b.count("return_live")).toBe(0); b.advance(250); await settle();
    expect(hung?.aborted).toBe(true); expect(b.count("return_live")).toBe(1);
    await b.player.stop();
  }
});

test("a GET spanning two renewals finishes and subsequent reads use the latest overlapping grant", async () => {
  const b = bench(); await b.start(); const fetch = b.io.fetch;
  const ids: string[] = []; let release!: () => void;
  b.io.fetch = async (url, init) => {
    if (url.includes(replay.reader!)) {
      ids.push(url.split("/delay/v1/")[1].split("/")[2]);
      if (ids.length === 1) await new Promise<void>(resolve => { release = resolve; });
    }
    return fetch(url, init);
  };
  b.player.togglePause(); await settle();
  for (let i = 0; i < 2; i++) { b.advance(250); await b.player.tick(); }
  release(); await settle(); b.videos[1].present();
  expect(ids[0]).toBe("2"); expect(new Set(ids.slice(1))).toEqual(new Set(["4"]));
  expect(b.player.shield()).toBe(false); expect(b.count("return_live")).toBe(0); await b.player.stop();
});

test("0.5x waits muted at the last safe pair, then resumes or times out after 1500 ms", async () => {
  for (const clears of [true, false]) {
    const b = bench(); await b.start(); b.opts.safeEnd = 12000; b.player.setSpeed(.5); await settle();
    const video = b.videos[1]; video.present(); video.present(11.933);
    expect(video.paused).toBe(true); expect(video.muted).toBe(true);
    // A final callback already queued at pause cannot erase the deadline.
    video.present(11.967);
    for (let i = 0; i < 5; i++) { b.advance(250); await b.player.tick(); await settle(); }
    expect(b.count("return_live")).toBe(0);
    if (clears) {
      b.opts.safeEnd = 13000; await b.player.tick(); await settle();
      expect(video.paused).toBe(false); expect(video.playbackRate).toBe(.5);
      video.present(12); expect(b.player.cursor()).toBe(12000);
    } else { b.advance(250); await settle(); expect(b.count("return_live")).toBe(1); }
    await b.player.stop();
  }
});

for (const speed of [.25, .5] as const) {
  test(`${speed}x waits muted for 1500 ms when both tracks end exactly at the wall`, async () => {
    const b = bench(); await b.start(); b.opts.wall = b.opts.safeEnd = ready.bounds.wall_ms;
    b.player.scrubTo(21933); await settle(); b.player.setSpeed(speed);
    const video = b.videos[1]; video.present();
    expect(b.player.bounds()?.safe_end_ms).toBe(b.player.bounds()?.wall_ms);
    expect(video.paused).toBe(true); expect(video.muted).toBe(true);
    for (let i = 0; i < 5; i++) { b.advance(250); await b.player.tick(); await settle(); }
    b.advance(249); expect(b.count("return_live")).toBe(0);
    b.advance(1); await settle(); expect(b.count("return_live")).toBe(1);
    await b.player.stop();
  });
}

test("a superseding seek asks a busy node again every 50 ms, but only while its grant lasts", async () => {
  for (const failures of [1, 6, Infinity]) {
    const b = bench(); await b.start(); b.player.togglePause(); await settle();
    const fetch = b.io.fetch; let tries = 0;
    b.io.fetch = async (url, init) => {
      if (url.includes(replay.reader!) && url.endsWith("/init/v") && ++tries <= failures) return new Response(null, { status: 503 });
      return fetch(url, init);
    };
    b.player.scrubTo(5000); await settle(); b.advance(49); await settle(); expect(tries).toBe(1);
    b.advance(1); await settle(); expect(tries).toBe(2); expect(b.count("return_live")).toBe(0);
    for (let i = 0; i < 20 && tries <= failures; i++) { b.advance(50); await settle(); if (i % 5 === 4) { await b.player.tick(); await settle(); } }
    expect(b.count("return_live")).toBe(failures === Infinity ? 1 : 0);
    if (failures === Infinity) expect(tries).toBeLessThanOrEqual(20);
    else { expect(tries).toBe(failures + 1); b.videos[1].present(); expect(b.player.cursor()).toBe(5000); }
    await b.player.stop();
  }
});

test("400 ms GOPs evict behind the playhead without overflowing twelve resident pairs", async () => {
  const b = bench(); await b.start(); b.opts.duration = 400; b.opts.safeEnd = 21000;
  b.player.rewind10s(); await settle(); const video = b.videos[1]; video.present();
  for (let i = 1; i <= 20; i++) {
    b.advance(200); video.present(1.2 + i * .2); await b.player.tick(); await settle();
    expect(b.count("return_live")).toBe(0);
    for (const sb of video.source.sourceBuffers) {
      expect(sb.buffered.end() - sb.buffered.start()).toBeLessThanOrEqual(4.801);
      expect(sb.buffered.start()).toBeLessThanOrEqual(video.currentTime - .399);
    }
  }
  expect(b.ops.some(op => op.startsWith("remove v"))).toBe(true); await b.player.stop();
});

test("a hung Frames request detaches on tuck and times out even without a tuck", async () => {
  for (const tuck of [true, false]) {
    const b = bench(), basis = { target: replay, planId: plan.plan_id, wall: 22000 };
    let starts = 0; const step = b.port.step;
    b.port.step = r => r.op === "frames" && r.visible.length && ++starts === 1 ? new Promise(() => {}) : step(r);
    const tiles = createTiles(b.port, b.io);
    tiles.setVisibleTiles(basis, [plan.target_seq]);
    if (tuck) tiles.clear();
    b.advance(tuck ? 80 : 900); await settle();
    tiles.setVisibleTiles(basis, [plan.target_seq]); await settle();
    expect(starts).toBe(2); tiles.clear();
  }
});

test("a held floor inside a fractional cell never paints its first GOP twice", () => {
  const keys = [{ seq: "1", start_ms: 12000, end_ms: 13000 }, { seq: "2", start_ms: 15000, end_ms: 16000 }];
  const layout = stripLayout({ ...ready.bounds, oldest_ms: 12000, keys }, 18000, 912, 1);
  expect(layout.cells.filter(c => c.seq === "1")).toHaveLength(1);
  expect(layout.cells.find(c => c.seq === "1")?.left).toBe(layout.left);
});

test("filmstrip prefers the latest eligible IDR over an overlapping AAC tail", () => {
  const keys = [{ seq: "1", start_ms: 11000, end_ms: 12520 }, { seq: "2", start_ms: 12500, end_ms: 13500 }];
  const layout = stripLayout({ ...ready.bounds, keys }, 12500, 912, 1);
  expect(layout.cells.find(c => c.x === layout.center)?.seq).toBe("2");
});

test("ruler and tiles never cross the device-pixel wall, even on a fractional cell", () => {
  for (const dpr of [1, 1.25, 2]) for (const width of [320, 677, 912]) for (const cursor of [11000, 19321, 22000]) {
    const rects: number[] = [], labels: number[] = [];
    const ctx = { setTransform() {}, clearRect() {}, save() {}, restore() {}, beginPath() {}, clip() {},
      rect(x: number, _: number, w: number) { rects.push(x + w); },
      fillRect(x: number, _: number, w: number) { rects.push(x + w); },
      drawImage(...args: number[]) { rects.push(args[5] + args[7]); }, fillText(_: string, x: number) { labels.push(x); } };
    const l = paintStrip(ctx as unknown as CanvasRenderingContext2D, ready.bounds, cursor, width, 84, dpr,
      () => ({ width: 192, height: 108 }) as ImageBitmap);
    const wall = Math.floor((width / 2 + (22000 - cursor) * Math.max(1, (width / 2 - 35) / 12) / 1000) * dpr) / dpr;
    expect(Math.max(...rects, ...labels)).toBeLessThanOrEqual(wall + 1e-9);
    expect(l.visible.length).toBeGreaterThan(0); expect(l.visible.length).toBeLessThanOrEqual(12);
    expect(l.cells.map(c => c.distance)).toEqual(l.cells.map(c => c.distance).sort((a, b) => a - b));
  }
  expect(glide(0, 100, 20, true, false)).toBeGreaterThan(glide(0, 100, 20, false, false));
  expect(glide(0, 100, 20, true, true)).toBe(100);
});
test("one thumbnail at a time; tuck cancels demand, disposes images and rejects late work", async () => {
  const b = bench(), basis = { target: replay, planId: plan.plan_id, wall: 22000 };
  let closed = 0, fetches = 0, aborted = false;
  b.io.fetch = async (url, init) => {
    fetches++;
    if (fetches === 2) return new Promise((_, reject) => init.signal!.addEventListener("abort", () => { aborted = true; reject(); }));
    const seq = url.split("/").at(-1)!;
    return new Response("jpeg", { headers: { ...headers, "x-rf-seq": seq, "x-rf-generation": "1" } });
  };
  const tiles = createTiles(b.port, b.io, async () => ({ close() { closed++; } }) as ImageBitmap);
  const visible = stripLayout(ready.bounds, 18000, 912, 1).visible;
  tiles.setVisibleTiles(basis, visible); await settle();
  expect(fetches).toBe(2); expect(tiles.tile(visible[0])).toBeDefined();
  tiles.clear(); await settle(); b.advance(500);
  expect(aborted).toBe(true); expect(closed).toBe(1); expect(tiles.tile(visible[0])).toBeUndefined();
  expect(b.requests.at(-1)).toMatchObject({ op: "frames", basis_plan_id: null, visible: [] });
  expect(fetches).toBe(2);
});
test("a JPEG beyond the wall never reaches the decoder or the canvas", async () => {
  const b = bench(); let decodes = 0;
  b.io.fetch = async () => new Response("jpeg", { headers: { ...headers, "x-rf-generation": "1", "x-rf-pts-ms": "22001" } });
  const tiles = createTiles(b.port, b.io, async () => { decodes++; throw new Error("future"); });
  tiles.setVisibleTiles({ target: replay, planId: plan.plan_id, wall: 22000 }, [plan.target_seq]);
  await settle(); expect(decodes).toBe(0); expect(tiles.tile(plan.target_seq)).toBeUndefined();
  tiles.clear();
});
test("public controls contain no hidden inspection, private controls, developer copy or dot separators", async () => {
  const ui = await Bun.file(new URL("../src/components/delay/LookBackOverlay.tsx", import.meta.url)).text();
  expect(ui).not.toMatch(/Hold replay|Release hold|[+-]1f\b|\b(Trim|Gallery|Release|Library)\b|Station|V4L2|FLV|FFmpeg|MSE|GOP|rfcache|[\u00b7\u2022\u2219]/i);
  expect(ui).toContain('aria-controls="delay-frames"'); expect(ui).toContain("2600");
});

test("wall clock follows the stepped ingest edge without sawing back", () => {
  const clock = createWallClock();
  expect(clock.at(0)).toBeUndefined();
  let previous = -Infinity;
  // Replies every 250 ms, with a few ms of arrival jitter.
  for (let now = 1000; now < 4000; now += 16) {
    if ((now - 1000) % 256 === 0) clock.observe(50_000 + now + ((now / 256) % 2 ? 6 : -6), now);
    const value = clock.at(now)!;
    expect(value).toBeGreaterThan(previous - 2);
    expect(Math.abs(value - (50_000 + now))).toBeLessThan(12);
    previous = value;
  }
  // Stale replies stop the coast instead of inventing footage.
  expect(clock.at(10_000)! - clock.at(4000)!).toBeLessThan(700);
});

test("Pause right after a new speed keeps the last picture until the player has recovered", async () => {
  const b = bench(); await b.start(); b.player.rewind10s(); await settle(); b.videos[1].present();
  b.player.setSpeed(.25); b.player.togglePause();
  b.advance(600); expect(b.player.jumping()).toBe(true);
  b.advance(400); expect(b.player.jumping()).toBe(false);
});
