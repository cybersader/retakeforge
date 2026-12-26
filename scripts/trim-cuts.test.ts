import { describe, expect, test } from "bun:test";
import { createPressGuard } from "../src/lib/onePress";
import { wholeRange, type TrackedSaveRange } from "../src/lib/delaySave";
import { dragTrim, nudgeTrim, savedTrim, trimAt, type TrimLimits } from "../src/lib/trimCuts";
import type { Bounds } from "../src/types/delayLoop";

/** A clip with a picture to cut at every `gopMs`, and 20 ms of sound after the last picture. */
function clip(gopMs: number, count: number): TrimLimits {
  const cuts = Array.from({ length: count }, (_, i) => ({ start_ms: i * gopMs, end_ms: (i + 1) * gopMs }));
  return { cuts, durationMs: gopMs * count + 20, minMs: 500 };
}
const whole = (c: TrimLimits) => ({ start_ms: 0, end_ms: c.durationMs });

describe("a trim is shown as it will be saved", () => {
  test("no way of moving an edge leads to a trim that saving would change", () => {
    for (const c of [clip(1000, 7), clip(500, 14), clip(400, 20), clip(2000, 4), clip(500, 1), clip(1000, 1)]) {
      let span = whole(c);
      for (let i = 0; i < 400; i++) {
        const edge = i % 3 ? "start" : "end", to = (i * 977) % (c.durationMs + 900) - 300;
        span = [dragTrim, trimAt][i % 2](c, span, edge, to);
        if (i % 5 === 0) span = nudgeTrim(c, span, edge, i % 2 ? 500 : -500);
        expect(savedTrim(c, span)).toEqual(span);
        expect(span.end_ms - span.start_ms).toBeGreaterThanOrEqual(500);
      }
    }
  });
  test("the reported case: 1.5 to 6.0 seconds was saved as 1.0 to 6.0, so 1.5 is never offered", () => {
    const c = clip(1000, 7);
    expect(savedTrim(c, { start_ms: 1500, end_ms: 6000 })).toEqual({ start_ms: 1000, end_ms: 6000 });
    let span = dragTrim(c, whole(c), "end", 6000);
    const starts = [500, 500, 500, -500].map(by => (span = nudgeTrim(c, span, "start", by)).start_ms);
    expect(starts).toEqual([1000, 2000, 3000, 2000]);
  });
  test("a step is half a second where the video allows it, and an edge stops at the limits", () => {
    const c = clip(500, 6);
    let span = nudgeTrim(c, whole(c), "end", -500);
    expect(span).toEqual({ start_ms: 0, end_ms: 2500 });
    for (let i = 0; i < 20; i++) span = nudgeTrim(c, span, "start", 500);
    expect(span).toEqual({ start_ms: 2000, end_ms: 2500 });
    expect(nudgeTrim(c, span, "end", -500)).toEqual(span);
  });
  test("the picture on screen stays in the clip", () => {
    const c = clip(1000, 7);
    expect(trimAt(c, whole(c), "start", 2900).start_ms).toBe(2000);
    expect(trimAt(c, whole(c), "end", 4100).end_ms).toBe(5000);
  });
  test("taking everything back gives the whole clip with its last sound", () => {
    const c = clip(1000, 7), trimmed = nudgeTrim(c, whole(c), "start", 500);
    expect(trimmed).toEqual({ start_ms: 1000, end_ms: 7000 });
    expect(nudgeTrim(c, trimmed, "start", -500)).toEqual(whole(c));
  });
});

test("the phone names the length that is really kept", () => {
  const keys = Array.from({ length: 30 }, (_, i) => ({ seq: String(i), start_ms: i * 1000, end_ms: (i + 1) * 1000 }));
  const bounds = { oldest_ms: 0, wall_ms: 30_400, safe_end_ms: 30_000, keys } as unknown as Bounds;
  const range = { start_ms: 14_300, end_ms: 20_300 } as TrackedSaveRange;
  expect(wholeRange(bounds, range)).toMatchObject({ start_ms: 14_000, end_ms: 21_000 });
  expect(wholeRange(bounds, undefined)).toBeUndefined();
});

test("presses close together are one press, unless something else is chosen by then", () => {
  let now = 0;
  const guard = createPressGuard(() => now);
  const press = (after: number, part = "live", at = 0) => { now += after; return guard(part, at); };
  expect([press(0), press(100), press(660), press(660), press(1000), press(500), press(100, "other"), press(100, "other", 10_000)])
    .toEqual([false, true, true, true, false, true, false, false]);
});
