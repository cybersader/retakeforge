import { describe, expect, test } from "bun:test";
import { createStage, measureClock, probePlatform, pictureLost, startFailed, type StageIO, type StageStatus } from "../src/lib/delayStage";
import { LIVE_STILL_MAX_BYTES, stageBytes, StageHttpError, stageLiveStill, type DelayPort, type StageTransport } from "../src/ipc/delayLoop";
import { createCameraSetup } from "../src/components/delay/CameraSetup";
import { createCaptureSim } from "../src/ipc/captureSim";
import { createPublicPlayback } from "../src/lib/publicPlayback";
import { createDelaySession } from "../src/components/delay/DelayStage";
import { parseReply, parseRequest, type Reject, type Reply, type Request, type Target } from "../src/types/delayLoop";
import { failures, reduceProof } from "./hdmi-delay-proof.mjs";

const idle: Target = { station_id: "local-program", session_id: "2".repeat(32), binding_epoch: "1", reader: null, revision: "0" };
const seq = (n: number) => String(9007199254740993n + BigInt(n));
const origin = 10000;
function snapshot(target: Target, now: number, id: number, base: number, edgeAge = 0) {
  const t = 1200 + now, start = Math.floor(t / 1000) - 1;
  const rows = Array.from({ length: 5 }, (_, i) => {
    const index = start + i, v_start_ms = origin + index * 1000;
    return { seq: seq(index), n: index - base + 1, v_start_ms, v_end_ms: v_start_ms + 1000,
      a_start_ms: v_start_ms, a_end_ms: v_start_ms + 1000,
      video_pts_ms: Array.from({ length: 30 }, (_, j) => v_start_ms + Math.round(j * 1000 / 30)) };
  });
  const fence = { source_id: "3".repeat(32), ring_generation: "1", publisher_epoch: "1", codec_epoch: "1" };
  const axis = { station_id: idle.station_id, session_id: idle.session_id, fence };
  const plan = { plan_id: String(id), range: { axis, start_ms: rows[0].v_start_ms, end_ms: rows[4].v_end_ms },
    first_seq: rows[0].seq, target_seq: rows[1].seq, last_seq: rows[4].seq, planned_target_ms: t + origin,
    expires_node_ms: now + 1100, avc_sha256: "a".repeat(64), aac_sha256: "b".repeat(64), pair_sha256: "c".repeat(64),
    stage: { origin_ms: origin + base * 1000, video_codec: "avc1.640028", audio_codec: "mp4a.40.2", rows } };
  return { kind: "snapshot", target, mode: "stage", configured_delay_ms: 12000, buffer_sufficient: true,
    completed_start_ms: origin + t + 10000, edge_pts_ms: origin + t + 12000, edge_arrival_ms: now + 100 - edgeAge,
    node_ms: now + 100, state: { kind: "ready", plan }, consecutive_underruns: 0 } as const;
}
const active = { ...idle, reader: `${"1".repeat(32)}-1`, revision: "1" };
const ready = snapshot(active, 0, 1, 0);
const settle = () => new Promise<void>(resolve => setImmediate(resolve)); // Drain microtasks, not wall time.

class Clock {
  time = 0;
  deadlines = new Map<() => void, number>();
  timer = (ms: number, callback: () => void) => {
    const key = () => callback();
    this.deadlines.set(key, this.time + ms);
    return () => this.deadlines.delete(key);
  };
  advance(ms: number) {
    this.time += ms;
    for (const [cb, at] of this.deadlines) if (at <= this.time) { this.deadlines.delete(cb); cb(); }
  }
}
function ranges(start: number, end: number, gap = false) {
  return { length: gap ? 2 : end > start ? 1 : 0, start: () => start, end: () => end };
}
function bench() {
  const clock = new Clock();
  const ops: string[] = [], requests: Request[] = [], statuses: StageStatus[] = [], mimes: string[] = [];
  const options = { hold: false, holes: false, noProgress: false, quota: 0, denyAudio: false,
    clockRtt: 0, edgeAge: 0, fetchMs: 0, losses: 0, rejectFeedback: "" as "" | "denied" | "stale_view" | "stale_plan",
    holdStart: false, lateSeek: false, warmingStart: false, badStop: false, stale: false, drift: null as number | null, blocked: false, header: "1", delayHost: false,
    unanswered: "" as "" | Request["op"], rejectStart: "" as "" | Reject, lostStop: false };
  let releaseStart: (() => void) | undefined;
  let releaseUpdate: (() => void) | undefined, op = false, gets = 0, collision = false, releases = 0;
  let target = idle, plan = 0, base = 0, ordinal = 0;
  class Buffer extends EventTarget {
    updating = false;
    mode = "sequence";
    timestampOffset = 99;
    buffered = ranges(0, 0);
    constructor(public track: string) { super(); }
    abort() { this.updating = op = false; }
    update(work: () => void) {
      if (op) collision = true;
      op = this.updating = true;
      const finish = () => {
        work(); this.updating = op = false;
        this.dispatchEvent(new Event("updateend"));
      };
      if (options.hold) releaseUpdate = finish;
      else queueMicrotask(finish);
    }
    appendBuffer(data: Uint8Array) {
      const n = new DataView(data.buffer, data.byteOffset).getInt32(0);
      ops.push(`append ${this.track} ${n}`);
      if (options.quota > 0 && n >= 0) {
        options.quota--;
        throw new DOMException("full", "QuotaExceededError");
      }
      this.update(() => {
        if (n >= 0 && !options.noProgress) this.buffered = ranges(this.buffered.start(), n + 1, options.holes);
      });
    }
    remove(_: number, end: number) {
      ops.push(`remove ${this.track} ${end}`);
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
    muted = false; paused = true; seeking = false; position = 0; seeks: number[] = [];
    rates: number[] = [];
    get playbackRate() { return this.rates.at(-1) ?? 1; }
    set playbackRate(rate: number) { this.rates.push(rate); }
    frame?: VideoFrameRequestCallback;
    constructor(public source: Source) { super(); }
    set src(_: string) { queueMicrotask(() => this.source.dispatchEvent(new Event("sourceopen"))); }
    set currentTime(t: number) {
      this.position = t; this.seeks.push(t); this.seeking = true;
      const report = () => {
        this.dispatchEvent(new Event("seeking")); this.dispatchEvent(new Event("waiting")); this.seeking = false;
      };
      if (options.lateSeek) setImmediate(report); else queueMicrotask(report);
    }
    get currentTime() { return this.position; }
    get buffered() {
      const [v, a] = this.source.sourceBuffers;
      return ranges(Math.max(v.buffered.start(), a.buffered.start()), Math.min(v.buffered.end(), a.buffered.end()));
    }
    playCalls = 0;
    async play() {
      this.playCalls++;
      if (options.blocked) throw new DOMException("autoplay", "NotAllowedError");
      this.paused = false;
    }
    pause() { this.paused = true; }
    requestVideoFrameCallback(cb: VideoFrameRequestCallback) { this.frame = cb; return 1; }
    cancelVideoFrameCallback() { this.frame = undefined; }
    removeAttribute() { ops.push("detach"); }
    load() { ops.push("load"); }
  }
  let video: Video;
  const io: StageIO = {
    timer: clock.timer, now: () => clock.time, windows: false,
    supports(mime) { mimes.push(mime); return !options.denyAudio || !mime.startsWith("audio"); },
    create() {
      const source = new Source(); video = new Video(source);
      return { source, video, url: "blob:fixture", release() { releases++; } } as unknown as ReturnType<StageIO["create"]>;
    },
    async fetch(url, init) {
      if (++gets > 1) collision = true;
      if (init.method !== "GET" || init.redirect !== "error" || init.credentials !== "omit" || init.headers ||
        init.cache !== "no-store" || /[?#]/.test(url)) throw new Error("unsafe transport");
      const headers: Record<string, string> = { "x-rf-proto": options.header };
      await Promise.resolve();
      if (options.fetchMs > 0 && !url.endsWith("/health")) clock.advance(options.fetchMs);
      gets--;
      if (url.endsWith("/health")) { ops.push(url); return new Response(null, { status: 204, headers }); }
      const [reader, revision, id, kind, track, row] = url.split("/delay/v1/")[1].split("/");
      if (reader !== target.reader || revision !== target.revision) throw new Error("stale GET");
      const index = row ? Number(BigInt(row) - BigInt(seq(base))) : -1;
      ops.push(`get ${track} ${index}`);
      if (kind === "frag") headers["x-rf-seq"] = row;
      headers["x-rf-plan"] = id; headers["cache-control"] = "no-store";
      headers["content-type"] = track === "v" ? "video/mp4" : "audio/mp4";
      const bytes = new Uint8Array(4); new DataView(bytes.buffer).setInt32(0, index);
      return new Response(bytes, { headers });
    },
  };
  const port = { async step(r: Request): Promise<Reply> {
    requests.push(r);
    if (r.op === options.unanswered) return new Promise(() => {});
    switch (r.op) {
      case "clock": clock.advance(options.clockRtt); return { kind: "clocked", node_ms: clock.time + 100 };
      case "start":
        if (options.rejectStart) return { kind: "rejected", reason: options.rejectStart };
        // The native side accepts a start only for the exact target it holds.
        if (r.target.reader !== target.reader || r.target.revision !== target.revision) return { kind: "rejected", reason: "stale_view" };
        base = Math.floor((1200 + clock.time) / 1000) - 1;
        const revision = String(BigInt(r.target.revision) + 1n);
        target = { ...active, reader: `${"1".repeat(32)}-${revision}`, revision };
        if (options.holdStart) await new Promise<void>(resolve => { releaseStart = resolve; });
        if (options.warmingStart) {
          return { ...snapshot(target, clock.time, ++plan, base), buffer_sufficient: false,
            state: { kind: "warming", buffered_ms: 1000, required_ms: 12000 } };
        }
        if (options.losses > 0) {
          options.losses--;
          return { ...snapshot(target, clock.time, ++plan, base), buffer_sufficient: false,
            state: { kind: "discontinuity", reason: "signal_lost" } };
        }
        break;
      case "feedback":
        if (options.rejectFeedback) return parseReply({ kind: "rejected", reason: options.rejectFeedback });
        return { kind: "accepted", target, node_ms: clock.time + 100, drift_ms: options.drift };
      case "query": if (options.delayHost) return new Promise(() => {}); break;
      case "stop":
        if (!target.reader || r.target.reader !== target.reader) return { kind: "rejected", reason: "stale_view" };
        target = { ...idle, revision: String(BigInt(r.target.revision) + 1n) };
        if (options.lostStop) { options.lostStop = false; throw new Error("no answer"); }
        return { kind: "stopped", target: options.badStop ? idle : target };
      default: throw new Error("unexpected operation");
    }
    return snapshot(options.stale ? { ...target, revision: "55" } : target, clock.time, ++plan, base, options.edgeAge);
  } };
  const details: (string | undefined)[] = [];
  const stage = createStage(port, idle, 12000, io, (s, detail) => { statuses.push(s); details.push(detail); });
  async function tick() { await stage.tick(); await settle(); }
  function frame(ms: number, reportedTime?: number) {
    clock.advance(ms);
    if (!video || video.paused) return;
    video.position += ms / 1000;
    const mediaTime = reportedTime ?? Math.round(Math.round(video.position * 30) * 1000 / 30) / 1000;
    video.frame?.(clock.time, { presentationTime: clock.time - 1, presentedFrames: ++ordinal, mediaTime } as VideoFrameCallbackMetadata);
  }
  async function advance(quarters: number) {
    for (let i = 0; i < quarters; i++) { frame(125); frame(125); await tick(); }
  }
  // The video clock and the IPC polls keep running, but no frame reaches the screen.
  async function unpainted(ms: number) {
    for (let left = ms; left > 0; left -= 250) {
      const part = Math.min(250, left);
      clock.advance(part);
      if (video && !video.paused) video.position += part / 1000;
      await tick();
    }
  }
  const count = (op: Request["op"]) => requests.filter(r => r.op === op).length;
  /** Let time pass without a picture until the next start. */
  async function untilStart(limit = 60000) {
    const before = count("start"), from = clock.time;
    while (count("start") === before && clock.time - from < limit) { clock.advance(250); await tick(); }
    return clock.time - from;
  }
  return { count, untilStart, rebase() { base = Math.floor((1200 + clock.time) / 1000) - 1; }, holder: () => target.reader, takeOver() { target = { ...target, reader: `${"9".repeat(32)}-9`, revision: String(BigInt(target.revision) + 1n) }; },
    io, port, options, clock, tick, advance, unpainted, frame, stage, ops, requests, mimes, statuses, details,
    get video() { return video; }, get collision() { return collision; }, get releases() { return releases; },
    finishStart: () => releaseStart?.(), finish: () => releaseUpdate?.() };
}

test("public playback reports waiting, live buffer progress, then clears warmup when ready", async () => {
  const b = bench();
  const states = [
    { kind: "waiting_for_source" },
    { kind: "warming", buffered_ms: 3250, required_ms: 12000 },
  ] as const;
  let index = 0;
  const port: DelayPort = { async step(request) {
    const reply = await b.port.step(request);
    if (reply.kind !== "snapshot" || index >= states.length) return reply;
    return { ...reply, buffer_sufficient: false, state: states[index++] };
  } };
  const player = createPublicPlayback(port, idle, 12000, b.io, status => b.statuses.push(status));
  try {
    await player.tick();
    expect(player.warmup()).toBe("waiting");
    b.clock.advance(250);
    await player.tick();
    expect(player.warmup()).toEqual({ bufferedMs: 3250, requiredMs: 12000 });
    b.clock.advance(250);
    await player.tick();
    expect(player.warmup()).toBeUndefined();
  } finally { await player.stop(); }
});

test("start rejections reach the display without acquiring or stopping someone else's reader", async () => {
  for (const [reason, message] of [["invalid_mode", "Keep this window visible"], ["denied", "denied for this window"]] as const) {
    const b = bench(), calls: string[] = [];
    const port: DelayPort = { async step(request) {
      calls.push(request.op);
      if (request.op === "clock") return { kind: "clocked", node_ms: 100 };
      return { kind: "rejected", reason };
    } };
    const session = createDelaySession(port, idle, { async step() { return { kind: "disabled" }; } },
      (target, delay, show) => createPublicPlayback(port, target, delay, b.io, show), () => false);
    try {
      await session.camera().refresh();
      await session.start(12000);
      await settle();
      expect(session.status()).toBe("stopped");
      expect(session.detail()).toContain(message);
      expect(calls.filter(op => op !== "clock")).toEqual(["start"]);
      expect(b.video).toBeUndefined();
    } finally { session.stop(); }
  }
});

test("a video format Live Delay cannot play is named instead of blaming the setup", async () => {
  const message = "Live Delay cannot use this video format.";
  const run = async (states: Extract<Reply, { kind: "snapshot" }>["state"][]) => {
    const b = bench(), shown: [StageStatus, string | undefined][] = [];
    let index = 0;
    const port: DelayPort = { async step(request) {
      const reply = await b.port.step(request);
      if (reply.kind !== "snapshot" || index >= states.length) return reply;
      return { ...reply, buffer_sufficient: false, state: states[index++] };
    } };
    const stage = createStage(port, idle, 12000, b.io, (status, detail) => shown.push([status, detail]));
    const tick = async () => { await stage.tick(); await settle(); b.clock.advance(250); };
    return { b, shown, stage, tick };
  };

  // A long keyframe interval never fits, so Stage stops and says why.
  const long = await run([{ kind: "discontinuity", reason: "limit" }]);
  await long.tick();
  expect(long.shown).toEqual([["unsupported", message]]);

  // Once video has played, nobody may be near the screen to start it again. Say why and keep trying.
  const states: Extract<Reply, { kind: "snapshot" }>["state"][] = [];
  const played = await run(states);
  await played.tick();
  expect(played.b.video).toBeDefined();
  states.push({ kind: "discontinuity", reason: "limit" });
  await played.tick();
  expect(played.shown.at(-1)).toEqual(["warming", message]);
  expect(played.shown.map(([status]) => status)).not.toContain("unsupported");
  await played.tick();
  expect(played.b.requests.filter(r => r.op === "start").length).toBe(1);
  for (let i = 0; i < 24; i++) await played.tick();
  expect(played.b.requests.filter(r => r.op === "start").length).toBe(2);
  // The complaint goes away as soon as usable video arrives, while the delay still fills.
  states.push({ kind: "discontinuity", reason: "limit" }, { kind: "warming", buffered_ms: 1000, required_ms: 23000 });
  for (let i = 0; i < 60 && played.shown.at(-1)![1] !== undefined || i < 2; i++) await played.tick();
  expect(played.shown.at(-1)).toEqual(["warming", undefined]);
  await played.stage.stop();

  // Frame or audio timing can recover once a bad interval leaves the buffer.
  // Keep retrying, but do not leave the viewer at an unexplained counter.
  const timing = await run([{ kind: "discontinuity", reason: "invalid_media" }, { kind: "discontinuity", reason: "invalid_media" }]);
  await timing.tick(); await timing.tick();
  expect(timing.shown).toEqual([["warming", message], ["warming", message]]);
  await timing.tick();
  expect(timing.b.video).toBeDefined();
  await timing.stage.stop();

  // An ordinary signal loss is not a format problem.
  const lost = await run([{ kind: "discontinuity", reason: "signal_lost" }]);
  await lost.tick();
  expect(lost.shown).toEqual([["warming", undefined]]);
  await lost.stage.stop();
});

describe("platform_probe", () => {
  test("bounded scheme only, deadline and protocol", async () => {
    const b = bench(), signal = new AbortController().signal;
    await probePlatform(b.io, signal);
    b.io.windows = true;
    await probePlatform(b.io, signal);
    expect(b.ops).toEqual(["rfcache://localhost/health", "http://rfcache.localhost/health"]);
    b.options.header = "0";
    await expect(probePlatform(b.io, signal)).rejects.toThrow();
    b.io.fetch = async () => new Promise(() => {});
    const stuck = probePlatform(b.io, signal);
    b.clock.advance(1500);
    await expect(stuck).rejects.toThrow();
  });
  test("cold codec discovery runs before the 1 s ready query deadline", async () => {
    const b = bench();
    let cold = true;
    const baseSupports = b.io.supports;
    b.io.supports = mime => {
      if (cold) { cold = false; b.clock.advance(1200); }
      return baseSupports(mime);
    };
    b.options.warmingStart = true;
    await b.tick();
    expect(cold).toBeFalse();
    expect(b.statuses).not.toContain("stopped");
    expect(b.statuses).not.toContain("unsupported");
    b.clock.advance(250);
    await b.tick();
    expect(b.requests.at(-1)).toEqual({ op: "query", target: active });
    b.frame(125); b.frame(125);
    expect(b.statuses.at(-1)).toBe("playing");
    await b.stage.stop();
  });
  test("no audio support stays shielded and releases exact reader", async () => {
    const b = bench(); b.options.denyAudio = true; await b.tick();
    expect(b.statuses).toEqual(["unsupported"]);
    expect(b.requests.at(-1)).toEqual({ op: "stop", target: active });
  });
  test("raw media headers, MIME, exact sequence and body limits", async () => {
    const b = bench(), s = new AbortController().signal;
    const headers = { "x-rf-plan": "1", "x-rf-seq": seq(0), "x-rf-proto": "1", "cache-control": "no-store", "content-type": "video/mp4" };
    const get = (limit = 4) => stageBytes(b.io, s, active, ready.state.plan, "v", seq(0), new Uint8Array(limit));
    for (const key of Object.keys(headers)) {
      b.io.fetch = async () => new Response("abc", { headers: { ...headers, [key]: "bad" } });
      await expect(get()).rejects.toThrow();
    }
    b.io.fetch = async () => new Response("abc", { headers });
    await expect(get(2)).rejects.toThrow(); expect((await get()).length).toBe(3);
  });
  test("wire v1 rejects positional, mixed, noncanonical, missing and oversized payloads", () => {
    const plan = ready.state.plan, stage = plan.stage, row = stage.rows[0];
    expect(parseReply(ready)).toEqual(ready);
    for (const bad of [{ ...stage, rows: [Object.values(row)] }, { ...stage, rows: [{ ...row, n: 2 ** 32 }] },
      { ...stage, secret: 1 }, Object.values(stage), null]) {
      expect(() => parseReply({ ...ready, state: { kind: "ready", plan: { ...plan, stage: bad } } })).toThrow();
    }
    const event = { at_node_ms: 0, kind: "appended", seq: seq(0), track: "a", bytes: 4, duration_ms: 0, plan_id: "1" };
    const presented = { ordinal: seq(0), plan_id: "1", seq: seq(0), sample_ms: 0, submitted_node_ms: 0 };
    const feedback = { op: "feedback", target: active, presented, events: Array(64).fill(event) };
    expect(parseRequest(feedback)).toEqual(feedback);
    for (const bad of [{ ...feedback, events: Array(65).fill(event) }, { ...feedback, events: [Object.values(event)] },
      { ...feedback, events: [{ ...event, track: "video" }] }, { ...feedback, presented: { ...presented, ordinal: 1 } },
      { ...feedback, presented: undefined }, { op: "clock", target: active }]) expect(() => parseRequest(bad)).toThrow();
    const accepted = { kind: "accepted", target: active, node_ms: 0 };
    expect(() => parseReply(accepted)).toThrow();
    expect(parseReply({ ...accepted, drift_ms: null })).toHaveProperty("drift_ms", null);
    expect(parseReply({ kind: "clocked", node_ms: 0 })).toHaveProperty("node_ms", 0);
  });
});

test("pair_order: both inits, contiguous verified pairs, actual submission and drift", async () => {
  const b = bench(); await b.tick();
  expect(b.mimes.slice(0, 2)).toEqual(['video/mp4; codecs="avc1.42E01E"', 'audio/mp4; codecs="mp4a.40.2"']);
  expect(b.mimes.slice(-2)).toEqual(['video/mp4; codecs="avc1.640028"', 'audio/mp4; codecs="mp4a.40.2"']);
  expect(b.ops.slice(1, 9)).toEqual(["get v -1", "append v -1", "get a -1", "append a -1", "get v 0", "get a 0", "append v 0", "append a 0"]);
  for (const buffer of b.video.source.sourceBuffers) expect(buffer).toMatchObject({ mode: "segments", timestampOffset: 0 });
  expect(b.video.seeks).toEqual([1.2]); expect(b.statuses).not.toContain("playing");
  b.options.drift = 600; await b.advance(1);
  expect(b.video.rates).toEqual([]); expect(b.statuses.at(-1)).toBe("playing");
  const feedback = b.requests.find(r => r.op === "feedback");
  expect(feedback).toMatchObject({ presented: { sample_ms: 11467, submitted_node_ms: 349, ordinal: "2", seq: seq(1), plan_id: "1" } });
  expect(parseRequest(feedback)).toEqual(feedback);
  await b.advance(2); expect(b.video.playbackRate).toBe(1.05); // A start is never sped up or slowed down.
  b.options.drift = null; await b.advance(1); expect(b.video.playbackRate).toBe(1.05);
  b.options.drift = 2001; await b.advance(1); expect(b.releases).toBe(1);
  expect(b.collision).toBeFalse(); b.stage.stop();
});

test("rate corrections suppress jitter and rapid nudges, but restore normal speed immediately", async () => {
  const b = bench(); await b.tick(); await b.advance(3);
  const drift = async (ms: number) => { b.options.drift = ms; await b.advance(1); };
  await drift(0);
  expect(b.video.rates).toEqual([]);
  await drift(166); await drift(166.5); await drift(234); await drift(200);
  expect(b.video.rates).toEqual([1.0166]);
  await drift(166.5);
  expect(b.video.rates).toEqual([1.0166]);
  await drift(250);
  expect(b.video.rates).toEqual([1.0166]);
  await drift(400); await drift(150); await drift(0); await drift(600);
  expect(b.video.rates).toEqual([1.0166, 1.04, 1, 1.05]);
  expect(b.releases).toBe(0);
  await b.stage.stop();
});

test("flush-sized drift bumps during an active correction do not cascade into repeated rate changes", async () => {
  const b = bench(); await b.tick(); await b.advance(3);
  b.options.drift = 155; await b.advance(1);
  expect(b.video.rates).toEqual([1.0155]);
  // Simulate 100 ms flush stalls pushing drift up gradually over 4 seconds while already correcting.
  for (const ms of [235, 240, 245, 250]) {
    b.options.drift = ms;
    await b.advance(4);
  }
  expect(b.video.rates).toEqual([1.0155]);
  // Sustained worsening past the 5 s settle window steps up once.
  b.options.drift = 260; await b.advance(4);
  expect(b.video.rates).toEqual([1.0155, 1.026]);
  expect(b.releases).toBe(0);
  await b.stage.stop();
});

test("startup aligns to elapsed edge and preroll time before showing video so normal playback needs zero rate changes", async () => {
  const b = bench();
  b.options.edgeAge = 150;
  b.options.fetchMs = 20; // 12 fetches (2 inits + 5 v/a pairs) = 240 ms fill latency
  await b.tick();
  // Initial seek should already compensate for edge age (150 ms) + fill latency (240 ms) = 390 ms -> snapped to 1.567 s.
  expect(b.video.seeks).toHaveLength(1);
  expect(b.video.seeks[0]).toBeGreaterThanOrEqual(1.56);
  expect(b.video.seeks[0]).toBeLessThanOrEqual(1.6);
  // Simulate a 300 ms GStreamer preroll stall before the first frame arrives while still hidden behind warming.
  const firstPts = b.video.seeks[0];
  b.frame(300, firstPts);
  expect(b.statuses).not.toContain("playing");
  // One pre-visible alignment seek advances to the honest delayed moment plus bounded preroll lead, without jumping to live.
  expect(b.video.seeks).toHaveLength(2);
  expect(b.video.seeks[1]).toBeGreaterThanOrEqual(firstPts + 0.35);
  expect(b.video.seeks[1]).toBeLessThanOrEqual(firstPts + 0.45);
  expect(b.releases).toBe(0);
  // Once aligned frames arrive, playback becomes visible and established with zero rate changes.
  await b.advance(4);
  expect(b.statuses.at(-1)).toBe("playing");
  expect(b.video.rates).toEqual([]);
  await b.stage.stop();
});

test("a 50-second run with startup drift and flush stalls settles in two rate changes without oscillating", async () => {
  const b = bench(); await b.tick(); await b.advance(3);
  const establishedAt = b.statuses.length;
  let drift = 400;
  let seenRates = b.video.rates.length;
  for (let i = 0; i < 200; i++) {
    drift -= (b.video.playbackRate - 1) * 250;
    b.options.drift = Math.round(drift);
    await b.advance(1);
    if (b.video.rates.length > seenRates) {
      seenRates = b.video.rates.length;
      drift += 40;
    }
  }
  expect(b.video.rates).toEqual([1.04, 1]);
  expect(b.video.playbackRate).toBe(1);
  expect(Math.abs(drift)).toBeLessThanOrEqual(150);
  expect(b.releases).toBe(0);
  expect(b.statuses.slice(establishedAt)).not.toContain("warming");
  await b.stage.stop();
});

test("rate corrections hold speed through convergence in both directions, step up when worse, and reverse immediately", async () => {
  const b = bench(); await b.tick(); await b.advance(3);
  const step = async (ms: number, quarters = 5) => { b.options.drift = ms; await b.advance(quarters); };
  await step(400, 1);
  await step(300); await step(200); await step(150); await step(50);
  expect(b.video.rates).toEqual([1.04]);
  await step(0, 1);
  expect(b.video.rates).toEqual([1.04, 1]);
  await step(-400, 1);
  await step(-300); await step(-200); await step(-150); await step(-50);
  expect(b.video.rates).toEqual([1.04, 1, 0.96]);
  await step(-500);
  expect(b.video.rates).toEqual([1.04, 1, 0.96, 0.95]);
  await step(200, 1);
  expect(b.video.rates).toEqual([1.04, 1, 0.96, 0.95, 1.02]);
  await step(-5, 1);
  expect(b.video.rates).toEqual([1.04, 1, 0.96, 0.95, 1.02, 1]);
  expect(b.releases).toBe(0);
  await b.stage.stop();
});

test("a speed correction waits for a fresh frame so a short flush stays within the 250 ms freeze limit", async () => {
  const b = bench(); await b.tick(); await b.advance(3);
  const establishedAt = b.statuses.length;
  b.options.drift = 400;
  b.clock.advance(80); await b.tick();
  expect(b.video.rates).toEqual([]);
  b.frame(40); await b.tick();
  expect(b.video.rates).toEqual([1.04]);
  b.frame(180);
  expect(b.statuses.slice(establishedAt)).not.toContain("warming");
  expect(b.releases).toBe(0);
  await b.advance(2);
  b.clock.advance(249); expect(b.releases).toBe(0);
  b.clock.advance(1); expect(b.releases).toBe(1); expect(b.statuses.at(-1)).toBe("warming");
  await b.stage.stop();
});

test("renewal during init fetches cursor 0 from the retained grant before cursor 1", async () => {
  const b = bench(); b.options.hold = true; await b.tick();
  b.clock.advance(800); await b.tick(); // New target 2.0 s, first row 1. Initial lease lasts to 1 s.
  expect(b.stage.usage()?.plans).toBe(2);
  b.options.hold = false; b.finish(); await settle();
  expect(b.ops.filter(op => op.startsWith("get v")).slice(0, 3)).toEqual(["get v -1", "get v 0", "get v 1"]);
  expect(b.video.seeks).toEqual([2]);
  await b.tick();
  const feedback = b.requests.filter(r => r.op === "feedback").at(-1);
  expect(feedback).toMatchObject({ events: expect.arrayContaining([
    expect.objectContaining({ kind: "fetched", track: "v", seq: seq(0), plan_id: "1" }),
    expect.objectContaining({ kind: "fetched", track: "v", seq: seq(1), plan_id: "2" }),
  ]) });
  await b.stage.stop();
});

test("old_updateend: stale revision shields, late callback cannot progress", async () => {
  const b = bench(); b.options.hold = true; await b.tick();
  b.options.stale = true; await b.advance(1);
  const old = b.ops.slice(); b.finish(); await settle();
  expect(b.ops).toEqual(old); expect(b.video.muted && b.video.paused).toBeTrue();
  expect(b.releases).toBe(1); expect(b.requests.at(-1)).toEqual({ op: "stop", target: active });
  expect(b.clock.deadlines.size).toBe(0);
});

describe("quota_once", () => {
  for (const quota of [1, 2]) test(`retry after both tracks shrink, ${quota} quota exceptions`, async () => {
    const b = bench(); await b.tick(); await b.advance(15); b.options.quota = quota; await b.advance(1);
    const at = b.ops.indexOf("append v 7");
    expect(b.ops.slice(at, at + 4)).toEqual(["append v 7", "remove v 2", "remove a 2", "append v 7"]);
    expect(b.ops.filter(s => s === "append v 7")).toHaveLength(2);
    expect(b.releases).toBe(quota - 1); b.stage.stop();
  });
  test("no retry without safe shrink", async () => {
    const b = bench(); b.options.quota = 1; await b.tick();
    expect(b.ops.filter(s => s === "append v 0")).toHaveLength(1); expect(b.releases).toBe(1);
  });
});

describe("WebKitGTK rate boundary", () => {
  async function nudged() {
    const b = bench(); await b.tick(); await b.advance(2);
    b.options.drift = 300; await b.advance(1);
    expect(b.video.playbackRate).toBe(1.03); // Last submitted PTS: 1.967 s.
    return b;
  }
  test("one clipped PTS is not submitted or rounded into progress", async () => {
    const b = await nudged();
    b.frame(27, 1.97555); // +8.55 ms, between issued samples on WebKitGTK 2.52.5.
    await b.tick();
    expect(b.requests.filter(r => r.op === "feedback").at(-1)).toMatchObject({ presented: null });
    b.frame(33, 2); await b.tick();
    expect(b.requests.filter(r => r.op === "feedback").at(-1)).toMatchObject({ presented: { sample_ms: 12000, ordinal: "8" } });
    expect(b.releases).toBe(0); expect(b.video.seeks).toEqual([1.2]);
    await b.stage.stop();
  });
  test("a clipped timestamp just behind the last sample cannot extend the freeze deadline", async () => {
    const b = await nudged();
    b.frame(157, 1.947); b.clock.advance(92);
    expect(b.statuses.at(-1)).toBe("playing");
    b.clock.advance(1); expect(b.statuses.at(-1)).toBe("warming"); expect(b.releases).toBe(0);
    await b.tick(); b.clock.advance(749); expect(b.releases).toBe(0);
    b.clock.advance(1); expect(b.releases).toBe(1); // One second in total, not the longer start limit.
    await b.stage.stop();
  });
  test("a slow flush after a speed correction hides the picture, keeps the player and recovers", async () => {
    const b = await nudged();
    b.clock.advance(250); expect(b.statuses.at(-1)).toBe("warming"); expect(b.releases).toBe(0);
    b.video.position += 0.25; await b.tick(); await b.advance(3);
    expect(b.statuses.at(-1)).toBe("playing"); expect(b.releases).toBe(0); expect(b.video.seeks).toEqual([1.2]);
    await b.stage.stop();
  });
  test("a freeze well after a speed correction still replaces the player at 250 ms", async () => {
    const b = await nudged(); await b.advance(2);
    b.clock.advance(249); expect(b.releases).toBe(0);
    b.clock.advance(1); expect(b.releases).toBe(1);
    await b.stage.stop();
  });
  test("a speed correction that comes after a real freeze buys it no time", async () => {
    const b = bench(); await b.tick(); await b.advance(4);
    b.options.drift = 400; b.clock.advance(125); await b.tick();
    expect(b.video.rates).toEqual([]);
    b.clock.advance(124); expect(b.releases).toBe(0);
    b.clock.advance(1); expect(b.releases).toBe(1);
    await b.stage.stop();
  });
  test("a second gap while recovering from a speed correction still ends within one second", async () => {
    const b = await nudged();
    b.clock.advance(250); b.video.position += 0.25; await b.tick();
    b.frame(33); expect(b.releases).toBe(0);
    b.clock.advance(250); b.clock.advance(250); await b.tick(); b.clock.advance(499); expect(b.releases).toBe(0);
    b.clock.advance(1); expect(b.releases).toBe(1);
    await b.stage.stop();
  });
  test("a wait after playback was established is not reported as a failed start", async () => {
    const b = await nudged();
    b.options.drift = null;
    for (let i = 0; i < 3; i++) {
      await b.advance(5); expect(b.statuses.at(-1)).toBe("playing");
      b.clock.advance(250);
    }
    expect(b.statuses.at(-1)).toBe("warming"); expect(b.details.at(-1)).toBe(pictureLost);
    await b.stage.stop();
  });
  test("a clipped boundary callback after a 100 ms flush is dropped without replacing the player or extending freezeMs", async () => {
    const b = await nudged();
    // Flush takes 100 ms on slow software graphics; boundary mediaTime lands ~95 ms past lastSample (1.967 s).
    b.frame(100, 2.062);
    await b.tick();
    expect(b.releases).toBe(0);
    expect(b.requests.filter(r => r.op === "feedback").at(-1)).toMatchObject({ presented: null });
    // Freeze deadline was NOT extended: remaining 150 ms still triggers gap() at 250 ms total.
    b.clock.advance(149); expect(b.statuses.at(-1)).toBe("playing");
    b.clock.advance(1); expect(b.statuses.at(-1)).toBe("warming"); expect(b.releases).toBe(0);
    await b.stage.stop();
  });
  test("unrelated, repeated, late, distant and genuinely regressing frames still shield", async () => {
    const plain = bench(); await plain.tick(); await plain.advance(1);
    plain.frame(27, 1.47555); expect(plain.releases).toBe(1); await plain.stage.stop();
    for (const bad of ["repeat", "late", "distant", "regress", "jump", "waiting", "seeking"] as const) {
      const b = await nudged();
      if (bad === "repeat") { b.frame(27, 1.97555); b.frame(10, 1.978); }
      if (bad === "late") { b.frame(125, 2.1); b.frame(125, 2.11); }
      if (bad === "distant") b.frame(27, 2.01);
      if (bad === "regress") b.frame(27, 1.933);
      if (bad === "jump") b.frame(27, 3.967);
      if (bad === "waiting" || bad === "seeking") b.video.dispatchEvent(new Event(bad));
      expect(b.releases).toBe(1);
      await b.stage.stop();
    }
  });
});

describe("no_live_jump", () => {
  for (const flag of ["holes", "noProgress"] as const) test(`${flag}: no seek, two rebuilds, then a wait without a player`, async () => {
    const b = bench(); b.options[flag] = true;
    for (let i = 0; i < 4; i++) await b.tick();
    expect(b.video.seeks).toEqual([]); expect(b.releases).toBe(3);
    expect(b.statuses.at(-1)).toBe("warming"); expect(b.count("stop")).toBe(1); await b.stage.stop();
  });
  test("waiting, frozen picture, expired lease and autoplay gesture", async () => {
    const b = bench(); b.options.blocked = true; await b.tick();
    expect(b.statuses.at(-1)).toBe("gesture"); await b.advance(40); b.options.blocked = false; b.stage.resume(); await settle();
    expect(b.video.seeks.at(-1)).toBe(11.2); expect(b.video.paused).toBeFalse(); b.video.dispatchEvent(new Event("waiting"));
    expect(b.releases).toBe(1); await b.tick(); b.clock.advance(999);
    expect(b.releases).toBe(1); b.clock.advance(1); // The read lease still ends a start that shows nothing.
    expect(b.releases).toBe(2); b.options.hold = true; await b.tick(); b.clock.advance(1000);
    expect(b.releases).toBe(3); expect(b.statuses.at(-1)).toBe("warming"); await b.stage.stop();
  });
});

describe("starting on a slow computer", () => {
  test("a first frame that takes 1.5 s keeps its player and then plays", async () => {
    const b = bench(); await b.tick(); await b.unpainted(1500);
    expect(b.releases).toBe(0); expect(b.statuses).not.toContain("playing");
    await b.advance(4);
    expect(b.statuses.at(-1)).toBe("playing");
    expect(b.releases).toBe(0); expect(b.video.seeks).toEqual([1.2]);
    expect(b.requests.filter(r => r.op === "start")).toHaveLength(1);
    await b.stage.stop();
  });
  test("its own seek, reported only after play() has resolved, does not cost the player", async () => {
    const b = bench(); b.options.lateSeek = true; await b.tick(); await settle();
    expect(b.releases).toBe(0); expect(b.video.seeks).toEqual([1.2]);
    b.video.dispatchEvent(new Event("seeking")); // A second seek is not ours.
    expect(b.releases).toBe(1); await b.stage.stop();
  });
  test("a frame from before the jump to the delayed moment is ignored and extends nothing", async () => {
    const b = bench(); await b.tick();
    b.frame(125, 0); await b.tick();
    expect(b.releases).toBe(0);
    expect(b.requests.filter(r => r.op === "feedback").at(-1)).toMatchObject({ presented: null });
    b.frame(100); expect(b.statuses).not.toContain("playing");
    b.frame(25); expect(b.statuses.at(-1)).toBe("playing");
    await b.stage.stop();
    const stuck = bench(); await stuck.tick();
    for (let i = 0; i < 24; i++) { stuck.frame(125, 0); if (i % 2) await stuck.tick(); }
    expect(stuck.releases).toBe(1); expect(stuck.statuses).not.toContain("playing");
    await stuck.stage.stop();
  });
  test("a paint gap right after the picture appears hides it at 250 ms, keeps the player, and needs steady frames to show it again", async () => {
    const b = bench(); await b.tick(); await b.advance(1);
    expect(b.statuses.at(-1)).toBe("playing");
    b.clock.advance(249); expect(b.statuses.at(-1)).toBe("playing");
    b.clock.advance(1); expect(b.statuses.at(-1)).toBe("warming");
    b.video.position += 0.25; await b.tick(); await b.unpainted(750);
    b.options.drift = 400;
    b.frame(125); b.frame(125); b.frame(125); await b.tick();
    expect(b.statuses.at(-1)).toBe("warming"); expect(b.video.rates).toEqual([]);
    b.frame(125); expect(b.statuses.at(-1)).toBe("warming");
    b.frame(125); expect(b.statuses.at(-1)).toBe("playing");
    expect(b.releases).toBe(0); expect(b.video.seeks).toEqual([1.2]);
    await b.stage.stop();
  });
  test("a start that never paints says so within 10 seconds and waits without a player or reader", async () => {
    const b = bench(); await b.tick();
    while (b.details.at(-1) !== startFailed && b.clock.time < 60000) await b.unpainted(250);
    expect(b.clock.time).toBeGreaterThan(3000); expect(b.clock.time).toBeLessThanOrEqual(10000);
    expect(b.statuses.at(-1)).toBe("warming"); expect(b.statuses).not.toContain("playing");
    expect(b.releases).toBe(3); expect(b.clock.deadlines.size).toBe(0);
    expect(b.requests.at(-1)).toMatchObject({ op: "stop" }); expect(b.holder()).toBeNull();
    await b.stage.stop();
  });
  test("a start that only stutters is never shown as playing and waits within 32 seconds", async () => {
    const b = bench(); await b.tick();
    while (b.details.at(-1) !== startFailed && b.clock.time < 60000) { await b.unpainted(250); b.frame(125); }
    expect(b.clock.time).toBeGreaterThan(20000); expect(b.clock.time).toBeLessThanOrEqual(32000);
    expect(b.statuses.at(-1)).toBe("warming"); expect(b.statuses).not.toContain("playing");
    expect(b.releases).toBe(3); expect(b.clock.deadlines.size).toBe(0); await b.stage.stop();
  });
  test("a freeze in established playback still replaces the player at 250 ms", async () => {
    const b = bench(); await b.tick(); await b.advance(4);
    b.clock.advance(249); expect(b.releases).toBe(0); expect(b.statuses.at(-1)).toBe("playing");
    b.clock.advance(1); expect(b.releases).toBe(1); expect(b.statuses.at(-1)).toBe("warming");
    await b.stage.stop();
  });
  test("expired reading rights end a slow start on time", async () => {
    const b = bench(); await b.tick(); const old = b.video;
    b.options.delayHost = true; void b.stage.tick(); await settle();
    b.clock.advance(999); expect(b.releases).toBe(0);
    b.clock.advance(1); expect(b.releases).toBe(1);
    expect(old.muted && old.paused).toBeTrue(); expect(b.statuses).not.toContain("playing");
    await b.stage.stop();
  });
  test("Stop during a slow start ends it at once and ignores late frames", async () => {
    const b = bench(); await b.tick(); await b.unpainted(500);
    expect(b.releases).toBe(0);
    const late = b.video.frame!;
    const stopped = b.stage.stop();
    expect(b.releases).toBe(1); expect(b.statuses.at(-1)).toBe("stopped"); expect(await stopped).toBeTrue();
    late(b.clock.time, { presentationTime: b.clock.time, presentedFrames: 9, mediaTime: 1.7 } as VideoFrameCallbackMetadata);
    b.clock.advance(20000); await b.tick();
    expect(b.statuses.at(-1)).toBe("stopped"); expect(b.clock.deadlines.size).toBe(0);
    expect(b.requests.filter(r => r.op === "stop")).toHaveLength(1);
  });
});

test("feedback before query: native stale_plan shields and starts a new reader at the delayed edge", async () => {
  const b = bench(); await b.tick(); const old = b.video;
  b.options.rejectFeedback = "stale_plan"; await b.advance(1);
  expect(b.requests.slice(-2)).toMatchObject([{ op: "feedback", target: active }, { op: "start", target: active }]);
  expect(old.muted && old.paused).toBeTrue(); expect(b.releases).toBe(1);
  expect(b.statuses.at(-1)).toBe("warming"); expect(b.video.seeks).toEqual([1.45]);
  b.options.rejectFeedback = ""; await b.advance(1);
  expect(b.requests.at(-1)).toMatchObject({ op: "query", target: { revision: "2" } });
  expect(b.statuses.at(-1)).toBe("playing"); await b.stage.stop();
});
for (const reason of ["stale_view", "denied"] as const) test(`feedback ${reason} remains terminal`, async () => {
  const b = bench(); await b.tick(); b.options.rejectFeedback = reason; await b.advance(1);
  expect(b.statuses.at(-1)).toBe("stopped");
  expect(b.requests.filter(r => r.op === "start")).toHaveLength(1);
});

describe("coming back by itself", () => {
  /** Established playback whose player then freezes three times within a minute. */
  async function failing(b = bench()) {
    await b.tick();
    for (let i = 0; i < 3; i++) { await b.advance(5); expect(b.statuses.at(-1)).toBe("playing"); b.clock.advance(250); }
    await settle();
    return b;
  }
  test("three freezes in a minute lead to a wait, then to playback at the same delay", async () => {
    const b = await failing(); const old = b.video, starts = b.count("start");
    expect(b.statuses.at(-1)).toBe("warming"); expect(b.details.at(-1)).toBe(pictureLost);
    // Nothing is held while waiting: no player, reader, lease or timer.
    expect(b.releases).toBe(3); expect(b.count("stop")).toBe(1); expect(b.holder()).toBeNull(); expect(b.clock.deadlines.size).toBe(0);
    const requests = b.requests.length; b.clock.advance(4900); await b.tick();
    expect(b.requests).toHaveLength(requests);
    b.clock.advance(100); await b.tick();
    expect(b.count("start")).toBe(starts + 1); expect(b.video).not.toBe(old);
    expect(b.requests.filter(r => r.op === "start").every(r => r.delay_ms === 12000)).toBeTrue();
    expect(b.statuses.at(-1)).toBe("warming"); // Covered until real frames arrive.
    // The player begins at the moment that is 12 seconds old now, not where it froze.
    const plan = snapshot(active, b.clock.time, 1, 0).state.plan;
    expect(b.video.seeks[0] * 1000 + (Math.floor((1200 + b.clock.time) / 1000) - 1) * 1000 + origin).toBeCloseTo(plan.planned_target_ms, 0);
    await b.advance(4); expect(b.statuses.at(-1)).toBe("playing");
    expect(b.statuses).not.toContain("stopped"); expect(await b.stage.stop()).toBeTrue(); expect(b.count("stop")).toBe(2);
  });
  test("a player that keeps failing is tried at a bounded rate for as long as it takes", async () => {
    const b = bench(), created: number[] = [], create = b.io.create;
    b.io.create = () => { created.push(b.clock.time); return create(); };
    b.options.noProgress = true;
    while (b.clock.time < 600000) { b.clock.advance(250); await b.tick(); }
    expect(b.statuses).not.toContain("stopped"); expect(b.statuses).not.toContain("playing");
    expect(created.filter(t => t <= 60000).length).toBeLessThanOrEqual(7);
    for (const from of created.filter(t => t > 60000)) {
      expect(created.filter(t => t >= from && t < from + 60000).length).toBeLessThanOrEqual(3);
    }
    expect(b.count("stop")).toBe(b.count("start") - 2); // The two quick replacements reuse the station without a stop.
    b.options.noProgress = false; expect(await b.untilStart()).toBeLessThanOrEqual(30250);
    await b.advance(4); expect(b.statuses.at(-1)).toBe("playing"); await b.stage.stop();
  });
  test("a minute of good playback makes the next wait short again", async () => {
    const b = await failing(); b.options.noProgress = true;
    expect(await b.untilStart()).toBe(5000); expect(await b.untilStart()).toBe(10000);
    b.options.noProgress = false; expect(await b.untilStart()).toBe(20000);
    await b.advance(260); expect(b.statuses.at(-1)).toBe("playing");
    b.options.noProgress = true; b.clock.advance(250);
    for (let i = 0; i < 3; i++) await b.tick();
    expect(b.details.at(-1)).toBe(pictureLost); expect(await b.untilStart()).toBe(5000); await b.stage.stop();
  });
  test("stop during the wait works at once and never stops the reader twice", async () => {
    const b = await failing(); const requests = b.requests.length;
    expect(await b.stage.stop()).toBeTrue(); expect(b.statuses.at(-1)).toBe("stopped");
    b.clock.advance(60000); await b.tick();
    expect(b.requests).toHaveLength(requests); expect(b.count("stop")).toBe(1); expect(b.statuses.at(-1)).toBe("stopped");
  });
  test("a host that does not answer for a while hides the picture and playback returns", async () => {
    for (const op of ["query", "feedback", "clock"] as const) {
      const b = bench(); await b.tick(); await b.advance(5);
      if (op === "clock") await b.advance(40 - 6); // The next clock check is due.
      b.options.unanswered = op; for (let i = 0; i < 12; i++) { b.frame(125); b.frame(125); void b.stage.tick(); await settle(); }
      expect(b.statuses.at(-1)).toBe("warming"); expect(b.releases).toBeGreaterThan(0);
      b.options.unanswered = "";
      await b.untilStart(); await b.advance(4);
      expect(b.statuses.at(-1)).toBe("playing"); expect(b.statuses).not.toContain("stopped");
      await b.stage.stop(); expect(b.holder()).toBeNull();
    }
  });
  test("a start that answers too late is given back once, and only then tried again", async () => {
    const b = bench(); await b.tick(); await b.advance(5); b.clock.advance(250);
    b.options.holdStart = true; void b.stage.tick(); await settle(); b.clock.advance(1000); await settle();
    expect(b.details.at(-1)).toBe(pictureLost); const starts = b.count("start");
    b.clock.advance(20000); await b.tick(); expect(b.count("start")).toBe(starts); expect(b.count("stop")).toBe(0);
    b.options.holdStart = false; b.finishStart(); await settle();
    expect(b.count("stop")).toBe(1); expect(b.holder()).toBeNull();
    await b.tick(); expect(b.count("start")).toBe(starts + 1);
    await b.advance(4); expect(b.statuses.at(-1)).toBe("playing"); await b.stage.stop();
  });
  test("a stop without an answer is settled before the next start", async () => {
    const b = bench(); b.options.lostStop = true; await failing(b);
    expect(b.holder()).toBeNull(); await b.untilStart(); await b.advance(4);
    expect(b.count("stop")).toBe(2); expect(b.statuses.at(-1)).toBe("playing"); await b.stage.stop();
  });
  test("a busy retry waits again, but a display that someone else took stays theirs", async () => {
    const b = await failing(); b.options.rejectStart = "busy"; await b.untilStart();
    expect(b.statuses.at(-1)).toBe("warming"); expect(b.details.at(-1)).toBe(pictureLost);
    b.options.rejectStart = ""; b.takeOver(); const stops = b.count("stop"); await b.untilStart();
    expect(b.statuses.at(-1)).toBe("stopped"); expect(b.count("stop")).toBe(stops); expect(b.holder()).toStartWith("9");
    b.clock.advance(60000); const requests = b.requests.length; await b.tick(); expect(b.requests).toHaveLength(requests);
  });
  test("a denied or unready display ends the retries", async () => {
    for (const reason of ["denied", "invalid_mode", "stale_view"] as const) {
      const b = await failing(); b.options.rejectStart = reason; await b.untilStart();
      expect(b.statuses.at(-1)).toBe("stopped"); expect(b.details.at(-1)).toBeDefined(); expect(b.clock.deadlines.size).toBe(0);
    }
  });
  test("a codec that is refused after a wait is final", async () => {
    const b = await failing(); b.options.denyAudio = true; await b.untilStart();
    expect(b.statuses.at(-1)).toBe("unsupported"); expect(b.holder()).toBeNull();
  });
  test("losing the camera during the wait does not shorten it or hold a reader", async () => {
    const b = await failing(); b.stage.setSignalLost(true); b.clock.advance(2000); await b.tick();
    b.stage.setSignalLost(false); expect(b.details.at(-1)).toBe(pictureLost); expect(b.holder()).toBeNull();
    expect(await b.untilStart()).toBe(3000); await b.advance(4); expect(b.statuses.at(-1)).toBe("playing"); await b.stage.stop();
  });
  for (const [what, axis, wait] of [["at once from the same moment", true, 0], ["after the same time, if the desktop side cannot go on", false, 1]] as const)
  test(`an early Play comes back without a person, ${what}`, async () => {
    const b = bench(); let heldFrom = 0, locked = 0, latest = 12000; const starts: unknown[] = [], seen = new Set<number>();
    const port: DelayPort = { async step(request) {
      if (request.op === "start") { heldFrom = b.clock.time; latest = request.delay_ms; starts.push(request.from); locked = request.from ? latest : 0; if (locked) b.rebase(); }
      const elapsed = b.clock.time - heldFrom;
      if (!locked && request.op !== "start" && elapsed >= latest) { locked = latest; b.rebase(); }
      if (request.op === "play") { locked = elapsed; b.rebase(); }
      const reply = await b.port.step(request.op === "play" ? { op: "query", target: request.target } : request);
      if (reply.kind !== "snapshot") return reply;
      const held = { ...reply, anchor_seq: seq(0), ...(axis ? { anchor_axis: ready.state.plan.range.axis } : {}), configured_delay_ms: locked || latest };
      if (locked && reply.state.kind === "ready") {
        const edge = reply.state.plan.planned_target_ms + locked;
        return { ...held, edge_pts_ms: edge, completed_start_ms: edge };
      }
      return { ...held, buffer_sufficient: false, state: { kind: "warming", buffered_ms: elapsed, required_ms: latest } };
    } };
    const player = createPublicPlayback(port, idle, 12000, b.io, (s, detail) => { b.statuses.push(s); b.details.push(detail); }, () => false, "held");
    const run = async (quarters: number) => { for (let i = 0; i < quarters; i++) { b.frame(125); b.frame(125); await player.tick(); await settle(); seen.add(player.delay); } };
    await player.tick(); await run(29); player.playNow(); await settle(); await run(5);
    expect(b.statuses.at(-1)).toBe("playing"); const picked = player.delay; expect(picked).toBe(7250);
    seen.clear(); b.clock.advance(250); await player.tick(); await run(4);
    if (wait) expect(player.warmup()).toMatchObject({ requiredMs: picked });
    await run(wait ? 40 : 4);
    expect(b.statuses.at(-1)).toBe("playing"); expect([...seen]).toEqual([picked]);
    expect(starts).toEqual([undefined, axis ? { axis: ready.state.plan.range.axis, seq: seq(0), play: true } : undefined]); await player.stop();
  });
  test("the camera keeps running through the wait, and Stop ends both", async () => {
    const b = bench(), capture = createCaptureSim();
    const session = createDelaySession(b.port, idle, capture.port,
      (target, delay, show) => createPublicPlayback(b.port, target, delay, b.io, show), () => false);
    try {
      await session.camera().refresh(); await session.start(12000); await settle();
      b.options.noProgress = true;
      for (let i = 0; i < 4; i++) { b.video.dispatchEvent(new Event("error")); b.clock.advance(250); await new Promise(r => setTimeout(r, 260)); }
      expect(session.status()).toBe("warming"); expect(session.detail()).toBe(startFailed);
      expect(session.canReview()).toBeFalse(); expect(session.idle()).toBeFalse(); expect(session.camera().running()).toBeTrue();
      expect(b.holder()).toBeNull(); const stops = b.count("stop");
      session.stop(); await settle();
      expect(session.status()).toBe("stopped"); expect(capture.getActiveRun()).toBeUndefined(); expect(b.count("stop")).toBe(stops);
    } finally { session.stop(); }
  });
});

test("a player that slept is hidden at its first frame, before any clock that stood still can tell", async () => {
  const b = bench(); let slept = 0;
  b.io.wall = () => b.clock.time + slept;
  await b.tick(); await b.advance(4); expect(b.statuses.at(-1)).toBe("playing");
  const old = b.video;
  slept = 600; b.frame(33); expect(b.statuses.at(-1)).toBe("playing"); // A small correction of the time of day.
  slept = 3_600_000; b.frame(33);
  expect(b.statuses.at(-1)).toBe("warming"); expect(old.muted && old.paused).toBeTrue();
  await b.stage.stop();
});

test("a delay picked before a sleep is reached again by a new player without a person", async () => {
  const b = bench(); let from = 0, locked = 0;
  const port: DelayPort = { async step(request) {
    if (request.op === "start") { from = b.clock.time; locked = 0; expect(request).toMatchObject({ delay_ms: 12000, anchor: "held" }); }
    const elapsed = b.clock.time - from;
    if (request.op === "play") { locked = elapsed; b.rebase(); }
    const reply = await b.port.step(request.op === "play" ? { op: "query", target: request.target } : request);
    if (reply.kind !== "snapshot") return reply;
    const held = { ...reply, anchor_seq: seq(0), configured_delay_ms: locked || 12000 };
    if (locked && reply.state.kind === "ready") {
      const edge = reply.state.plan.planned_target_ms + locked;
      return { ...held, edge_pts_ms: edge, completed_start_ms: edge };
    }
    return { ...held, buffer_sufficient: false, state: { kind: "warming", buffered_ms: elapsed, required_ms: 12000 } };
  } };
  const player = createPublicPlayback(port, idle, 12000, b.io, s => { b.statuses.push(s); }, () => false, "held", 7250);
  await player.tick(); expect(player.warmup()).toMatchObject({ requiredMs: 7250 });
  for (let i = 0; i < 40; i++) { b.frame(125); b.frame(125); await player.tick(); await settle(); }
  expect(b.statuses.at(-1)).toBe("playing");
  expect(player.delay).toBeGreaterThanOrEqual(7250); expect(player.delay).toBeLessThanOrEqual(7290);
  await player.stop();
});

test("camera reconnect shields the old decoder and resumes with a fresh reader", async () => {
  const b = bench(); await b.tick(); await b.advance(1);
  const old = b.video;
  b.stage.setSignalLost(true);
  expect(old.muted && old.paused).toBeTrue();
  expect(b.statuses.at(-1)).toBe("warming");
  const count = b.requests.length;
  await b.advance(12);
  expect(b.requests.length).toBe(count);
  b.stage.setSignalLost(false);
  await b.advance(2);
  expect(b.requests[count]).toMatchObject({ op: "start", target: active });
  expect(b.video).not.toBe(old);
  expect(b.statuses.at(-1)).toBe("playing");
  await b.stage.stop();
});

test("metadata-only losses throttle retries without spending decoder rebuilds", async () => {
  const b = bench(); b.options.losses = 3;
  await b.tick(); await b.tick(); expect(b.requests.filter(r => r.op === "start")).toHaveLength(1);
  await b.advance(3); expect(b.releases).toBe(0); expect(b.video.seeks).toEqual([1.95]);
  for (let i = 0; i < 2; i++) { b.video.dispatchEvent(new Event("waiting")); await b.tick(); }
  await b.advance(1); expect(b.statuses.at(-1)).toBe("playing"); expect(b.releases).toBe(2);
  await b.stage.stop();
});

test("prolonged loss: only the replacements at 61000 and 61250 ms may start", async () => {
  const b = bench(); await b.tick();
  b.video.dispatchEvent(new Event("waiting")); b.options.losses = 1; await b.tick();
  const created: number[] = [], create = b.io.create;
  b.io.create = () => { created.push(b.clock.time); return create(); };
  for (const now of [61000, 61250, 61500]) {
    b.clock.advance(now - b.clock.time); await b.tick();
    if (!b.video.paused) b.video.dispatchEvent(new Event("waiting"));
  }
  expect(created).toEqual([61000, 61250]);
  expect(b.releases).toBe(3); expect(b.statuses.at(-1)).toBe("warming"); expect(b.holder()).toBeNull();
  expect(b.clock.deadlines.size).toBe(0); await b.stage.stop();
});

test("stop immediately targets owned reader then releases a late winning replacement", async () => {
  const b = bench(); await b.tick(); b.video.dispatchEvent(new Event("waiting"));
  b.options.holdStart = true; const pending = b.stage.tick(); await settle();
  expect(b.requests.at(-1)).toMatchObject({ op: "start", target: active });
  const stopped = b.stage.stop(); expect(b.requests.at(-1)).toEqual({ op: "stop", target: active });
  expect(await stopped).toBeFalse(); // The replacement won, but its reply is delayed.
  b.finishStart(); await pending; await settle();
  expect(b.requests.filter(r => r.op === "stop")).toEqual([{ op: "stop", target: active },
    { op: "stop", target: { ...active, revision: "2", reader: `${"1".repeat(32)}-2` } }]);
  expect(b.releases).toBe(1); expect(b.clock.deadlines.size).toBe(0);
});
test("stop verifies idle revision without following an unrelated target", async () => {
  for (const bad of [false, true]) {
    const b = bench(); await b.tick(); b.options.badStop = bad;
    expect(await b.stage.stop()).toBe(!bad); await b.stage.stop();
    expect(b.requests.filter(r => r.op === "stop")).toEqual([{ op: "stop", target: active }]);
  }
});

test("an unqualified clock stops before media evidence is generated", async () => {
  const b = bench(); b.options.clockRtt = 21; await b.tick();
  expect(b.statuses).toEqual(["unsupported"]); expect(b.requests.every(r => r.op === "clock")).toBeTrue();
  expect(b.ops).toHaveLength(1);
});

test("operator activation calls play synchronously during a held refill", async () => {
  const b = bench(); b.options.blocked = true; await b.tick();
  b.options.hold = true; await b.advance(8);
  expect(b.video.source.sourceBuffers[0].updating).toBeTrue();
  b.options.blocked = false; b.stage.resume(); b.stage.resume();
  expect(b.video.playCalls).toBe(2); expect(b.video.paused).toBeFalse();
  b.options.hold = false; b.finish(); await settle(); await b.advance(1);
  expect(b.statuses.at(-1)).toBe("playing"); expect(b.collision).toBeFalse(); await b.stage.stop();
});

test("clock_uncertainty: minimum of eight RTTs, inclusive boundary", async () => {
  for (const min of [20, 21]) {
    let time = 0, calls = 0;
    const clock = await measureClock({ async step() {
      const begin = time; time += ++calls === 5 ? min : 30;
      return { kind: "clocked", node_ms: begin + 50 };
    } }, () => time);
    expect(calls).toBe(8); expect(clock).toEqual({ offset: 50 - min / 2, uncertainty: min / 2, qualified: min === 20 });
  }
});

test("two_hour_bounds: continuous simulated playback, pruned evidence and queues", async () => {
  const b = bench(); await b.tick();
  let maxPairs = 0, maxBytes = 0, maxSpan = 0, echoes = 0, removals = 0;
  for (let i = 0; i < 7200; i++) {
    await b.advance(4);
    const usage = b.stage.usage()!;
    maxPairs = Math.max(maxPairs, usage.pairs); maxBytes = Math.max(maxBytes, usage.bytes); maxSpan = Math.max(maxSpan, usage.span);
    if (usage.plans > 2 || b.clock.deadlines.size > 2) throw new Error("unbounded grants or timers");
    for (const r of b.requests) {
      if (r.op === "clock") echoes++;
      if (r.op === "feedback") removals += r.events.filter(e => e.kind === "removed").length;
    }
    b.requests.length = b.ops.length = b.statuses.length = 0;
  }
  expect(maxPairs).toBeLessThanOrEqual(12); expect(maxBytes).toBeLessThanOrEqual(24 * 1024 ** 2);
  expect(maxSpan).toBeLessThanOrEqual(12000); expect(removals).toBeGreaterThan(14380);
  expect(echoes).toBe(721 * 8); expect(b.releases).toBe(0); expect(b.collision).toBeFalse();
  expect(b.video.seeks).toEqual([1.2]); b.stage.stop(); expect(b.clock.deadlines.size).toBe(0);
}, 30000);

describe("proof_limits", () => {
  const zero = { live_jumps: 0, uncommanded_seeks: 0, rebuilds: 0, ingest_gaps: 0, obs_losses: 0, throttles: 0,
    decode_saturations: 0, swap_pressure: 0, oom: 0, telemetry_loss: 0, queue_overflows: 0, clients: 0,
    creator_mutations: 0, persisted_media: 0 };
  const caps = { peak_pairs: 12, peak_span_ms: 12000, peak_resident_bytes: 24 * 1024 ** 2,
    peak_pending_bytes: 5 * 1024 ** 2, peak_queue: 4096, peak_gets: 1, peak_updates: 1 };
  const limit = { ...zero, ...caps, uncertainty: 0, frames: 1000, readable: 999, median: 300, min: -150, p95: 500,
    firstMedian: 200, lastMedian: 300, freeze: 249, witnessFreeze: 249, framesTotal: 108000, drops: 108,
    burst: 3, skew: 100, rssDelta: 64, slope: 1, cpu: 79, thermal: 10 };
  test("exact thresholds pass, one-unit breaches fail independently", () => {
    expect(failures(limit)).toEqual([]);
    for (const [key, value] of Object.entries({ ...zero, ...caps, median: 300, p95: 500, lastMedian: 300,
      freeze: 249, witnessFreeze: 249, drops: 108, burst: 3, skew: 100, rssDelta: 64, slope: 1, cpu: 79 })) {
      expect(failures({ ...limit, [key]: value + 1 })).toHaveLength(1);
    }
    for (const [key, value] of Object.entries({ median: -301, min: -151, readable: 998, thermal: 9 })) {
      expect(failures({ ...limit, [key]: value })).toHaveLength(1);
    }
    const uncertain = { ...limit, uncertainty: 50, median: 250, min: -100, p95: 450, lastMedian: 200 };
    expect(failures(uncertain)).toEqual([]);
    expect(failures({ ...uncertain, uncertainty: 51 })).toContain("uncertainty");
    expect(failures({ ...uncertain, firstMedian: 199 })).toEqual(["change"]);
  });
  test("reduces a complete synthetic hour without pooling, rejects missing evidence", () => {
    const setup = { build: "fixture", os: "os", webview: "web", decoder: "decoder", cpu: "cpu", gpu: "gpu",
      ram: "ram", sensors: "sensors", obs: "obs", camera: "camera", display: "display", ambient_c: 20 };
    const run = { kind: "run", run_id: "test", delay_ms: 45000, warmup_ms: 60000, source_fps: 30, witness_fps: 120,
      clock_hz: 60, uncertainty_ms: 10, cold: true, offline: true, verified_start: true,
      manual_checks: true, creator_unchanged: true, setup };
    const trace = [JSON.stringify(run), ...Array.from({ length: 3600 }, (_, second) => JSON.stringify({ ...zero, ...caps,
      kind: "second", run_id: "test", second, frames_total: 30, drops: second < 108 ? 1 : 0, drop_burst: 1, short_stalls: 0, freeze_ms: 0,
      flash_skew_ms: second % 60 ? null : -100, cpu_margin_c: 15, gpu_margin_c: 10, rss_mib: 100 + second / 60,
      cpu_pct: 79, obs_cpu_pct: 32, obs_rss_mib: 100 }))].join("\n");
    const header = "run_id,frame,at_us,direct_ms,tv_ms\n";
    const frame = (i: number, jump = 5000, blank = false) => {
      const direct = Math.round(Math.floor(i / 2) * 1000 / 60) + 45100 + jump;
      // Keep the independent 60 Hz clock continuous. The 30 Hz TV briefly
      // holds at five minutes, then runs 80 ms further behind.
      const tick = Math.round(Math.floor(i / 4) * 1000 / 30);
      const tv = (i < 36000 ? tick : Math.max(299967, tick - 80)) + jump;
      return `test,${i},${Math.round(i * 1e6 / 120)},${blank ? "," : `${direct},${tv}`}`;
    };
    const csv = header + Array.from({ length: 432000 }, (_, i) => frame(i)).join("\n");
    const report = reduceProof(csv, trace);
    expect(report.failed).toEqual([]);
    expect(report.metrics).toMatchObject({ frames: 432000, p95: 197, min: 100, max: 197, median: 180, drops: 108,
      firstMedian: 108, lastMedian: 188, thermal: 10, skew: 100, cpu: 79 });
    expect((report.metrics as { slope?: number }).slope).toBeCloseTo(1, 8);
    const replacePrefix = (fn: (i: number) => string) => header + Array.from({ length: 240 }, (_, i) => fn(i)).join("\n") +
      csv.slice(csv.indexOf("\ntest,240,"));
    expect(() => reduceProof(replacePrefix(i => frame(i, 5000, i >= 60 && i < 180)), trace)).toThrow("unresolved witness freeze");
    expect(() => reduceProof(replacePrefix(i => frame(i, i < 60 ? 0 : 5000)), trace)).toThrow("direct clock progression");
    // Both endpoints pass the origin check, but 67 ms in 8.334 ms is impossible at 60 Hz, U=10 ms.
    const jump = replacePrefix(i => i < 9 ? `test,${i},${Math.round(i * 1e6 / 120)},${i < 5 ? 50100 : 50167},5000` : frame(i));
    expect(() => reduceProof(jump, trace)).toThrow("adjacent direct clock progression");
    const cumulative = trace.replace(/"second":(\d+),"frames_total":30,"drops":\d/g,
      (_, n) => `"second":${n},"frames_total":${(Number(n) + 1) * 30},"drops":1`);
    expect(() => reduceProof(csv, cumulative)).toThrow("per-second frames_total");
    expect(() => reduceProof(csv, trace.replaceAll('"frames_total":30', '"frames_total":31'))).toThrow("hourly frames_total");
    expect(() => reduceProof(header, trace)).toThrow("continuous hour");
    expect(() => reduceProof(header, trace.replace('"second":1,', '"second":2,'))).toThrow("second sequence");
    expect(() => reduceProof(header, trace.replace('"cpu_margin_c":15,', ""))).toThrow("throttle margins");
  });
});

describe("live still transport", () => {
  test("stageLiveStill validates headers, size cap, and propagates HTTP refusals", async () => {
    const jpeg = new Uint8Array([0xff, 0xd8, 0x01, 0x02, 0xff, 0xd9]);
    const makeTransport = (response: Response): StageTransport => ({
      windows: false,
      async fetch(url, init) {
        expect(url).toBe("rfcache://localhost/live/v1/still");
        expect(init.method).toBe("GET");
        expect(init.cache).toBe("no-store");
        expect(init.credentials).toBe("omit");
        expect(init.headers).toBeUndefined();
        return response;
      },
    });
    const ac = new AbortController();
    const ok = await stageLiveStill(
      makeTransport(new Response(jpeg, {
        status: 200,
        headers: {
          "x-rf-proto": "1",
          "content-type": "image/jpeg",
          "cache-control": "no-store",
          "x-rf-seq": "42",
          "x-rf-pts-ms": "12000",
          "content-length": String(jpeg.byteLength),
        },
      })),
      ac.signal,
    );
    expect(ok.seq).toBe("42");
    expect(ok.ptsMs).toBe(12000);
    expect(Array.from(ok.bytes)).toEqual(Array.from(jpeg));

    for (const status of [403, 404, 422, 429, 503]) {
      let caught: unknown;
      try {
        await stageLiveStill(
          makeTransport(new Response(null, { status, headers: { "x-rf-proto": "1", "cache-control": "no-store" } })),
          ac.signal,
        );
      } catch (err) {
        caught = err;
      }
      expect(caught).toBeInstanceOf(StageHttpError);
      expect((caught as StageHttpError).status).toBe(status);
    }

    await expect(stageLiveStill(
      makeTransport(new Response(new Uint8Array(LIVE_STILL_MAX_BYTES + 1), {
        status: 200,
        headers: {
          "x-rf-proto": "1",
          "content-type": "image/jpeg",
          "cache-control": "no-store",
          "x-rf-seq": "1",
          "x-rf-pts-ms": "1000",
          "content-length": String(LIVE_STILL_MAX_BYTES + 1),
        },
      })),
      ac.signal,
    )).rejects.toThrow("Invalid live still response");

    await expect(stageLiveStill(
      makeTransport(new Response(jpeg, {
        status: 200,
        headers: {
          "x-rf-proto": "1",
          "content-type": "image/jpeg",
          "cache-control": "public, max-age=60",
          "x-rf-seq": "1",
          "x-rf-pts-ms": "1000",
        },
      })),
      ac.signal,
    )).rejects.toThrow("Invalid live still response");
  });
});


function previewSession() {
  const b = bench();
  let starts = 0;
  const capture = createCaptureSim({ onStart: () => starts++ });
  const session = createDelaySession(b.port, idle, capture.port,
    (target, delay, show) => createPublicPlayback(b.port, target, delay, b.io, show), () => false);
  return { session, capture, starts: () => starts };
}

test("preview-to-Start handover reuses the camera run", async () => {
  const { session, capture, starts } = previewSession();
  try {
    await session.camera().refresh();
    expect(await session.camera().startPreview()).toBeTrue();
    const run = capture.getActiveRun();
    await session.start(12000);
    expect(session.camera().previewing()).toBeFalse();
    expect(capture.getActiveRun()).toBe(run);
    expect(starts()).toBe(1);
    expect(session.status()).not.toBe("identify");
  } finally { session.stop(); }
});

test("preview loss stays in identify and says what to do", async () => {
  const { session, capture } = previewSession();
  try {
    await session.camera().refresh();
    await session.camera().startPreview();
    capture.setSignalLost(true);
    await session.checkCamera();
    expect(session.status()).toBe("identify");
    expect(session.camera().message()).toContain("The camera stopped. Check its cable at both ends");
    expect(session.camera().canStart()).toBeTrue();
    expect(capture.getActiveRun()).toBeUndefined();
  } finally { session.stop(); }
});


test("preview stop acknowledgement fences probe and camera replacement", async () => {
  for (const action of ["probe", "device", "obs"]) {
    const capture = createCaptureSim();
    let ack!: () => void;
    const stopped = new Promise<void>(resolve => { ack = resolve; });
    const ops: string[] = [];
    const camera = createCameraSetup({ async step(request) {
      ops.push(request.op);
      if (request.op === "stop") await stopped;
      return capture.port.step(request);
    } });
    try {
      await camera.refresh();
      await camera.startPreview();
      const current = camera.device();
      const next = camera.catalog()!.devices[1];
      const pending = action === "probe" ? camera.startProbe() : action === "device" ? camera.selectDevice(next) : camera.setBackup(true);
      await settle();
      expect(camera.previewing()).toBeFalse();
      expect(camera.device()).toBe(current);
      expect(camera.backup()).toBeFalse();
      expect(ops).toEqual(["look", "list", "start", "stop"]);
      ack();
      await pending;
      expect(capture.getActiveRun()).toBeUndefined();
      if (action === "probe") expect(ops.at(-1)).toBe("probe_start");
      if (action === "device") expect(camera.device()).toBe(next);
      if (action === "obs") expect(camera.backup()).toBeTrue();
    } finally { ack(); await camera.stop(); }
  }
});

test("quick presses run in their order while the picture before the start is still closing", async () => {
  type Camera = ReturnType<typeof createCameraSetup>;
  async function pressing(presses: (camera: Camera) => unknown[]) {
    const capture = createCaptureSim(), ops: string[] = [];
    let ack!: () => void;
    const stopped = new Promise<void>(resolve => { ack = resolve; });
    const camera = createCameraSetup({ async step(request) {
      ops.push(request.op);
      if (request.op === "stop") await stopped;
      return capture.port.step(request);
    } });
    await camera.refresh();
    await camera.startPreview();
    const waiting = presses(camera);
    await settle();
    ack();
    await Promise.all(waiting);
    const [a, b] = camera.catalog()!.devices;
    const now = { device: camera.device() === a ? "A" : camera.device() === b ? "B" : "none", obs: camera.backup(), automatic: camera.automatic(),
      ready: camera.canStart(), line: camera.line(), tests: ops.filter(op => op === "probe_start").length };
    await camera.stop();
    return now;
  }
  const devices = (camera: Camera) => camera.catalog()!.devices, other = (camera: Camera, at = 0) => devices(camera)[at].modes[1];
  expect(await pressing(c => [c.setMode(other(c)), c.selectDevice(devices(c)[1])])).toMatchObject({ device: "B", automatic: true, ready: true });
  // The list still showed the qualities of A, which mean nothing for B.
  expect(await pressing(c => [c.selectDevice(devices(c)[1]), c.setMode(other(c))])).toMatchObject({ device: "B", automatic: true, ready: true });
  expect(await pressing(c => [c.selectDevice(devices(c)[1]), c.setBackup(true), c.selectDevice(devices(c)[0])])).toMatchObject({ device: "A", obs: false, ready: true });
  expect(await pressing(c => [c.selectDevice(devices(c)[1]), c.setBackup(true)])).toMatchObject({ obs: true, line: "Video from OBS" });
  // The window closes before the test had its turn. The test is dropped, and the choice before it stays.
  expect(await pressing(c => [c.setMode(other(c)), c.startProbe(), c.stopTest()])).toMatchObject({ device: "A", automatic: false, ready: true, tests: 0 });
  expect(await pressing(c => [c.startProbe(), c.stopTest(), c.startProbe()])).toMatchObject({ tests: 1 });
});

test("Play accepts only the active target, not client-supplied delay or sequence", () => {
  const target = { ...idle, reader: `${"1".repeat(32)}-1` };
  const play = { op: "play", target };
  expect(parseRequest(play)).toEqual(play);
  for (const bad of [{ delay_ms: 7300 }, { anchor_seq: "1" }, { target: idle }]) {
    expect(() => parseRequest({ ...play, ...bad })).toThrow();
  }
  const reply = snapshot(target, 0, 1, 0);
  expect(parseReply({ ...reply, anchor_seq: seq(0) })).toMatchObject({ anchor_seq: seq(0) });
  expect(() => parseReply({ ...reply, anchor_seq: 1 })).toThrow();
});
