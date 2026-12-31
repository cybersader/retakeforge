import { describe, expect, test } from "bun:test";
import { knowsCameraByPort } from "../src/components/delay/CameraSetup";
import { createDelaySession, TEARDOWN_WAIT_MS } from "../src/components/delay/DelayStage";
import type { CapturePort } from "../src/ipc/capture";
import { createCaptureSim } from "../src/ipc/captureSim";
import type { ReviewPort } from "../src/ipc/review";
import { screensChanged } from "../src/ipc/screens";
import type { DisplayEvidence } from "../src/ipc/sleep";
import type { StageStatus } from "../src/lib/delayStage";
import { clipScreenHint } from "../src/lib/remoteWays";
import type { CaptureReply, CaptureRequest, CaptureSystem } from "../src/types/capture";
import type { Target } from "../src/types/delayLoop";
import type { ReviewReply } from "../src/types/review";

const idle: Target = { station_id: "local-program", session_id: "2".repeat(32), binding_epoch: "1", reader: null, revision: "0" };
const tv: DisplayEvidence = { shared: true, id: "tv" };
const settle = async () => { for (let i = 0; i < 16; i++) await new Promise<void>(resolve => setImmediate(resolve)); };

function deferred<T = void>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(r => { resolve = r; });
  return { promise, resolve };
}

function bench(options: {
  system?: CaptureSystem;
  privateScreen?: boolean;
  refused?: boolean;
  withSleep?: boolean;
} = {}) {
  const clock = { time: 0, deadlines: new Map<() => void, number>() };
  const timer = (ms: number, fire: () => void) => {
    const key = () => fire();
    clock.deadlines.set(key, clock.time + ms);
    return () => { clock.deadlines.delete(key); };
  };
  const sim = createCaptureSim({ system: options.system ?? "debian", refused: options.refused });
  const starts: { target: Target; delay: number; freshStart: boolean; show(status: StageStatus, detail?: string): void; stopped: boolean }[] = [];
  const captured: string[] = [];
  const captureOps: string[] = [];
  let revision = 0;
  let isPrivate = options.privateScreen ?? true;
  let reviewDescribeCount = 0;
  let sleptMs = 0;
  let stageStopGate: Promise<void> | undefined;
  let describeGate: Promise<void> | undefined;
  let describeReader: string | null = null;
  let overrideCapture: ((req: CaptureRequest) => Promise<CaptureReply> | undefined) | undefined;

  const reviewHost: ReviewPort = {
    async step(request): Promise<ReviewReply> {
      if (request.op === "describe") {
        reviewDescribeCount++;
        return isPrivate
          ? { kind: "ready", library_ready: true, saved_count: 1, min_trim_ms: 2000, only_tv: false }
          : { kind: "blocked", code: "mirrored_display", message: "Shared screen", only_tv: false };
      }
      if (request.op === "close_media") return { kind: "closed" };
      if (request.op === "list") return { kind: "takes", takes: [] };
      return { kind: "rejected", code: "denied", message: "denied" };
    },
  };
  const port: CapturePort = {
    async step(request) {
      captureOps.push(request.op);
      const custom = overrideCapture?.(request);
      if (custom) return custom;
      if (request.op === "start") captured.push(`${request.device_id}:${request.mode_id}`);
      return sim.port.step(request);
    },
  };
  const session = createDelaySession(
    {
      async step() {
        if (describeGate) await describeGate;
        return { kind: "described", target: { ...idle, revision: String(++revision), reader: describeReader } };
      },
    },
    idle,
    port,
    (target, delay, show, freshStart) => {
      const run = { target, delay, freshStart, show, stopped: false };
      starts.push(run);
      return {
        get delay() { return delay; },
        async tick() {},
        resume() {},
        setSignalLost() {},
        async stop() {
          if (stageStopGate) await stageStopGate;
          if (!run.stopped) { run.stopped = true; show("stopped"); }
          return true;
        },
      };
    },
    () => false,
    reviewHost,
    {
      io: { now: () => clock.time, timer },
      port: options.withSleep ? {
        async read() { return { awake_ms: clock.time, slept_ms: sleptMs, minimized: false, display: tv }; },
        async running() { return false; },
      } : undefined,
    },
  );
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
  return {
    session,
    sim,
    starts,
    captured,
    captureOps,
    clock,
    advance,
    setPrivate(next: boolean) { isPrivate = next; },
    setStageStopGate(gate: Promise<void> | undefined) { stageStopGate = gate; },
    setDescribeGate(gate: Promise<void> | undefined) { describeGate = gate; },
    setDescribeReader(reader: string | null) { describeReader = reader; },
    setOverrideCapture(fn: ((req: CaptureRequest) => Promise<CaptureReply> | undefined) | undefined) { overrideCapture = fn; },
    async sleep(ms = 60_000) { sleptMs += ms; await advance(1500); },
    get reviewDescribeCount() { return reviewDescribeCount; },
    async play(delay = 9000) {
      await session.camera().refresh();
      await session.refreshReview();
      await session.start(delay);
      await settle();
      starts.at(-1)?.show("playing");
      await advance(2000);
    },
    async loseCamera() {
      sim.dropCamera();
      await session.checkCamera();
      await settle();
    },
  };
}

describe("camera-comes-back unit contracts", () => {
  test("knowsCameraByPort allows Linux systems and refuses Windows, macOS, and unknown", () => {
    for (const s of ["debian", "fedora", "arch", "linux"] as const) expect(knowsCameraByPort(s)).toBe(true);
    for (const s of ["windows", "macos", undefined] as const) expect(knowsCameraByPort(s)).toBe(false);
  });

  test("same port and same model without a unique serial starts with one press; another port or another model does not", async () => {
    // Budget capture stick on Linux: no unique USB serial, identified by USB port + model (stable device_id).
    const samePortStick = { device_id: "linux-port-1-2-ms2109-noserial", name: "USB Video" };
    const b = bench({ system: "fedora" });
    try {
      b.sim.replaceCamera(samePortStick);
      await b.play(9000);
      await b.loseCamera();

      // Another USB port with the same model (different device_id, same name) does not start.
      b.sim.replaceCamera({ device_id: "linux-port-1-4-ms2109-noserial", name: "USB Video" });
      await b.session.startAgain();
      await settle();
      expect(b.session.status()).toBe("stopped");
      expect(b.captured).toHaveLength(1);

      // Another model on the same port (different device_id and name) does not start.
      b.sim.replaceCamera({ device_id: "linux-port-1-2-othercam", name: "Other Webcam" });
      await b.session.startAgain();
      await settle();
      expect(b.session.status()).toBe("stopped");
      expect(b.captured).toHaveLength(1);

      // Same port and same model returns -> starts with one press at the old delay.
      b.sim.replaceCamera(samePortStick);
      await b.session.startAgain();
      await settle();
      expect(b.session.status()).toBe("warming");
      expect(b.starts).toHaveLength(2);
      expect(b.starts[1]).toMatchObject({ delay: 9000, freshStart: true });
      expect(b.captured).toHaveLength(2);
      expect(b.captured[1]).toBe(b.captured[0]);
      expect(b.session.camera().searched()).toBe(true);
    } finally { b.session.stop(); }
  });

  test("teardown wait stops after 5 seconds, unlocks buttons, and says what to do", async () => {
    const b = bench({ system: "debian" });
    const hungStop = deferred();
    try {
      await b.play(9000);
      b.setStageStopGate(hungStop.promise);
      await b.loseCamera();
      expect(b.session.status()).toBe("stopped");

      const attempt = b.session.startAgain();
      await settle();
      expect(b.session.switching()).toBe(true);

      await b.advance(TEARDOWN_WAIT_MS);
      await attempt;
      expect(b.session.switching()).toBe(false);
      expect(b.session.status()).toBe("stopped");
      expect(b.session.retryNote()).toContain("still closing");
      expect(b.captured).toHaveLength(1);

      // Once the old teardown finally finishes, the next press works cleanly.
      hungStop.resolve();
      await settle();
      await b.session.startAgain();
      await settle();
      expect(b.session.status()).toBe("warming");
      expect(b.starts).toHaveLength(2);
    } finally {
      hungStop.resolve();
      b.session.stop();
    }
  });

  test("screen changing during restart after reviewPort answered ready is treated as not private", async () => {
    const b = bench({ system: "debian", privateScreen: true });
    const holdDescribe = deferred();
    try {
      await b.play(9000);
      expect(b.session.deskPrivate()).toBe(true);
      await b.loseCamera();

      // Let the pre-restore describe succeed, then hold the post-restore describe so reviewPort finishes first.
      let describeCalls = 0;
      const origStartAgain = b.session.startAgain;
      b.setOverrideCapture(req => {
        if (req.op === "start") {
          // Arm the describe gate right as the camera opens, before the post-open describe runs.
          describeCalls++;
          if (describeCalls === 1) b.setDescribeGate(holdDescribe.promise);
        }
        return undefined;
      });

      let privateAtPrepared: boolean | undefined;
      const attempt = origStartAgain(() => { privateAtPrepared = b.session.deskPrivate(); });
      await settle();
      // By now reviewPort already answered "ready", while port.step("describe") is still pending.
      expect(b.reviewDescribeCount).toBeGreaterThan(0);
      // Screen changes right now before launch!
      b.setPrivate(false);
      screensChanged();
      holdDescribe.resolve();
      await attempt;
      await settle();

      expect(privateAtPrepared).toBe(false);
      expect(b.session.deskPrivate()).toBe(false);
      expect(b.session.status()).toBe("warming");
      expect(b.starts).toHaveLength(2);
    } finally {
      holdDescribe.resolve();
      b.session.stop();
    }
  });

  test("broken-off restart awaits next.stop() in tornDown and shows Retry stop when stop fails", async () => {
    const b = bench({ system: "debian" });
    const stopGate = deferred();
    let stopStarted = false;
    try {
      await b.play(9000);
      await b.loseCamera();

      // Make the post-open describe report a busy reader so startAgain breaks off AFTER next opened.
      b.setOverrideCapture(req => {
        if (req.op === "start") {
          b.setDescribeReader("other-reader");
        }
        if (req.op === "stop") {
          stopStarted = true;
          return stopGate.promise.then(() => ({ kind: "rejected", reason: "unavailable", detail: null }) as CaptureReply);
        }
        return undefined;
      });

      const attempt = b.session.startAgain();
      await settle();
      expect(stopStarted).toBe(true);
      stopGate.resolve();
      await attempt;
      await settle();

      // Because next.stop() failed, next is kept as camera() so Retry stop shows.
      expect(b.session.status()).toBe("stopped");
      expect(b.session.camera().stopFailed()).toBe(true);
      expect(b.session.canDirectRestart()).toBe(false);
    } finally {
      stopGate.resolve();
      b.session.stop();
    }
  });

  test("camera drop right before sleep chains prior tornDown into wake.pause()", async () => {
    const b = bench({ system: "debian", withSleep: true });
    const oldStopGate = deferred();
    try {
      await b.play(9000);
      b.setStageStopGate(oldStopGate.promise);
      await b.loseCamera();
      expect(b.session.status()).toBe("stopped");

      // Computer sleeps right after camera drop while old stage.stop() is still pending.
      await b.sleep();
      expect(b.session.status()).toBe("waking");
      // Wake restart MUST NOT open the camera yet while old stage.stop() is still in flight.
      expect(b.captured).toHaveLength(1);

      oldStopGate.resolve();
      await settle();
      expect(b.captured).toHaveLength(2);
      expect(b.starts).toHaveLength(2);
    } finally {
      oldStopGate.resolve();
      b.session.stop();
    }
  });

  test("true sentences for never-started, slow list, refused list/start, resumeParked, and Windows/macOS permissions", async () => {
    // 1. Camera that never gave a picture (opening -> stopped) sets neverStarted = true.
    const neverOpened = bench({ system: "debian", refused: true });
    try {
      await neverOpened.session.camera().refresh();
      await neverOpened.session.start(9000);
      await settle();
      await neverOpened.session.checkCamera();
      await settle();
      expect(neverOpened.session.status()).toBe("stopped");
      expect(neverOpened.session.stoppedRun()?.neverStarted).toBe(true);
      expect(neverOpened.session.stoppedRun()?.permissionDenied).toBe(false);
    } finally { neverOpened.session.stop(); }

    // 2. Slow list (> 5s) must NOT say "That camera is not connected."
    const slow = bench({ system: "debian" });
    const slowList = deferred<CaptureReply>();
    try {
      await slow.play(9000);
      await slow.loseCamera();
      slow.setOverrideCapture(req => req.op === "list" ? slowList.promise : undefined);
      const attempt = slow.session.startAgain();
      await settle();
      await slow.advance(TEARDOWN_WAIT_MS);
      await attempt;
      expect(slow.session.retryNote()).toContain("taking too long");
      expect(slow.session.retryNote()).not.toContain("not connected");
    } finally {
      slowList.resolve({ kind: "rejected", reason: "unavailable", detail: null });
      slow.session.stop();
    }

    // 3. Camera plugged in but start refused (busy, denied, unavailable) must NOT say "That camera is not connected."
    for (const [reason, expected] of [
      ["busy", "in use"],
      ["denied", "denied"],
      ["unavailable", "could not start"],
    ] as const) {
      const refused = bench({ system: "debian" });
      try {
        await refused.play(9000);
        await refused.loseCamera();
        refused.setOverrideCapture(req => req.op === "start" ? Promise.resolve({ kind: "rejected", reason, detail: null }) : undefined);
        await refused.session.startAgain();
        await settle();
        expect(refused.session.retryNote()).toContain(expected);
        expect(refused.session.retryNote()).not.toContain("not connected");
      } finally { refused.session.stop(); }
    }

    // 4. resumeParked with a dead camera calls stopRun("camera") so the camera reason and delay are kept.
    const parked = bench({ system: "debian", privateScreen: true });
    try {
      await parked.play(9000);
      await parked.session.openReviewPlaying();
      await settle();
      expect(parked.session.reviewing()).toBe(true);
      // Screen becomes shared during review -> parked with live camera, then camera dies before Go on.
      parked.setPrivate(false);
      await parked.session.refreshReview();
      await settle();
      expect(parked.session.status()).toBe("parked");
      parked.sim.dropCamera();
      await parked.session.camera().check();
      await parked.session.start(9000);
      await settle();
      expect(parked.session.status()).toBe("stopped");
      expect(parked.session.stoppedRun()?.reason).toBe("camera");
      expect(parked.session.stoppedRun()?.delay).toBe(9000);
    } finally { parked.session.stop(); }

    // 5. Windows/macOS: streaming disconnect has permissionDenied = false; opening refusal has permissionDenied = true.
    for (const system of ["windows", "macos"] as const) {
      const streamed = bench({ system });
      try {
        await streamed.play(12000);
        await streamed.loseCamera();
        expect(streamed.session.stoppedRun()?.knownByPort).toBe(false);
        expect(streamed.session.stoppedRun()?.neverStarted).toBe(false);
        expect(streamed.session.stoppedRun()?.permissionDenied).toBe(false);
        await streamed.session.startAgain();
        await settle();
        expect(streamed.session.status()).toBe("identify");
      } finally { streamed.session.stop(); }

      const denied = bench({ system, refused: true });
      try {
        await denied.session.camera().refresh();
        await denied.session.start(12000);
        await settle();
        await denied.session.checkCamera();
        await settle();
        expect(denied.session.stoppedRun()?.neverStarted).toBe(true);
        expect(denied.session.stoppedRun()?.permissionDenied).toBe(true);
      } finally { denied.session.stop(); }
    }
  });

  test("Back replays clipScreenHint names the way out for both list and clip page", () => {
    const base = { inButtons: false, inClipMenu: false, problem: false, ended: false, playing: true };
    expect(clipScreenHint("back_replays", { ...base, fromPage: false }))
      .toContain("Up, then OK, shows all clips.");
    expect(clipScreenHint("back_replays", { ...base, fromPage: true }))
      .toContain("Up, then OK, returns to the page.");
    expect(clipScreenHint("back_replays", { ...base, inButtons: true, fromPage: false }))
      .toContain("Up, then OK, shows all clips.");
    expect(clipScreenHint("back_replays", { ...base, inButtons: true, fromPage: true }))
      .toContain("Up, then OK, returns to the page.");
    expect(clipScreenHint("back_replays", { ...base, ended: true, fromPage: false }))
      .toContain("Up, then OK, shows all clips.");
    expect(clipScreenHint("back_replays", { ...base, problem: true, fromPage: true }))
      .toContain("Up, then OK, returns to the page.");
    // As now stays unchanged.
    expect(clipScreenHint("as_now", { ...base, fromPage: false }))
      .toBe("OK pauses. Left or right changes the clip. Down goes to the buttons. Back shows all clips.");
    expect(clipScreenHint("as_now", { ...base, fromPage: true }))
      .toBe("OK pauses. Left or right changes the clip. Down goes to the buttons. Back returns to the page.");
  });
});
