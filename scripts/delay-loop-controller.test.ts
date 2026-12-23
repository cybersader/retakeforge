import { describe, expect, test } from "bun:test";
import {
  advanceReplay, applyReplayAction, computeDriftCorrection, computeDriftMs, evaluateBurnInDim,
  createProbeController, desktopDelayBoot, frameMs, initialReplayState, isBufferSufficient, probeTime, probeUnderruns,
  requiredBufferSecondsForDelay, walkBackToDelay,
} from "../src/lib/delayLoopController";
import { delayLoopIpcLive, delayPortLive, makeDelayLoopSimSource, makeDelayPortSim, pilotFullscreen } from "../src/ipc/delayLoop";
import { isDigest, isHex, isPlayheadId, isU64, parseReply, parseRequest, type Request } from "../src/types/delayLoop";
import traces from "./fixtures/delay-fenced.json";

const gop = (seq: number, pts_ms: number, duration_ms = 1000) => ({ seq, pts_ms, duration_ms });

describe("delay.rs walk parity", () => {
  test("empty, zero delay and one entry warm-up", () => {
    expect(walkBackToDelay([], 0)).toEqual({ target_seq: 0, actual_delay_ms: 0, state: "warming_up" });
    expect(walkBackToDelay([gop(11, 10)], 0)).toEqual({ target_seq: 11, actual_delay_ms: 0, state: "locked" });
    expect(walkBackToDelay([gop(11, 10)], 1)).toEqual({ target_seq: 11, actual_delay_ms: 0, state: "warming_up" });
  });
  test("rounds up using each newer GOP's own span, never seq arithmetic", () => {
    const window = [gop(8, 0, 5000), gop(10, 1000, 300), gop(11, 1300, 900), gop(13, 2200, 800)];
    expect(walkBackToDelay(window, 800)).toEqual({ target_seq: 11, actual_delay_ms: 800, state: "locked" });
    expect(walkBackToDelay(window, 801)).toEqual({ target_seq: 10, actual_delay_ms: 1700, state: "locked" });
    expect(walkBackToDelay(window, 2001)).toEqual({ target_seq: 8, actual_delay_ms: 2000, state: "warming_up" });
  });
  for (const delta of [-1, 0, 4001]) {
    test(`cannot bridge PTS step ${delta}ms`, () => {
      const window = [gop(0, 5000, 10_000), gop(1, 5000 + delta), gop(2, 6000 + delta)];
      expect(walkBackToDelay(window, 1001)).toEqual({ target_seq: 1, actual_delay_ms: 1000, state: "resyncing" });
      expect(walkBackToDelay(window, 1000).state).toBe("locked");
    });
  }
  test("forward threshold is strict, adaptive to newer cadence and at least 4s", () => {
    expect(walkBackToDelay([gop(1, 0), gop(2, 4000, 10)], 1).state).toBe("locked");
    expect(walkBackToDelay([gop(1, 0), gop(2, 12_000, 3000)], 1).state).toBe("locked");
    expect(walkBackToDelay([gop(1, 0), gop(2, 12_001, 3000)], 1).state).toBe("resyncing");
  });
});

describe("lock quality", () => {
  test("positive drift means late, negative means early", () => {
    expect(computeDriftMs(5000, 1000, 3400)).toBe(600);
    expect(computeDriftMs(5000, 2000, 3400)).toBe(-400);
  });
  for (const sign of [1, -1]) {
    test(`correction boundaries and rate clamp, sign ${sign}`, () => {
      expect(computeDriftCorrection(sign * 150)).toMatchObject({ mode: "hold", rate: 1 });
      expect(computeDriftCorrection(sign * 151)).toMatchObject({ mode: "soft_nudge", rate: 1 + sign * 0.0151 });
      expect(computeDriftCorrection(sign * 2000)).toMatchObject({ mode: "soft_nudge", rate: 1 + sign * 0.05 });
      expect(computeDriftCorrection(sign * 2001)).toMatchObject({ mode: "hard_relock", rate: 1 });
    });
  }
  test("10s floor, integer division, 20% margin and whole-second rounding", () => {
    expect([0, 1, 12_000, 50_000, 50_001, 100_000, 360_000].map(requiredBufferSecondsForDelay))
      .toEqual([10, 11, 22, 60, 61, 120, 432]);
    expect(isBufferSufficient(54, 45_000)).toBeFalse();
    expect(isBufferSufficient(55, 45_000)).toBeTrue();
  });
  test("persistent outage dims after ten minutes", () => {
    expect(evaluateBurnInDim(599999)).toBeFalse();
    expect(evaluateBurnInDim(600000)).toBeTrue();
  });
});

describe("display-only coach transport", () => {
  const initial = initialReplayState(12000);
  test("repeated replay stacks, slow motion accumulates intentional lag and 1x preserves it", () => {
    let state = applyReplayAction(initial, { type: "instant_replay" });
    expect(state).toMatchObject({ transport: "instant_replay", offsetMs: 8000 });
    state = applyReplayAction(state, { type: "instant_replay" });
    state = advanceReplay(applyReplayAction(state, { type: "set_playback_rate", rate: 0.25 }), 1000);
    expect(state.offsetMs).toBe(16750);
    expect(advanceReplay(applyReplayAction(state, { type: "set_playback_rate", rate: 1 }), 1000).offsetMs).toBe(16750);
    expect(applyReplayAction(state, { type: "resume_delay_loop" })).toEqual(initial);
  });
  test("freeze holds the playhead as ingest advances; stepping stays still and unfreezes at prior rate", () => {
    const slow = applyReplayAction(initial, { type: "set_playback_rate", rate: 0.5 });
    const frozen = advanceReplay(applyReplayAction(slow, { type: "toggle_freeze" }), 1200);
    expect(frozen).toMatchObject({ transport: "frozen", offsetMs: 1200 });
    const stepped = applyReplayAction(frozen, { type: "step_frame", direction: 1 });
    expect(stepped.offsetMs).toBeCloseTo(1200 - frameMs);
    expect(applyReplayAction(stepped, { type: "step_frame", direction: -1 }).offsetMs).toBeCloseTo(1200);
    expect(applyReplayAction(stepped, { type: "toggle_freeze" }).transport).toBe("slow_motion");
  });
  test("markers and kiosk survive a new delay, never mutating earlier state", () => {
    const marked = applyReplayAction(initial, { type: "mark_dive", displayedPtsMs: 7722 });
    const kiosk = applyReplayAction(marked, { type: "toggle_kiosk" });
    expect(applyReplayAction(kiosk, { type: "set_delay", delayMs: 8000 })).toEqual({
      ...initial, delayMs: 8000, kiosk: true, markers: [{ id: 1, displayedPtsMs: 7722 }],
    });
    expect(initial.markers).toHaveLength(0);
  });
});

function simulation(options = {}) {
  let time = 0;
  const source = makeDelayLoopSimSource({ ...options, now: () => time });
  return { source, advance(ms: number) { time += ms; } };
}

async function withDesktop(invoke: (command: string, args: unknown) => unknown, run: () => Promise<void>) {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "window");
  try {
    Object.defineProperty(globalThis, "window", { configurable: true, value: { __TAURI_INTERNALS__: { invoke } } });
    await run();
  } finally {
    if (previous) Object.defineProperty(globalThis, "window", previous);
    else Reflect.deleteProperty(globalThis, "window");
  }
}

describe("delay_step v1, shared command traces", () => {
  for (const name of ["wire", "zero", "epochs", "mount_race", "read_failure", "precision", "presentation"] as const) {
    test(`${name}: scoped simulator and Tauri transport agree`, async () => {
      let time = 0, index = 0;
      const sim = makeDelayPortSim(() => time);
      const display = simulation();
      if (name === "presentation") await display.source.start(12_000);
      await withDesktop((command, args) => {
        const expected = traces[name][index++];
        expect(command).toBe("delay_step");
        expect(args).toEqual({ request: expected.request });
        return structuredClone(expected.reply);
      }, async () => {
        for (const { events, request, reply } of traces[name]) {
          for (const event of events) {
            switch (event) {
              case "publish": case "disconnect": case "seal": sim.sourceEvent(event); break;
              case "expire": time += 1000; break;
              // Presentation has its own fixture clock. Never translate controls into IPC.
              case "drift":
                display.source.injectDriftMs(600);
                expect((await display.source.getSnapshot())?.playback?.correction?.driftMs).toBe(600);
                break;
              case "freeze":
                display.source.dispatch({ type: "toggle_freeze" });
                display.advance(2000);
                expect((await display.source.getSnapshot())?.playback).toMatchObject({ displayedPtsMs: 47_400, correction: null });
                break;
              case "resume":
                display.source.dispatch({ type: "resume_delay_loop" });
                expect((await display.source.getSnapshot())?.playback).toMatchObject({ displayedPtsMs: 50_000, correction: { driftMs: 0 } });
                break;
              default: throw new Error(`Unknown event: ${event}`);
            }
          }
          expect(await sim.step(parseRequest(request))).toEqual(reply);
          expect(await delayPortLive.step(parseRequest(request))).toEqual(reply);
        }
        expect(index).toBe(traces[name].length);
      });
    });
  }

  const idle = parseReply(traces.wire[0].reply);
  const ready = parseReply(traces.zero[2].reply);
  if (idle.kind !== "described" || ready.kind !== "snapshot" || ready.state.kind !== "ready") throw new Error("Missing trace data");
  const plan = ready.state.plan;
  const expected = idle.target;

  test("wire identities use checked decimal strings, never rounded numbers or non-canonical hex", () => {
    for (const v of ["0", "9007199254740993", "18446744073709551615"]) expect(isU64(v)).toBeTrue();
    for (const v of [0, -1, null, "", "00", "01", "+1", "-1", "1.0", " 1", "1\n", "1e2", "18446744073709551616"]) {
      expect(isU64(v)).toBeFalse();
      expect(() => parseReply({ ...ready, target: { ...ready.target, revision: v } })).toThrow();
    }
    expect(isHex("0".repeat(32))).toBeFalse();
    expect(isHex("A".repeat(32))).toBeFalse();
    expect(isDigest("f".repeat(64))).toBeTrue();
    expect(isDigest("f".repeat(63))).toBeFalse();
    const id = `${"f".repeat(32)}-9007199254740993`;
    expect(isPlayheadId(id)).toBeTrue();
    expect(parseReply({ ...ready, target: { ...ready.target, reader: id } })).toMatchObject({ target: { reader: id } });
    const high = "9007199254740993";
    const ack = { kind: "read_ok", target: ready.target, plan_id: high, seq: high };
    expect(parseReply(ack)).toEqual(ack);
    expect(() => parseReply({ ...ack, seq: Number(high) })).toThrow();
    for (const reader of ["", "bad-1", `${"0".repeat(32)}-1`, `${"a".repeat(32)}-01`, `${id}-1`]) {
      expect(() => parseReply({ kind: "described", target: { ...expected, reader } })).toThrow();
    }
    expect(probeTime(0)).toBe("0 ms");
    expect(probeTime(null)).toBe("Unknown");
  });
  test("wire objects never accept positional arrays", () => {
    const target = [expected.station_id, expected.session_id, expected.binding_epoch, null, expected.revision];
    expect(() => parseRequest({ op: "query", target })).toThrow();
    expect(() => parseReply({ kind: "described", target })).toThrow();
    expect(() => parseRequest(["describe"])).toThrow();
    expect(() => parseReply(["disabled"])).toThrow();
    for (const value of [plan, plan.range, plan.range.axis, plan.range.axis.fence]) {
      const positional = JSON.parse(JSON.stringify(ready, (_, item) => item === value ? Object.values(value) : item));
      expect(() => parseReply(positional)).toThrow();
    }
  });
  test("rejects mixed tags, extra fields, omitted nullable fields, unsafe times and out-of-scope plans", () => {
    const { edge_pts_ms: _, ...missing } = ready;
    for (const reply of [missing, { ...ready, playback: null }, { ...ready, completed_start_ms: -1 },
      { ...ready, node_ms: Number.MAX_SAFE_INTEGER + 1 }, { ...ready, consecutive_underruns: 2 ** 32 },
      { ...ready, state: { kind: "waiting_for_source", plan } }, { ...ready, state: { kind: "discontinuity", reason: "other" } },
      { kind: "disabled", target: expected }, { kind: "stopped", target: ready.target }]) expect(() => parseReply(reply)).toThrow();
    for (const invalid of [{ ...plan, stage: {} }, { ...plan, first_seq: "2" }, { ...plan, pair_sha256: "bad" },
      { ...plan, range: { ...plan.range, end_ms: 0 } }, { ...plan, range: { ...plan.range,
        axis: { ...plan.range.axis, session_id: "f".repeat(32) } } }]) {
      expect(() => parseReply({ ...ready, state: { kind: "ready", plan: invalid } })).toThrow();
    }
    expect(() => parseRequest({ op: "query", target: ready.target, fetchFailed: true })).toThrow();
    expect(() => parseRequest({ op: "read", target: ready.target, plan_id: 1 })).toThrow();
  });
  test("desktop boot shields both creator and fixture URLs when IPC is missing", async () => {
    const globals = ["window", "location", "document", "localStorage"] as const;
    const previous = globals.map(key => Object.getOwnPropertyDescriptor(globalThis, key));
    let attempt = 0;
    try {
      for (const origin of ["http://localhost:5173", "tauri://localhost", "http://tauri.localhost", "https://tauri.localhost"]) {
        for (const search of ["", "?fixture=diving-forge"]) {
          const location = new URL(`${origin}/${search}`);
          const root = { textContent: "", role: "", setAttribute(key: string, value: string) { if (key === "role") this.role = value; } };
          let storageReads = 0;
          Object.defineProperties(globalThis, {
            window: { configurable: true, value: { location, isTauri: origin.includes(":5173") } },
            location: { configurable: true, value: location },
            document: { configurable: true, value: { getElementById: () => root } },
            localStorage: { configurable: true, get() { storageReads++; throw new Error("Creator storage accessed"); } },
          });
          await import(`../src/index.tsx?shield=${++attempt}`);
          await Bun.sleep(0);
          expect(root.role).toBe("alert");
          expect(root.textContent).toContain("Display unavailable");
          expect(storageReads).toBe(0);
        }
      }
    } finally {
      globals.forEach((key, i) => {
        const descriptor = previous[i];
        if (descriptor) Object.defineProperty(globalThis, key, descriptor);
        else Reflect.deleteProperty(globalThis, key);
      });
    }
  });
  test("pilot fullscreen reads and toggles only the host window, tolerating absent commands", async () => {
    const calls: string[] = [];
    await withDesktop(command => {
      calls.push(command);
      if (calls.length > 2) throw new Error("unavailable");
      return command === "toggle_pilot_fullscreen";
    }, async () => {
      expect(await pilotFullscreen("read")).toBe(false);
      expect(await pilotFullscreen("toggle")).toBe(true);
      expect(await pilotFullscreen("toggle")).toBeUndefined();
    });
    expect(calls).toEqual(["pilot_window_fullscreen", "toggle_pilot_fullscreen", "toggle_pilot_fullscreen"]);
  });
  test("desktop authority precedes preferences, fixture selection and creator imports", async () => {
    const index = await Bun.file(new URL("../src/index.tsx", import.meta.url)).text();
    const check = index.indexOf("await desktopDelayBoot(delayPortLive)");
    expect(check).toBeGreaterThan(0);
    // globalKeymap migrates storage at module load, including when imported via dataMode.
    const ipc = await Bun.file(new URL("../src/ipc/delayLoop.ts", import.meta.url)).text();
    expect(index + ipc).not.toContain('/globalKeymap"');
    for (const token of ["localStorage.", 'import("./lib/dataMode")', 'fixture === "diving-forge"', 'import("./components/ForgeApp")', 'import("./App")']) {
      expect(index.indexOf(token)).toBeGreaterThan(check);
    }
  });
  test("only explicit disabled releases desktop boot, transport and parse errors stay shielded", async () => {
    let result: unknown = { kind: "disabled" };
    await withDesktop((cmd, args) => {
      expect([cmd, args]).toEqual(["delay_step", { request: { op: "describe" } }]);
      if (result instanceof Error) throw result;
      return result;
    }, async () => {
      expect(await desktopDelayBoot(delayPortLive)).toEqual(result);
      result = idle;
      expect(await desktopDelayBoot(delayPortLive)).toEqual(idle);
      for (result of [new Error("offline"), { kind: "disabled", extra: true }, { kind: "described" }, { kind: "rejected", reason: "denied" }]) {
        expect(await desktopDelayBoot(delayPortLive)).toEqual({ kind: "shielded" });
      }
      result = new Error("offline");
      await expect(delayPortLive.step({ op: "describe" })).rejects.toThrow("offline");
      result = { kind: "disabled", target: expected };
      await expect(delayPortLive.step({ op: "describe" })).rejects.toThrow("Invalid delay_step reply");
    });
  });
  test("confirmed probe reads update the displayed underruns without a second poll", async () => {
    let time = 0;
    const sim = makeDelayPortSim(() => time);
    for (const event of ["publish", "seal", "seal"] as const) sim.sourceEvent(event);
    const calls: string[] = [];
    const controller = createProbeController({ step(request) {
      calls.push(request.op);
      if (request.op === "read" && time === 0) time = 1000;
      return sim.step(request);
    } }, expected, 1000);
    const failed = (await controller.tick())!;
    expect(failed.snapshot.consecutive_underruns).toBe(0);
    expect(probeUnderruns(failed)).toBe(1);
    expect(probeUnderruns({ ...failed, snapshot: { ...failed.snapshot, consecutive_underruns: 0xffff_ffff } })).toBe(0xffff_ffff);
    const ok = (await controller.tick())!;
    expect(probeUnderruns({ ...ok, read: null })).toBe(1);
    expect(probeUnderruns(ok)).toBe(0);
    expect(calls).toEqual(["start", "read", "query", "read"]);
    await controller.stop();
  });
  test("one scoped read per ready poll, no stats command, replacement cannot inherit cleanup", async () => {
    const sim = makeDelayPortSim(() => 0);
    for (const event of ["publish", "seal", "seal"] as const) sim.sourceEvent(event);
    const calls: Request[] = [];
    const controller = createProbeController({ step(request) {
      calls.push(request);
      return sim.step(request);
    } }, expected, 1000);
    expect((await controller.tick())?.read).toEqual(traces.zero[3].reply);
    expect((await controller.tick())?.read).toMatchObject({ kind: "read_ok", plan_id: "2" });
    const replacement = await sim.step({ op: "start", target: ready.target, mode: "probe", delay_ms: 1000 });
    if (replacement.kind !== "snapshot") throw new Error("Expected replacement");
    await expect(controller.tick()).rejects.toThrow();
    await Promise.all([controller.stop(), controller.stop()]);
    expect(calls.map(r => r.op)).toEqual(["start", "read", "query", "read", "query", "stop"]);
    expect(calls.at(-1)).toEqual({ op: "stop", target: ready.target });
    expect(await sim.step({ op: "describe" })).toEqual({ kind: "described", target: replacement.target });
  });
  test("even a valid successor snapshot cannot replace the cleanup target", async () => {
    const calls: Request[] = [];
    const controller = createProbeController({ async step(request) {
      calls.push(request);
      if (request.op === "start") return parseReply(traces.mount_race[0].reply);
      if (request.op === "query") return parseReply(traces.mount_race[1].reply);
      return { kind: "rejected", reason: "stale_view" };
    } }, expected, 1000);
    await controller.tick();
    await expect(controller.tick()).rejects.toThrow("lost its target");
    await controller.stop();
    expect(calls.at(-1)).toEqual(traces.mount_race[2].request);
  });
  test("a late read cannot outlive stop or report another reader's sequence", async () => {
    const sim = makeDelayPortSim(() => 0);
    for (const event of ["publish", "seal", "seal"] as const) sim.sourceEvent(event);
    let notify!: () => void, resolve!: () => void;
    const reading = new Promise<void>(done => { notify = done; });
    const barrier = new Promise<void>(done => { resolve = done; });
    const controller = createProbeController({ async step(request) {
      const result = await sim.step(request);
      if (request.op === "read") { notify(); await barrier; }
      return result;
    } }, expected, 1000);
    const pending = controller.tick();
    await reading;
    await controller.stop();
    resolve();
    expect(await pending).toBeNull();
    expect(await sim.step({ op: "describe" })).toMatchObject({ target: { reader: null, revision: "2" } });
  });
  test("cleanup while start is pending releases precisely its late target without reading", async () => {
    const calls: Request[] = [];
    let resolve!: () => void;
    const barrier = new Promise<void>(done => { resolve = done; });
    const controller = createProbeController({ async step(request) {
      calls.push(request);
      await barrier;
      return request.op === "start" ? ready : parseReply(traces.zero[5].reply);
    } }, expected, 1000);
    const pending = controller.tick();
    expect(await controller.tick()).toBeNull();
    const cleanup = controller.stop();
    resolve();
    expect(await pending).toBeNull();
    await cleanup;
    expect(calls).toEqual([traces.zero[0].request, traces.zero[5].request]);
  });
});

describe("simulation and IPC", () => {
  test("desktop commands fail explicitly outside Tauri without falling back to simulation", async () => {
    await expect(delayLoopIpcLive.start(12000)).rejects.toThrow("desktop");
  });
  test("desktop adapter uses exact command names, camelCase arguments and never invents a display reading", async () => {
    const previous = Object.getOwnPropertyDescriptor(globalThis, "window");
    const calls: unknown[] = [];
    const target = { configured_delay_ms: 8000, target_seq: 34, phase: "locked", buffer_sufficient: true, actual_delay_ms: 8020 };
    const invoke = (cmd: string, args: unknown) => {
      calls.push([cmd, args]);
      return cmd === "get_stream_stats" ? { latest_gop_pts_ms: 0 } : target;
    };
    try {
      Object.defineProperty(globalThis, "window", { configurable: true, value: { __TAURI_INTERNALS__: { invoke } } });
      expect(await delayLoopIpcLive.getTargetSeq(12000)).toEqual(target);
      await delayLoopIpcLive.start(8000);
      await delayLoopIpcLive.query(true);
      expect(await delayLoopIpcLive.getSnapshot()).toEqual({ target, newestIngestPtsMs: null, playback: null });
      await delayLoopIpcLive.stop();
      expect(calls).toEqual([
        ["get_delay_target_seq", { delayMs: 12000 }], ["delay_session_start", { delayMs: 8000 }],
        ["delay_session_query", { fetchFailed: true }], ["delay_session_query", { fetchFailed: null }],
        ["get_stream_stats", {}], ["delay_session_stop", {}],
      ]);
    } finally {
      if (previous) Object.defineProperty(globalThis, "window", previous);
      else Reflect.deleteProperty(globalThis, "window");
    }
  });
  test("a short replay plays immediately and a frozen canvas outlives ring eviction", async () => {
    const { source, advance } = simulation({ prewarmSeconds: 11, bufferCapacitySeconds: 20 });
    await source.start(8000);
    source.dispatch({ type: "instant_replay" });
    expect((await source.getSnapshot())?.playback).toMatchObject({ displayedPtsMs: 0, atBufferEdge: true });
    advance(1000);
    expect((await source.getSnapshot())?.playback?.displayedPtsMs).toBe(1000);
    source.dispatch({ type: "toggle_freeze" });
    advance(40000);
    expect((await source.getSnapshot())?.playback).toMatchObject({ displayedPtsMs: 1000, atBufferEdge: true });
  });
  test("cold session warms, stops, keeps ingesting, and starts again without resetting seq", async () => {
    const { source, advance } = simulation({ cold: true, gopMs: 500 });
    expect(await source.query()).toBeNull();
    expect((await source.start(1200)).phase).toBe("warming_up");
    advance(1499);
    expect((await source.query())?.actual_delay_ms).toBe(1000);
    advance(1);
    expect(await source.query()).toEqual({ phase: "locked", target_seq: 0, actual_delay_ms: 1500, configured_delay_ms: 1200, buffer_sufficient: true });
    await source.stop();
    advance(3000);
    expect(await source.getSnapshot()).toBeNull();
    expect((await source.getTargetSeq(1200)).target_seq).toBe(6);
    expect((await source.start(1200)).target_seq).toBe(6);
  });
  test("reconnect waits a full new epoch, does not replay old footage, clear restarts warm-up", async () => {
    const { source, advance } = simulation();
    expect((await source.start(12000)).phase).toBe("locked");
    source.injectDiscontinuity();
    const reconnect = await source.query();
    expect(reconnect).toMatchObject({ phase: "resyncing", actual_delay_ms: 0 });
    advance(11999);
    expect((await source.getSnapshot())?.playback).toBeNull();
    advance(1);
    expect(await source.query()).toMatchObject({ phase: "locked", target_seq: reconnect!.target_seq });
    source.dispatch({ type: "instant_replay" });
    expect((await source.getSnapshot())?.playback?.atBufferEdge).toBeTrue();
    source.clearBuffer();
    expect(await source.query()).toMatchObject({ phase: "warming_up", actual_delay_ms: 0 });
    advance(12000);
    expect((await source.query())?.phase).toBe("locked");
  });
  test("step and freeze anchor to frame 1440 even when input arrives between paints", async () => {
    const { source, advance } = simulation();
    await source.start(12000);
    const displayed = async () => (await source.getSnapshot())!.playback!.displayedPtsMs;
    expect(await displayed()).toBe(1440 * frameMs);
    advance(40);
    source.dispatch({ type: "step_frame", direction: -1 });
    expect(await displayed()).toBeCloseTo(1439 * frameMs);
    source.dispatch({ type: "step_frame", direction: 1 });
    source.dispatch({ type: "step_frame", direction: 1 });
    expect(await displayed()).toBeCloseTo(1441 * frameMs);
    source.dispatch({ type: "resume_delay_loop" });
    const lastPaint = await displayed();
    advance(40);
    source.dispatch({ type: "toggle_freeze" });
    advance(500);
    expect(await displayed()).toBeCloseTo(lastPaint);
  });
  test("drift injection cannot take the coach out of frozen review", async () => {
    const { source, advance } = simulation();
    await source.start(12000);
    source.dispatch({ type: "toggle_freeze" });
    source.injectDriftMs(600);
    advance(1000);
    expect((await source.getSnapshot())?.playback).toMatchObject({
      displayedPtsMs: 48000, correction: null, replay: { transport: "frozen" },
    });
  });
  test("capacity growth cannot restore GOPs evicted during a gap between polls", async () => {
    const { source, advance } = simulation({ bufferCapacitySeconds: 10 });
    await source.start(15000);
    advance(30000);
    source.setBufferCapacitySeconds(30);
    expect(await source.query()).toMatchObject({ buffer_sufficient: true, phase: "warming_up", actual_delay_ms: 10000 });
    advance(5000);
    expect((await source.query())?.phase).toBe("locked");
  });
  test("bounded ring cannot conjure evicted GOPs when capacity grows", async () => {
    const { source, advance } = simulation();
    await source.start(15000);
    source.setBufferCapacitySeconds(10);
    advance(24 * 60 * 60 * 1000);
    expect(await source.query()).toMatchObject({ buffer_sufficient: false, phase: "warming_up", actual_delay_ms: 10000 });
    source.setBufferCapacitySeconds(30);
    expect((await source.query())?.phase).toBe("warming_up");
    advance(5000);
    expect(await source.query()).toMatchObject({ buffer_sufficient: true, phase: "locked" });
  });
  test("drift nudges back into tolerance and large drift causes a hard re-lock", async () => {
    const { source, advance } = simulation();
    await source.start(12000);
    source.injectDriftMs(600);
    expect((await source.getSnapshot())?.playback?.correction).toEqual({ mode: "soft_nudge", driftMs: 600, rate: 1.05 });
    advance(20000);
    expect((await source.getSnapshot())?.playback?.correction?.mode).toBe("hold");
    source.injectDriftMs(-2500);
    expect((await source.getSnapshot())?.playback?.correction?.mode).toBe("hard_relock");
    advance(500);
    expect((await source.getSnapshot())?.playback?.correction?.driftMs).toBe(0);
  });
  test("manual review changes only the displayed clock and never triggers automatic correction", async () => {
    const { source, advance } = simulation({ prewarmSeconds: 30 });
    await source.start(8000);
    source.dispatch({ type: "instant_replay" });
    expect((await source.getSnapshot())?.playback?.displayedPtsMs).toBe(14000);
    source.dispatch({ type: "set_playback_rate", rate: 0.5 });
    advance(2000);
    source.dispatch({ type: "toggle_freeze" });
    advance(2000);
    expect(await source.getSnapshot()).toMatchObject({ newestIngestPtsMs: 34000, playback: { displayedPtsMs: 15000, correction: null } });
    source.dispatch({ type: "step_frame", direction: 1 });
    advance(1000);
    expect((await source.getSnapshot())?.playback?.displayedPtsMs).toBeCloseTo(15000 + frameMs);
    source.dispatch({ type: "resume_delay_loop" });
    expect((await source.getSnapshot())?.playback?.displayedPtsMs).toBe(27000);
  });
});
