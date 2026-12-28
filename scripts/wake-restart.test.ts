import { describe, expect, test } from "bun:test";
import { createDelaySession } from "../src/components/delay/DelayStage";
import type { CapturePort } from "../src/ipc/capture";
import { createCaptureSim } from "../src/ipc/captureSim";
import { parseSleepReply, type DisplayEvidence } from "../src/ipc/sleep";
import type { StageStatus } from "../src/lib/delayStage";
import { pictureLost, videoFormatRejected } from "../src/lib/delayStage";
import { GIVE_UP_MS, gaveUp, waitingFor } from "../src/lib/wakeRestart";
import type { Target } from "../src/types/delayLoop";

const idle: Target = { station_id: "local-program", session_id: "2".repeat(32), binding_epoch: "1", reader: null, revision: "0" };
const tv: DisplayEvidence = { shared: true, id: "tv" };
const desk: DisplayEvidence = { shared: false, id: "desk" };
const NIGHT = 8 * 3_600_000;
const settle = async () => { for (let i = 0; i < 12; i++) await new Promise<void>(resolve => setImmediate(resolve)); };

function bench(options: { display?: DisplayEvidence | null; legacy?: boolean } = {}) {
  const clock = { time: 0, deadlines: new Map<() => void, number>() };
  const timer = (ms: number, fire: () => void) => {
    const key = () => fire();
    clock.deadlines.set(key, clock.time + ms);
    return () => { clock.deadlines.delete(key); };
  };
  const host = { slept: 0, minimized: false, hidden: false, display: options.display === undefined ? tv : options.display,
    reader: null as string | null, failReads: false };
  const starts: { target: Target; delay: number; playNowAt?: number; stopped: boolean; show(status: StageStatus, detail?: string): void }[] = [];
  const captured: string[] = [];
  const sim = createCaptureSim({ legacyDisabled: options.legacy, onStart: run => captured.push(`${run.sourceKind}:${run.deviceName}:${run.modeLabel}`) });
  const camera = { reject: false, hang: undefined as Promise<void> | undefined, steps: [] as string[] };
  const port: CapturePort = { async step(request) {
    camera.steps.push(request.op);
    if (camera.hang && request.op === "start") await camera.hang;
    if (camera.reject && request.op === "start") return { kind: "rejected", reason: "busy", detail: null };
    return sim.port.step(request);
  } };
  let revision = 0;
  /** Set when a person picked another delay than the one it started with. */
  const player: { delay?: number } = {};
  const awake = { reports: [] as boolean[], refuse: false, fail: false };
  const session = createDelaySession({ async step() {
    return { kind: "described", target: { ...idle, revision: String(++revision), reader: host.reader } };
  } }, idle, port, (target, delay, show, _, playNowAt) => {
    const run = { target, delay, playNowAt, show, stopped: false };
    starts.push(run);
    return { get delay() { return player.delay ?? delay; }, async tick() {}, resume() {}, setSignalLost() {},
      async stop() { if (!run.stopped) { run.stopped = true; show("stopped"); } return true; } };
  }, () => host.hidden, undefined, { io: { now: () => clock.time, timer }, port: { async read() {
    if (host.failReads) throw new Error("no answer");
    return { awake_ms: clock.time, slept_ms: host.slept, minimized: host.minimized, display: host.display };
  }, async running(on) {
    awake.reports.push(on);
    if (awake.fail) throw new Error("no answer");
    return awake.refuse;
  } } });
  async function advance(ms: number) {
    const end = clock.time + ms;
    for (;;) {
      const next = Math.min(...[...clock.deadlines.values()].filter(at => at <= end));
      if (!Number.isFinite(next)) break;
      clock.time = Math.max(clock.time, next);
      for (const [fire, at] of [...clock.deadlines]) if (at <= clock.time && clock.deadlines.delete(fire)) fire();
      await settle();
    }
    clock.time = end;
    await settle();
  }
  return { session, host, awake, starts, captured, sim, camera, player, clock, advance,
    async play(delay: 12000 | 45000 = 12000) {
      await session.camera().refresh();
      await session.start(delay);
      await settle();
      starts.at(-1)?.show("playing");
      await advance(2000);
    },
    /** The clocks that stop during sleep stand still, so only the sleep counter moves. */
    async sleep(ms = NIGHT) { host.slept += ms; await advance(1000); } };
}

describe("after the computer slept", () => {
  for (const [name, display] of [["shared TV", tv], ["private Desk", desk]] as const) {
    test(`Live Delay starts again on the same ${name} with the same camera, setting and delay`, async () => {
      const b = bench({ display });
      try {
        await b.play(45000);
        const camera = b.session.camera().device()!, first = b.captured[0];
        await b.sleep();
        expect(b.starts).toHaveLength(2);
        expect(b.starts[0].stopped).toBeTrue();
        expect(b.starts[1]).toMatchObject({ delay: 45000, target: { reader: null } });
        expect(b.starts[1].target.revision).not.toBe(b.starts[0].target.revision);
        expect(b.captured).toEqual([first, first]); // Opened again, never continued.
        expect(b.session.camera().device()?.device_id).toBe(camera.device_id);
        expect(b.session.status()).toBe("warming");
        expect(b.session.afterWake()).toBeTrue();
        b.starts[1].show("playing");
        expect(b.session.status()).toBe("playing");
        expect(b.session.afterWake()).toBeFalse();
        await b.sleep(); // The next night works too.
        expect(b.starts).toHaveLength(3);
      } finally { b.session.stop(); }
    });
  }

  test("a camera that was not the first in the list is found again", async () => {
    const b = bench();
    try {
      await b.session.camera().refresh();
      const second = b.session.camera().catalog()!.devices[1];
      await b.session.camera().selectDevice(second);
      await b.session.camera().setMode(second.modes[1]);
      await b.session.start(12000); await b.advance(2000);
      await b.sleep();
      expect(b.captured).toHaveLength(2);
      expect(b.captured[1]).toBe(b.captured[0]);
      expect(b.captured[1]).toContain(second.name);
    } finally { b.session.stop(); }
  });

  test("a start that was still filling its delay counts as running", async () => {
    const b = bench();
    try {
      await b.session.camera().refresh(); await b.session.start(12000); await b.advance(1500);
      expect(b.session.status()).toBe("warming");
      await b.sleep();
      expect(b.starts).toHaveLength(2);
    } finally { b.session.stop(); }
  });

  test("a delay picked with Play now is used again", async () => {
    const b = bench({ display: desk });
    try {
      b.player.delay = 7250;
      await b.play(); await b.sleep();
      expect(b.starts[1]).toMatchObject({ delay: 7250 });
    } finally { b.session.stop(); }
  });

  test("a pause of the app without sleep changes nothing", async () => {
    const b = bench();
    try {
      await b.play(); await b.advance(3_600_000);
      expect(b.starts).toHaveLength(1);
      expect(b.session.status()).toBe("playing");
    } finally { b.session.stop(); }
  });

  test("a person's Stop is final, also right before the sleep", async () => {
    const b = bench();
    await b.play(); b.session.stop(); await settle();
    await b.sleep(); await b.advance(GIVE_UP_MS);
    expect(b.session.status()).toBe("stopped");
    expect(b.captured).toHaveLength(1);
    expect(b.clock.deadlines.size).toBe(0);
  });

  test("the start screen and a camera that is only being set up stay as they were", async () => {
    const b = bench();
    await b.session.camera().refresh(); await b.sleep(); await b.advance(60_000);
    expect(b.session.status()).toBe("identify");
    expect(b.captured).toEqual([]);
    b.session.stop();
  });

  test("a window that was hidden just before the sleep starts again once it is visible", async () => {
    const b = bench();
    try {
      await b.play();
      b.host.hidden = true; b.session.interrupt(); await settle();
      expect(b.session.status()).toBe("stopped");
      await b.advance(5000); await b.sleep();
      expect(b.session.status()).toBe("waking");
      expect(b.captured).toHaveLength(1); // No camera while nobody can see the window.
      b.host.hidden = false; b.session.shown(); await settle();
      expect(b.starts).toHaveLength(2);
    } finally { b.session.stop(); }
  });

  test("a screen that was off long before the sleep, or a minimised window, stays stopped", async () => {
    for (const minimized of [false, true]) {
      const b = bench();
      await b.play();
      b.host.hidden = true; b.host.minimized = minimized; b.session.interrupt(); await settle();
      if (!minimized) await b.advance(32_000);
      b.host.hidden = false; b.host.minimized = false;
      await b.sleep(); await b.advance(60_000);
      expect(b.session.status()).toBe("stopped");
      expect(b.captured).toHaveLength(1);
      b.session.stop();
    }
  });
});

describe("the screen after a wake", () => {
  const cases = [
    ["is missing", tv, null, "screen"],
    ["is another TV", tv, { shared: true, id: "other" }, "screen_changed"],
    ["is no longer mirrored", tv, desk, "screen_changed"],
    ["is now shared with a TV", desk, tv, "screen_changed"],
    ["cannot be confirmed as private", desk, null, "screen"],
  ] as const;
  for (const [name, before, after, problem] of cases) {
    test(`that ${name}: no camera, no video, a clear message in the end`, async () => {
      const b = bench({ display: before });
      await b.play(); b.host.display = after; await b.sleep();
      expect(b.session.status()).toBe("waking");
      expect(b.session.detail()).toBe(waitingFor[problem]);
      await b.advance(GIVE_UP_MS);
      expect(b.session.status()).toBe("stopped");
      expect(b.session.detail()).toBe(gaveUp(problem));
      expect(b.captured).toHaveLength(1);
      expect(b.starts).toHaveLength(1);
      const steps = b.camera.steps.length;
      b.host.display = before; await b.advance(GIVE_UP_MS);
      expect(b.camera.steps).toHaveLength(steps); // It has really given up.
      expect(b.clock.deadlines.size).toBe(0);
    });
  }

  test("whose role was never certain before the sleep: says so at once", async () => {
    const b = bench({ display: null });
    await b.play(); b.host.display = desk; await b.sleep();
    expect(b.session.status()).toBe("stopped");
    expect(b.session.detail()).toBe(gaveUp("screen_unknown"));
    expect(b.captured).toHaveLength(1);
  });

  test("comes back slowly: Live Delay waits with growing pauses", async () => {
    const b = bench();
    try {
      await b.play(); b.host.display = null; await b.sleep(); await b.advance(20_000);
      expect(b.starts).toHaveLength(1);
      b.host.display = tv; await b.advance(16_000);
      expect(b.starts).toHaveLength(2);
      expect(b.captured).toHaveLength(2);
    } finally { b.session.stop(); }
  });

  test("changes while the camera opens: the picture does not start", async () => {
    const b = bench({ display: desk });
    try {
      await b.play();
      let open!: () => void;
      b.camera.hang = new Promise(resolve => { open = resolve; });
      await b.sleep(); expect(b.session.status()).toBe("waking");
      b.host.display = tv; open(); await settle();
      expect(b.starts).toHaveLength(1);
      expect(b.sim.getActiveRun()).toBeUndefined();
    } finally { b.session.stop(); }
  });

  test("changes while the delay fills: it goes back to waiting before anything plays", async () => {
    const b = bench({ display: desk });
    try {
      await b.play(); await b.sleep(); expect(b.starts).toHaveLength(2);
      b.host.display = tv; await b.advance(1000);
      expect(b.session.status()).toBe("waking");
      expect(b.starts[1].stopped).toBeTrue();
      expect(b.sim.getActiveRun()).toBeUndefined();
    } finally { b.session.stop(); }
  });

  test("belongs to the screen the window was on, not to one it was pushed to just before", async () => {
    for (const [awakeThere, starts] of [[3000, 1], [15_000, 2]] as const) {
      const b = bench({ display: desk });
      await b.play(); b.host.display = { shared: false, id: "laptop" }; await b.advance(awakeThere); await b.sleep();
      expect(b.starts).toHaveLength(starts);
      b.session.stop();
    }
  });
});

describe("the camera after a wake", () => {
  test("comes back slowly", async () => {
    const b = bench();
    try {
      await b.play(); b.sim.setNoDevices(true); await b.sleep(); await b.advance(10_000);
      expect(b.session.status()).toBe("waking");
      expect(b.session.detail()).toBe(waitingFor.camera);
      b.sim.setNoDevices(false); await b.advance(16_000);
      expect(b.starts).toHaveLength(2);
    } finally { b.session.stop(); }
  });

  test("is a different one: it is never opened", async () => {
    const b = bench();
    await b.session.camera().refresh();
    const wanted = b.session.camera().device()!;
    await b.session.start(12000); await b.advance(2000);
    const step = b.sim.port.step.bind(b.sim.port);
    b.sim.port.step = async request => {
      const reply = await step(request);
      return reply.kind !== "devices" ? reply : { ...reply, devices: reply.devices.map(d =>
        d.device_id === wanted.device_id ? { ...d, device_id: "replacement" } : d) };
    };
    await b.sleep(); await b.advance(GIVE_UP_MS);
    expect(b.captured).toHaveLength(1);
    expect(b.session.status()).toBe("stopped");
    expect(b.session.detail()).toBe(gaveUp("camera"));
  });

  test("is busy, or stops again right after it opened: the tries go on", async () => {
    const b = bench();
    try {
      await b.play(); b.camera.reject = true; await b.sleep(); await b.advance(1000);
      expect(b.session.status()).toBe("waking");
      b.camera.reject = false; await b.advance(8000);
      expect(b.starts).toHaveLength(2);
      b.session.interrupt("camera"); await settle();
      expect(b.session.status()).toBe("waking");
      await b.advance(30_000);
      expect(b.starts).toHaveLength(3);
    } finally { b.session.stop(); }
  });

  test("never answers: it still gives up", async () => {
    const b = bench();
    await b.play(); b.camera.hang = new Promise(() => {}); await b.sleep(); await b.advance(GIVE_UP_MS);
    expect(b.session.status()).toBe("stopped");
    expect(b.session.detail()).toBe(gaveUp("video"));
  });

  test("Stop during the wait ends it at once, also while the camera is opening", async () => {
    for (const opening of [false, true]) {
      const b = bench();
      await b.play();
      let open: () => void = () => {};
      if (opening) b.camera.hang = new Promise(resolve => { open = resolve; });
      else b.host.display = null;
      await b.sleep(); expect(b.session.status()).toBe("waking");
      b.session.stop(); expect(b.session.status()).toBe("stopped");
      open(); b.host.display = tv; await settle(); await b.advance(GIVE_UP_MS);
      expect(b.starts).toHaveLength(1);
      expect(b.sim.getActiveRun()).toBeUndefined();
      expect(b.session.detail()).toBeUndefined();
      expect(b.clock.deadlines.size).toBe(0);
    }
  });

  test("Stop takes away a promise that it comes back, but a reason stays readable", async () => {
    const b = bench();
    await b.play();
    b.starts[0].show("warming", pictureLost); b.session.stop();
    expect(b.session.detail()).toBeUndefined();
    const c = bench();
    await c.play(); c.host.display = null; await c.sleep(); await c.advance(GIVE_UP_MS);
    c.session.interrupt(); // For example the window is covered and shown again.
    expect(c.session.detail()).toBe(gaveUp("screen"));
  });

  test("a second sleep during the wait starts the time over", async () => {
    const b = bench();
    try {
      await b.play(); b.host.display = null; await b.sleep(); await b.advance(GIVE_UP_MS - 20_000);
      await b.sleep(); await b.advance(60_000);
      expect(b.session.status()).toBe("waking");
      b.host.display = tv; await b.advance(31_000);
      expect(b.starts).toHaveLength(2);
    } finally { b.session.stop(); }
  });

  test("a player that cannot start yet is tried again, but a format it cannot play is final", async () => {
    const b = bench();
    await b.play(); await b.sleep();
    b.starts[1].show("unsupported"); await settle();
    expect(b.session.status()).toBe("waking");
    await b.advance(2000); expect(b.starts).toHaveLength(3);
    b.starts[2].show("unsupported", videoFormatRejected); await settle();
    expect(b.session.status()).toBe("unsupported");
    await b.advance(GIVE_UP_MS); expect(b.starts).toHaveLength(3);
    b.session.stop();
  });
});

describe("OBS after a wake", () => {
  test("keeps its connection, so a stream that survived can go on", async () => {
    const b = bench();
    try {
      await b.session.camera().refresh(); await b.session.camera().setBackup(true);
      await b.session.start(12000); await b.advance(2000);
      const lens = b.session.camera();
      await b.sleep();
      expect(b.starts).toHaveLength(2);
      expect(b.session.camera()).toBe(lens);
      expect(b.captured).toHaveLength(0);
      expect(b.camera.steps).not.toContain("stop");
    } finally { b.session.stop(); }
  });

  test("also restarts when OBS is the only source", async () => {
    const b = bench({ legacy: true });
    try {
      await b.play(); await b.sleep();
      expect(b.starts).toHaveLength(2);
      expect(b.starts[1].target.revision).toBe("1");
      expect(b.camera.steps.every(op => op === "look")).toBeTrue();
    } finally { b.session.stop(); }
  });
});

describe("keeping the screen on", () => {
  test("is asked for from the first fill to the end, and never in setup", async () => {
    const b = bench();
    await b.session.camera().refresh(); await b.advance(60_000);
    expect(b.awake.reports).toEqual([]);
    await b.session.start(12000); await settle();
    expect(b.session.status()).toBe("warming");
    expect(b.awake.reports).toEqual([true]);
    b.starts[0].show("playing"); await b.advance(20_000);
    b.starts[0].show("warming", pictureLost); await b.advance(20_000); // It comes back by itself.
    b.starts[0].show("playing"); await b.advance(20_000);
    expect(b.awake.reports.length).toBeGreaterThanOrEqual(12); // Repeated, so a dead window goes quiet.
    expect(b.awake.reports.every(on => on)).toBeTrue();
    b.session.stop();
    expect(b.awake.reports.at(-1)).toBeFalse();
    const ended = b.awake.reports.length;
    await b.advance(60_000);
    expect(b.awake.reports).toHaveLength(ended);
  });

  test("lasts while it comes back after a sleep, and ends when that is given up", async () => {
    const b = bench();
    await b.play(); b.host.display = null; await b.sleep();
    expect(b.session.status()).toBe("waking");
    expect(b.awake.reports.every(on => on)).toBeTrue();
    await b.advance(GIVE_UP_MS);
    expect(b.session.status()).toBe("stopped");
    expect(b.awake.reports.at(-1)).toBeFalse();
  });

  test("ends when the window is hidden, the player gives up or the camera is gone", async () => {
    for (const end of [
      (b: ReturnType<typeof bench>) => b.session.interrupt(),
      (b: ReturnType<typeof bench>) => b.starts[0].show("unsupported"),
      (b: ReturnType<typeof bench>) => b.starts[0].show("stopped"),
    ]) {
      const b = bench();
      await b.play();
      expect(b.awake.reports.at(-1)).toBeTrue();
      end(b); await settle();
      expect(b.awake.reports.at(-1)).toBeFalse();
      b.session.stop();
    }
  });

  test("a refusal or no answer never touches playback", async () => {
    const b = bench();
    try {
      b.awake.refuse = true;
      await b.play(); await b.advance(6000);
      expect(b.session.awakeRefused()).toBeTrue();
      b.awake.fail = true; await b.advance(20_000);
      expect(b.session.status()).toBe("playing");
      expect(b.starts).toHaveLength(1);
      b.awake.refuse = b.awake.fail = false; await b.advance(6000);
      expect(b.session.awakeRefused()).toBeFalse();
    } finally { b.session.stop(); }
  });
});

test("only an exact answer about sleep is accepted", () => {
  const good = { awake_ms: 1, slept_ms: 0, minimized: false, display: { shared: true, id: "a" } };
  expect(parseSleepReply(good)).toEqual(good);
  expect(parseSleepReply({ ...good, display: null }).display).toBeNull();
  for (const bad of [null, {}, { ...good, slept_ms: -1 }, { ...good, awake_ms: 0.5 }, { ...good, minimized: 0 },
    { ...good, display: undefined }, { ...good, display: { shared: true, id: "" } }]) expect(() => parseSleepReply(bad)).toThrow();
});
