import { describe, expect, test } from "bun:test";
import { canProveSameCamera } from "../src/components/delay/CameraSetup";
import { createDelaySession } from "../src/components/delay/DelayStage";
import type { CapturePort } from "../src/ipc/capture";
import { createCaptureSim } from "../src/ipc/captureSim";
import type { ReviewPort } from "../src/ipc/review";
import type { StageStatus } from "../src/lib/delayStage";
import { clipScreenHint } from "../src/lib/remoteWays";
import type { CaptureSystem } from "../src/types/capture";
import type { Target } from "../src/types/delayLoop";
import type { ReviewReply } from "../src/types/review";

const idle: Target = { station_id: "local-program", session_id: "2".repeat(32), binding_epoch: "1", reader: null, revision: "0" };
const settle = async () => { for (let i = 0; i < 12; i++) await new Promise<void>(resolve => setImmediate(resolve)); };

function bench(options: { system?: CaptureSystem; privateScreen?: boolean } = {}) {
  const sim = createCaptureSim({ system: options.system ?? "debian" });
  const starts: { target: Target; delay: number; freshStart: boolean; show(status: StageStatus, detail?: string): void; stopped: boolean }[] = [];
  const captured: string[] = [];
  let revision = 0;
  let isPrivate = options.privateScreen ?? true;
  let reviewDescribeCount = 0;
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
      if (request.op === "start") captured.push(`${request.device_id}:${request.mode_id}`);
      return sim.port.step(request);
    },
  };
  const session = createDelaySession(
    {
      async step() {
        return { kind: "described", target: { ...idle, revision: String(++revision), reader: null } };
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
        async stop() { if (!run.stopped) { run.stopped = true; show("stopped"); } return true; },
      };
    },
    () => false,
    reviewHost,
  );
  return {
    session,
    sim,
    starts,
    captured,
    setPrivate(next: boolean) { isPrivate = next; },
    get reviewDescribeCount() { return reviewDescribeCount; },
    async play(delay = 9000) {
      await session.camera().refresh();
      await session.refreshReview();
      await session.start(delay);
      await settle();
      starts.at(-1)?.show("playing");
      await settle();
    },
    async loseCamera() {
      sim.dropCamera();
      await session.checkCamera();
      await settle();
    },
  };
}

describe("camera-comes-back unit contracts", () => {
  test("canProveSameCamera allows Linux systems and refuses Windows, macOS, and unknown", () => {
    for (const s of ["debian", "fedora", "arch", "linux"] as const) expect(canProveSameCamera(s)).toBe(true);
    for (const s of ["windows", "macos", undefined] as const) expect(canProveSameCamera(s)).toBe(false);
  });

  test("Linux camera loss supports one-press restart at the old delay", async () => {
    const b = bench({ system: "fedora" });
    try {
      await b.play(9000);
      await b.loseCamera();
      expect(b.session.status()).toBe("stopped");
      expect(b.session.stoppedRun()?.reason).toBe("camera");
      expect(b.session.canDirectRestart()).toBe(true);
      expect(b.captured).toHaveLength(1);

      let prepared = false;
      await b.session.startAgain(() => { prepared = true; });
      await settle();
      expect(prepared).toBe(true);
      expect(b.session.status()).toBe("warming");
      expect(b.starts).toHaveLength(2);
      expect(b.starts[1]).toMatchObject({ delay: 9000, freshStart: true });
      expect(b.captured).toHaveLength(2);
      expect(b.captured[1]).toBe(b.captured[0]);
      expect(b.session.camera().searched()).toBe(true);
    } finally { b.session.stop(); }
  });

  test("camera not back stays stopped with guidance, then runs once it returns", async () => {
    const b = bench({ system: "debian" });
    try {
      await b.play(7000);
      b.sim.setNoDevices(true);
      await b.loseCamera();
      await b.session.startAgain();
      await settle();
      expect(b.session.status()).toBe("stopped");
      expect(b.session.retryNote()).toContain("Plug it in");
      expect(b.captured).toHaveLength(1);

      b.sim.setNoDevices(false);
      await b.session.startAgain();
      await settle();
      expect(b.session.status()).toBe("warming");
      expect(b.session.retryNote()).toBe("");
      expect(b.starts).toHaveLength(2);
      expect(b.starts[1].delay).toBe(7000);
    } finally { b.session.stop(); }
  });

  test("a different camera with the same name is never started", async () => {
    const b = bench({ system: "debian" });
    try {
      await b.play(12000);
      await b.loseCamera();
      b.sim.replaceCamera({ device_id: "different-unit", name: "Studio Camera A" });
      await b.session.startAgain();
      await settle();
      expect(b.session.status()).toBe("stopped");
      expect(b.session.retryNote()).toContain("Plug it in");
      expect(b.captured).toHaveLength(1);
    } finally { b.session.stop(); }
  });

  test("Windows and macOS cannot prove the same camera and lead to the start screen", async () => {
    for (const system of ["windows", "macos"] as const) {
      const b = bench({ system });
      try {
        await b.play(12000);
        await b.loseCamera();
        expect(b.session.status()).toBe("stopped");
        expect(b.session.stoppedRun()?.provable).toBe(false);
        expect(b.session.canDirectRestart()).toBe(false);
        await b.session.startAgain();
        await settle();
        expect(b.session.status()).toBe("identify");
        expect(b.captured).toHaveLength(1);
      } finally { b.session.stop(); }
    }
  });

  test("display becoming shared while camera is away re-runs display check and drops privacy before launch", async () => {
    const b = bench({ system: "debian", privateScreen: true });
    try {
      await b.play(9000);
      expect(b.session.deskPrivate()).toBe(true);
      await b.loseCamera();
      b.setPrivate(false);
      const checksBefore = b.reviewDescribeCount;
      let privateAtPrepared: boolean | undefined;
      await b.session.startAgain(() => { privateAtPrepared = b.session.deskPrivate(); });
      await settle();
      expect(b.reviewDescribeCount).toBeGreaterThan(checksBefore);
      expect(privateAtPrepared).toBe(false);
      expect(b.session.deskPrivate()).toBe(false);
      expect(b.session.status()).toBe("warming");
      expect(b.starts).toHaveLength(2);
    } finally { b.session.stop(); }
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
