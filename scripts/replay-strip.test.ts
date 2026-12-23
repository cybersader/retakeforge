import { describe, expect, spyOn, test } from "bun:test";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import rawTrace from "./fixtures/replay/strip-1x-stale.json";
import { createStripWall, glide, stepStripCursor, stripLayout, type StripWall } from "../src/lib/delayFilmstrip";
import { bounded } from "../src/lib/delayStage";
import {
  coastOverrun,
  createVirtualClock,
  driveStrip,
  parseTrace,
  replayIO,
  replayPort,
  rulerJolts,
} from "../src/lib/replayHarness";

const srcRoot = fileURLToPath(new URL("../src", import.meta.url));

function walkTsFiles(dir: string): string[] {
  const out: string[] = [];
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) out.push(...walkTsFiles(full));
    else if (/\.(ts|tsx)$/.test(entry)) out.push(full);
  }
  return out;
}

describe("replayHarness virtual clock, ReplayPort, and strip smoothness", () => {
  const trace = parseTrace(rawTrace);

  test("parseTrace enforces closed C0 schema and monotonic timestamps", () => {
    expect(trace.schema).toBe("rf.replay.v0");
    expect(trace.origin).toBe("synthetic");
    expect(trace.events.length).toBeGreaterThan(250);

    expect(() => parseTrace({ ...rawTrace, extra: true })).toThrow();
    expect(() => parseTrace({ ...rawTrace, origin: "cloud" })).toThrow();
    expect(() =>
      parseTrace({
        schema: "rf.replay.v0",
        origin: "synthetic",
        events: [
          { t: 2000, k: "ui/action", action: "rewind_10s" },
          { t: 1000, k: "ui/action", action: "return_live" },
        ],
      }),
    ).toThrow(/Non-monotonic/);
    expect(() =>
      parseTrace({
        schema: "rf.replay.v0",
        origin: "synthetic",
        events: [{ t: 1000, k: "ui/action", action: "free_string_leak" }],
      }),
    ).toThrow();
    expect(() =>
      parseTrace({
        schema: "rf.replay.v0",
        origin: "synthetic",
        events: [{ t: 1000, k: "layout/rect", id: "unknown_id", x: 0, y: 0, w: 10, h: 10 }],
      }),
    ).toThrow();
  });

  test("virtual clock steps deadline-by-deadline in (deadline, seq) order and guards runaway loops", async () => {
    const clock = createVirtualClock(100);
    const seen: string[] = [];

    clock.timer(50, () => seen.push(`b@${clock.now()}`));
    clock.timer(20, () => {
      seen.push(`a1@${clock.now()}`);
      clock.timer(10, () => seen.push(`a2@${clock.now()}`));
    });
    clock.timer(20, () => seen.push(`a1-tie@${clock.now()}`));

    await clock.advanceTo(60);
    expect(seen).toEqual(["a1@20", "a1-tie@20", "a2@30", "b@50"]);
    expect(clock.now()).toBe(60);

    const runaway = createVirtualClock(10);
    const loop = () => runaway.timer(1, loop);
    loop();
    await expect(runaway.advanceTo(100)).rejects.toThrow(/maxFirings/);
  });

  test("replayPort honors recorded latency, hangs on null reply to exercise bounded(), and handles misses", async () => {
    const clock = createVirtualClock();
    const port = replayPort(clock, trace, { match: "strict", onMiss: "stale_view" });
    const io = replayIO(clock, port);

    const firstIpc = trace.events.find(ev => ev.k === "ipc/delay")!;
    const replyPromise = port.step(firstIpc.req);
    let settled = false;
    void replyPromise.then(() => {
      settled = true;
    });

    await clock.advanceTo(5);
    expect(settled).toBe(false);
    await clock.advanceTo((firstIpc.reply_t ?? 0) / 1000);
    const reply = await replyPromise;
    expect(reply.kind).toBe("replay_bounds");

    // Exhaust the remaining non-null polls so the next request hits the null (hung) entry
    for (let i = 0; i < 12; i++) {
      void port.step(firstIpc.req);
    }
    const controller = new AbortController();
    const hung = bounded(io, controller.signal, 900, () => port.step(firstIpc.req));
    const advance = clock.advanceTo(5000);
    await expect(hung).rejects.toThrow(/cancelled/i);
    await advance;

    const miss = await port.step(firstIpc.req);
    expect(miss).toEqual({ kind: "rejected", reason: "stale_view" });
  });

  test("production createStripWall avoids sawtooth jolts and bounds stale-IPC coasting", async () => {
    const clock = createVirtualClock();
    const samples = await driveStrip(trace, clock, createStripWall(600));

    expect(samples.length).toBeGreaterThanOrEqual(290);
    expect(rulerJolts(samples)).toBe(0);
    expect(samples.every(s => s.drawn >= s.cursor)).toBe(true);
    expect(coastOverrun(samples)).toBeLessThanOrEqual(616);
  });

  test("negative control: stepped raw wall_ms produces >= 10 ruler jolts", async () => {
    const steppedWall: StripWall = {
      at(bounds, cursor) {
        if (!bounds) return cursor;
        return Math.max(cursor, bounds.wall_ms);
      },
    };
    const samples = await driveStrip(trace, createVirtualClock(), steppedWall);
    expect(rulerJolts(samples)).toBeGreaterThanOrEqual(10);
  });

  test("negative control: unbounded coasting overflows > 1500ms during IPC stall", async () => {
    const samples = await driveStrip(trace, createVirtualClock(), createStripWall(Infinity));
    expect(coastOverrun(samples)).toBeGreaterThan(1500);
  });

  test("Live Delay stepStripCursor keeps ruler <= 1px under 250ms stepped bounds (with sawtooth control)", () => {
    const firstIpc = trace.events.find(ev => ev.k === "ipc/delay" && ev.reply?.kind === "replay_bounds");
    if (!firstIpc || firstIpc.k !== "ipc/delay" || firstIpc.reply?.kind !== "replay_bounds") {
      throw new Error("Expected initial replay_bounds in fixture");
    }
    const baseBounds = firstIpc.reply.bounds;
    const width = 912;
    const dpr = 1;
    const smoothWallClock = createStripWall(600);
    const legacyWallClock = createStripWall(600);

    let smoothAt: number | undefined;
    let legacyAt: number | undefined;
    const smoothWallXs: number[] = [];
    const legacyWallXs: number[] = [];

    for (let f = 0; f < 90; f++) {
      const now = f * (1000 / 60);
      const steppedMs = Math.floor(now / 250) * 250;
      const bounds = { ...baseBounds, wall_ms: baseBounds.wall_ms + steppedMs };
      const steppedCursor = bounds.wall_ms;

      const smoothWall = smoothWallClock.at(bounds, steppedCursor, now);
      smoothAt = stepStripCursor(smoothAt, {
        live: true,
        goal: undefined,
        cursor: steppedCursor,
        smoothWall,
        dt: 1000 / 60,
        dragging: false,
        reduced: false,
      });
      smoothWallXs.push(stripLayout({ ...bounds, wall_ms: smoothWall }, smoothAt, width, dpr).wall);

      const legacyWall = legacyWallClock.at(bounds, steppedCursor, now);
      legacyAt = glide(legacyAt ?? steppedCursor, steppedCursor, 1000 / 60, false, false);
      legacyWallXs.push(stripLayout({ ...bounds, wall_ms: legacyWall }, legacyAt, width, dpr).wall);
    }

    const smoothRange = Math.max(...smoothWallXs) - Math.min(...smoothWallXs);
    const legacyRange = Math.max(...legacyWallXs) - Math.min(...legacyWallXs);
    expect(smoothRange).toBeLessThanOrEqual(1);
    expect(legacyRange).toBeGreaterThanOrEqual(3);
  });

  test("deterministic byte-identical replay with zero non-zero setTimeout calls under 200ms", async () => {
    const spy = spyOn(globalThis, "setTimeout");
    const t0 = performance.now();
    try {
      const runA = await driveStrip(trace, createVirtualClock(), createStripWall(600));
      const runB = await driveStrip(trace, createVirtualClock(), createStripWall(600));
      const elapsedMs = performance.now() - t0;

      expect(JSON.stringify(runA)).toBe(JSON.stringify(runB));
      expect(elapsedMs).toBeLessThan(200);
      const nonzeroSleeps = spy.mock.calls.filter(call => Number(call[1] ?? 0) > 0);
      expect(nonzeroSleeps).toEqual([]);
    } finally {
      spy.mockRestore();
    }
  });

  test("import boundary: production src/ never imports replayHarness and replayHarness stays Solid/DOM-free", () => {
    const files = walkTsFiles(srcRoot);
    const importers: string[] = [];
    for (const file of files) {
      const rel = relative(srcRoot, file).replace(/\\/g, "/");
      const content = readFileSync(file, "utf8");
      if (rel === "lib/replayHarness.ts") {
        expect(content).not.toMatch(/from\s+["']solid-js/);
        expect(content).not.toMatch(/\b(document|window|HTMLElement)\b/);
      } else if (/replayHarness/.test(content)) {
        importers.push(rel);
      }
    }
    expect(importers).toEqual([]);
  });
});
