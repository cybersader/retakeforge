import { describe, expect, test } from "bun:test";
import playback from "./fixtures/delay-lookback.json";
import { currentSaveRange, triggerRoomSave, type RoomSave } from "../src/components/delay/SaveControl";
import { chosenSaveRange, createSaveClient, saveRange, type SaveSource } from "../src/lib/delaySave";
import { canControlPublicStage } from "../src/lib/delayRemoteKeys";
import { createSaveChooser } from "../src/lib/saveChooser";
import {
  atLongest, keepSelectable, keptSpan, moveSpan, nudgeSpan, requestFor, selectableFrom, spanMs, stripLength, stripView, type Span, type SpanPart,
} from "../src/lib/saveSpan";
import type { SaveIntent, SaveRequest } from "../src/types/save";

/** Groups of `group` ms from `oldest` up to `end`. The wall is part of a group further on. */
function buffer(oldest = 10_000, end = 58_000, group = 1000) {
  const keys = Array.from({ length: Math.floor((end - oldest) / group) }, (_, i) =>
    ({ seq: String(oldest / 1000 + i), start_ms: oldest + i * group, end_ms: oldest + (i + 1) * group }));
  return { ...playback.replies[1].bounds!, oldest_ms: oldest, safe_end_ms: end, wall_ms: end + 400, keys };
}
const span = (start_ms: number, end_ms: number): Span => ({ start_ms, end_ms });

describe("the range on screen is the range Save keeps", () => {
  test("a request keeps every group it touches, so a loose 6 seconds shows as 7", () => {
    const b = buffer();
    expect(keptSpan(b, span(52_000, 58_000))).toEqual(span(52_000, 58_000));
    expect(keptSpan(b, span(40_500, 46_500))).toEqual(span(40_000, 47_000));
    expect(keptSpan(b, span(80_000, 86_000))).toBeUndefined();
  });
  test("every range a person can reach is sent as it is shown", () => {
    for (const group of [500, 1000, 1001]) {
      const b = buffer(10_000, 10_000 + 48 * group, group), view = stripView(b, span(b.keys[36].start_ms, b.keys[41].end_ms));
      for (const part of ["start", "end", "whole"] as SpanPart[]) {
        for (let at = view.start_ms - 3000; at < view.end_ms + 3000; at += 370) {
          const shown = moveSpan(b, view, span(b.keys[36].start_ms, b.keys[41].end_ms), part, at), sent = requestFor(b, shown)!;
          expect(keptSpan(b, sent)).toEqual(shown);
          expect(spanMs(sent)).toBeGreaterThanOrEqual(1000);
          expect(spanMs(sent)).toBeLessThanOrEqual(12_000);
        }
      }
    }
  });
  test("a track that ends a few milliseconds early does not block or change the clip", () => {
    const b = { ...buffer(), safe_end_ms: 57_985 };
    expect(requestFor(b, span(52_000, 58_000))).toEqual(span(52_000, 57_985));
  });
  test("video that is gone, or not past the delay yet, is refused instead of replaced", () => {
    const b = buffer();
    expect(requestFor(b, span(9000, 15_000))).toBeUndefined();
    expect(requestFor(b, span(54_000, 60_000))).toBeUndefined();
  });
});

describe("limits", () => {
  const b = buffer(), start = span(40_000, 46_000), view = stripView(b, start);
  test("the strip shows everything that can be saved, always up to the newest video", () => {
    expect(stripView(b, span(52_000, 58_000))).toEqual(span(12_000, 58_000));
    expect(stripView(buffer(44_000), span(52_000, 58_000)).start_ms).toBeGreaterThanOrEqual(44_000);
    // The first second of a 7 second delay does not fill the strip, and later it has the same length.
    expect(stripView(buffer(57_000), span(57_000, 58_000), stripLength(7000))).toEqual(span(8000, 58_000));
    const early = stripView(b, span(14_000, 20_000));
    expect(early.start_ms).toBeGreaterThanOrEqual(selectableFrom(b));
    expect(early.start_ms).toBeLessThanOrEqual(14_000);
    expect(early.end_ms).toBe(58_000);
  });
  test("each edge moves alone and the middle keeps the length", () => {
    expect(moveSpan(b, view, start, "start", 37_600)).toEqual(span(38_000, 46_000));
    expect(moveSpan(b, view, start, "end", 48_300)).toEqual(span(40_000, 48_000));
    expect(moveSpan(b, view, start, "whole", 34_900)).toEqual(span(35_000, 41_000));
    expect(moveSpan(b, view, start, "whole", 90_000)).toEqual(span(52_000, 58_000));
  });
  test("a clip stays between 1 and 12 seconds", () => {
    expect(moveSpan(b, view, start, "start", 0)).toEqual(span(34_000, 46_000));
    expect(moveSpan(b, view, start, "start", 99_000)).toEqual(span(45_000, 46_000));
    expect(moveSpan(b, view, start, "end", 0)).toEqual(span(40_000, 41_000));
    expect(moveSpan(b, view, start, "end", 99_000)).toEqual(span(40_000, 52_000));
    expect(atLongest(b, span(34_000, 46_000))).toBe(true);
    expect(atLongest(b, start)).toBe(false);
  });
  test("a key moves half a second, or one group when groups are longer", () => {
    expect(nudgeSpan(b, view, start, "start", -1)).toEqual(span(39_000, 46_000));
    expect(nudgeSpan(b, view, start, "end", 1)).toEqual(span(40_000, 47_000));
    expect(nudgeSpan(b, view, start, "whole", -1)).toEqual(span(39_000, 45_000));
    expect(nudgeSpan(b, view, span(40_000, 52_000), "end", 1)).toEqual(span(40_000, 52_000));
    const quarter = buffer(10_000, 58_000, 250);
    expect(nudgeSpan(quarter, stripView(quarter, start), start, "start", -1)).toEqual(span(39_500, 46_000));
  });
  test("a start that rolls off moves up, and nothing is left below one second", () => {
    expect(keepSelectable(b, start)).toBe(start);
    const later = buffer(42_000);
    expect(keepSelectable(later, start)).toEqual(span(44_000, 46_000));
    expect(keepSelectable(buffer(45_000), start)).toBeUndefined();
  });
});

const window = playback.replies[1] as unknown as { target: SaveSource["target"]; plan: SaveSource["plan"] };
const source = (bounds = buffer()): SaveSource => ({ mode: "look_back", target: window.target, plan: window.plan, bounds });

function room(chosen?: Span, from: SaveSource = source()) {
  const sent: Span[] = [];
  return { sent, state: () => ({ kind: "idle" }), source: () => from, evidence: () => from, boundsOf: async () => from.bounds, chosen: () => chosen,
    client: { save: async (range: Span) => { sent.push(range); } } } as unknown as RoomSave & { sent: Span[] };
}
const player = (over = {}) => ({ shield: () => false, mode: () => "replay" as const, cursor: () => 50_300, ...over });

describe("Save with and without a chosen range", () => {
  test("without one, a press still sends the last 6 seconds", () => {
    const r = room();
    expect(triggerRoomSave(r, player())).toBe(true);
    expect(r.sent).toEqual([saveRange(source(), 50_300)!]);
    expect(r.sent[0]).toMatchObject(span(44_300, 50_300));
  });
  test("a chosen range is sent whatever frame is showing, even while a repeat covers the picture", () => {
    for (const cursor of [30_000, 35_500, 57_000]) for (const covered of [false, true]) {
      const r = room(span(30_000, 38_000));
      expect(triggerRoomSave(r, player({ cursor: () => cursor, shield: () => covered }))).toBe(true);
      expect(r.sent[0]).toMatchObject(span(30_000, 38_000));
    }
  });
  test("a chosen range that rolled off is never swapped for the last 6 seconds", async () => {
    const r = room(span(30_000, 38_000), source(buffer(33_000)));
    expect(currentSaveRange(r, player())).toBeUndefined();
    expect(await triggerRoomSave(r, player())).toBe(false);
    expect(r.sent).toEqual([]);
  });
  test("a press while Look-Back opens or seeks takes the place that was asked for", async () => {
    for (const mode of ["entering", "replay"] as const) {
      const r = room();
      expect(await triggerRoomSave(r, player({ mode: () => mode, shield: () => true }))).toBe(true);
      expect(r.sent).toMatchObject([span(44_300, 50_300)]);
    }
  });
  test("without a picture on the screen there is nothing to save", () => {
    const r = room();
    for (const over of [{ mode: () => "returning" as const }, { mode: () => "live" as const, shield: () => true }]) expect(triggerRoomSave(r, player(over))).toBe(false);
    // The last thing that played was a Look-Back, so nothing is known about the live moment.
    expect(triggerRoomSave(r, player({ mode: () => "live" as const }))).toBe(false);
    expect(r.sent).toEqual([]);
  });
  test("a retry repeats the frozen range and identity after the choice has changed", async () => {
    const calls: SaveRequest[] = [];
    const from = source(), frozen = chosenSaveRange(from, span(30_000, 38_000))!;
    const client = createSaveClient(async request => {
      calls.push(request);
      if (request.op === "describe") return { kind: "ready", default_duration_ms: 6000, max_duration_ms: 12000,
        max_concurrent: 2, active_saves: 0, library_ready: true };
      if (request.op === "status") return { kind: "not_found", operation_id: request.operation_id };
      throw new Error("lost");
    }, () => {}, () => undefined);
    await client.describe();
    const run = client.save(frozen);
    await client.save(chosenSaveRange(from, span(40_000, 42_000))!);
    await Bun.sleep(400);
    client.close(); await run;
    const saves = calls.filter((r): r is SaveIntent => r.op === "save");
    expect(saves).toHaveLength(2);
    expect(saves[1]).toEqual(saves[0]);
    expect(saves[0]).toMatchObject(span(30_000, 38_000));
  });
  test("controls stay on through the short cover of each repeat", () => {
    expect(canControlPublicStage("playing", { shield: () => true }, false)).toBe(false);
    expect(canControlPublicStage("playing", { shield: () => true, choosing: () => true }, false)).toBe(true);
    expect(canControlPublicStage("playing", { shield: () => true, choosing: () => true }, true)).toBe(false);
  });
});

function harness(changedBy?: (how: string) => void) {
  const log: string[] = [];
  const s = { mode: "live", frames: false, shield: false, paused: false, choosing: false, cursor: 58_000, bounds: buffer(), locked: false, known: true };
  let fire: (() => void) | undefined;
  const c = createSaveChooser({
    mode: () => s.mode as "live", paused: () => s.paused, frames: () => s.frames, bounds: () => s.bounds, cursor: () => s.cursor,
    shield: () => s.shield, choosing: () => s.choosing, delay: 45_000,
    // The screen checks after every change, so neither order may look like a return to Live.
    toggleFrames() { if (!s.frames) expect(c.open()).toBe(false); s.frames = !s.frames; log.push("frames"); },
    scrubTo(ms) { s.mode = "replay"; s.shield = true; s.cursor = ms; log.push(`seek ${ms}`); },
    returnLive() { s.mode = "live"; s.frames = s.choosing = false; log.push("live"); },
    passed() { s.mode = "live"; s.frames = s.choosing = false; log.push("passed"); },
    choose(hold) { s.choosing = true; log.push(`hold ${hold}`); },
    playPart(part, restart = true) { log.push(`play ${part.start_ms} ${part.end_ms} ${restart}`); },
  }, () => s.known ? { bounds: s.bounds, span: span(52_000, 58_000) } : undefined, () => s.locked, (_, cb) => { fire = cb; return () => { fire = undefined; }; }, undefined, changedBy);
  return { c, s, log, settle: () => fire?.(), present() { s.shield = false; c.sync(); } };
}

describe("choosing", () => {
  test("the strip follows the picture and changes nothing until an edge is touched", () => {
    const { c, s, log } = harness(); c.show();
    expect(c.span()).toBeUndefined(); expect(c.shown()).toEqual(span(52_000, 58_000)); expect(s.mode).toBe("live");
    c.close();
    expect(log).toEqual(["frames", "frames"]);
    s.mode = "replay"; s.frames = true; c.show(); c.sync();
    expect(c.span()).toBeUndefined(); expect(log).toEqual(["frames", "frames"]);
  });
  test("a key pressed before the range is known is kept, not lost", () => {
    const changes: string[] = [];
    const { c, s } = harness(how => changes.push(how)); s.known = false; c.show(); c.nudge(-1); c.nudge(-1);
    c.setPart("end"); c.nudge(-1); c.setPart("start");
    expect(c.span()).toBeUndefined();
    expect(changes).toEqual([]);
    s.known = true; c.sync(); expect(c.span()).toEqual(span(50_000, 57_000)); expect(c.part()).toBe("start");
    expect(changes).toEqual(["start", "start", "end"]);
  });
  test("letting go of a chosen range follows the picture again", () => {
    const { c, settle, log } = harness(); c.show(); c.nudge(-1); c.clear(); log.length = 0; settle();
    expect(c.open()).toBe(true); expect(c.span()).toBeUndefined(); expect(log).toEqual([]);
  });
  test("a drag holds off the return to Live, shows the frame at the handle, then plays the part", () => {
    const { c, log, present } = harness(); c.show(); log.length = 0;
    c.begin("end"); c.dragTo(55_200);
    expect(c.span()).toEqual(span(52_000, 55_000));
    expect(log).toEqual(["seek 57960", "hold true"]);
    // Only the newest position is worth fetching once the last seek has landed.
    c.dragTo(54_100); c.dragTo(56_100); present();
    expect(log.slice(2)).toEqual(["seek 55960", "hold true"]);
    present(); c.drop();
    expect(log.slice(4)).toEqual(["hold false", "play 52000 56000 true"]);
  });
  test("keys move the picked part and play it after a pause", () => {
    const { c, log, present, settle } = harness(); c.show(); c.setPart("start"); c.nudge(-1); present(); c.nudge(-1, 3);
    expect(c.span()).toEqual(span(48_000, 58_000));
    expect(log.some(l => l.startsWith("play"))).toBe(false);
    settle(); expect(log.at(-1)).toBe("play 48000 58000 true");
    c.toLimit(-1); expect(spanMs(c.span()!)).toBe(12_000); expect(c.longest()).toBe(true);
  });
  test("nothing moves while a Save is running, and a saved range is marked until it changes", () => {
    const { c, s } = harness(); c.show(); c.nudge(-1);
    s.locked = true; c.saveChanged("saving"); c.nudge(-1); expect(c.begin("end")).toBe(false);
    s.bounds = buffer(55_000, 61_000); c.sync();
    expect(c.span()).toEqual(span(51_000, 58_000));
    s.locked = false; s.bounds = buffer(); c.saveChanged("saved"); expect(c.saved()).toBe(true);
    c.nudge(1); expect(c.saved()).toBe(false);
  });
  test("rolling video warns, shortens the clip even mid-drag, then gives up when none is left", () => {
    const { c, s, log } = harness(); c.show(); c.begin("whole"); c.dragTo(40_000); c.sync();
    s.bounds = buffer(36_000, 60_000); c.sync();
    expect(c.leaving()).toBe(true); expect(c.shortened()).toBe(false);
    s.bounds = buffer(41_000, 65_000); c.sync();
    expect(c.span()).toEqual(span(43_000, 46_000)); expect(c.shortened()).toBe(true); expect(c.dragging()).toBe(true);
    s.bounds = buffer(45_000, 69_000); c.sync();
    expect(log.at(-1)).toBe("passed"); c.sync(); expect(c.open()).toBe(false);
  });
});
