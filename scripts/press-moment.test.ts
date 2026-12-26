import { expect, test } from "bun:test";
import { createRoot } from "solid-js";
import playback from "./fixtures/delay-lookback.json";
import golden from "./fixtures/delay-save.json";
import { createRoomSave, saveNews } from "../src/components/delay/SaveControl";
import { saveText } from "../src/lib/delaySave";
import { parseReply, type Reply, type Request } from "../src/types/delayLoop";
import type { SaveRequest } from "../src/types/save";

// A press of Save belongs to the picture that was on screen, even if the answer about the buffer comes when
// something else is on the screen, or never.
const bounds = parseReply(playback.replies[0]) as Extract<Reply, { kind: "replay_bounds" }>;
const opened = parseReply(playback.replies[1]) as Extract<Reply, { kind: "replay_window" }>;
const snapshot: Reply = { kind: "snapshot", mode: "stage", configured_delay_ms: 12000, target: bounds.target, node_ms: 1, edge_pts_ms: 34000, edge_arrival_ms: 1,
  completed_start_ms: 33000, consecutive_underruns: 0, buffer_sufficient: true, state: { kind: "ready", plan: { ...opened.plan!, planned_target_ms: 22000 } } };
const otherStream = structuredClone(opened);
otherStream.bounds.axis.fence.codec_epoch = otherStream.plan!.range.axis.fence.codec_epoch = "7";
const [, , , ready, saved] = golden.replies;
/** The six seconds that end with the live picture of `snapshot`. */
const live = [15000, 21000];

type Mode = "live" | "entering" | "replay" | "returning";
async function stage(check: (s: Awaited<ReturnType<typeof setup>>) => Promise<void>) {
  const s = await setup();
  try { await check(s); } finally { s.dispose(); }
}
async function setup() {
  const answers: ((r: Reply) => void)[] = [], clips: number[][] = [];
  let mode: Mode = "live", over = false, cursor = 0, window: Reply = opened;
  const { room, dispose } = createRoot(dispose => ({ dispose, room: createRoomSave({
    async step(r: Request) {
      if (r.op === "replay_bounds") return new Promise<Reply>(resolve => answers.push(resolve));
      return r.op === "query" ? snapshot : window;
    } }, () => true, async (r: SaveRequest) => {
    if (r.op !== "save") return ready;
    clips.push([r.start_ms, r.end_ms]);
    return { ...saved, operation_id: r.operation_id, requested_start_ms: r.start_ms, requested_end_ms: r.end_ms,
      actual_start_ms: r.start_ms, actual_end_ms: r.end_ms, duration_ms: r.end_ms - r.start_ms };
  }, () => over) }));
  await room.client.describe();
  await room.playbackPort.step({ op: "query", target: bounds.target });
  const player = { mode: () => mode, shield: () => mode !== "live" && mode !== "replay", cursor: () => cursor };
  return { room, dispose, answers, clips, settle: () => Bun.sleep(120), press: () => room.press(player), said: () => saveNews(room)?.text,
    stop() { over = true; },
    go(next: Mode, at = 0) { mode = next; cursor = at; },
    async lookBack(reply: Reply = opened) { window = reply; await room.playbackPort.step(playback.requests[1] as Request); } };
}

test("the answer comes after Look-Back has opened: the live moment is saved, once", () => stage(async s => {
  const press = s.press();
  s.go("entering", 12000); await s.settle();
  s.answers.forEach(answer => answer(bounds));
  expect(await press).toBe(true); await s.settle();
  await s.lookBack(); s.go("replay", 12000); await s.settle();
  expect(s.clips).toEqual([live]); expect(s.said()).toBe("Saved clip, 6s");
}));
test("the answer never comes, or is a refusal, but Look-Back brings what is missing", async () => {
  for (const refusal of [undefined, { kind: "rejected", reason: "stale_view" } as Reply]) await stage(async s => {
    const press = s.press();
    s.go("entering", 12000);
    if (refusal) s.answers.forEach(answer => answer(refusal));
    await s.lookBack(); s.go("replay", 12000);
    expect(await press).toBe(true); await s.settle();
    expect(s.clips).toEqual([live]);
  });
});
test("a part that was chosen while Look-Back had not opened yet is saved as it was", () => stage(async s => {
  const part = { start_ms: 13000, end_ms: 18000 };
  s.room.choose(part);
  const press = s.press();
  s.room.choose({ start_ms: 11000, end_ms: 18000 });
  s.go("entering", 11000); await s.lookBack(); s.go("replay", 11000);
  expect(await press).toBe(true); await s.settle();
  expect(s.clips).toEqual([[13000, 18000]]);
}));
test("both presses are kept, the live moment and the one that Look-Back opens at", () => stage(async s => {
  const first = s.press();
  s.go("entering", 19000); s.room.otherInput();
  const second = s.press();
  s.go("replay", 12000); await s.lookBack();
  expect(await Promise.all([first, second])).toEqual([true, true]); await s.settle();
  expect(s.clips).toEqual([live, [13000, 19000]]);
}));
test("no answer at all ends with a true message, and so does another stream", async () => {
  for (const reply of [undefined, otherStream]) await stage(async s => {
    const press = s.press();
    if (reply) { s.go("entering", 12000); await s.lookBack(reply); s.go("replay", 12000); }
    expect(await press).toBe(false); await s.settle();
    expect(s.clips).toEqual([]); expect(s.said()).toBe(saveText.refused.message);
  });
}, 10_000);
test("Live Delay stops while the answer is under way: nothing is saved, also not later", () => stage(async s => {
  const press = s.press();
  s.stop(); s.answers.forEach(answer => answer(bounds));
  expect(await press).toBe(false); await s.settle();
  expect(s.clips).toEqual([]); expect(s.said()).toBe(saveText.stopped.message);
}));
test("when one press was saved and another was not, both are said", () => stage(async s => {
  const first = s.press(); s.answers.splice(0).forEach(answer => answer(bounds)); await first; await s.settle();
  expect(s.said()).toBe("Saved clip, 6s");
  s.room.otherInput();
  expect(await s.press()).toBe(false);
  expect(s.said()).toBe("One clip is saved, but the other one was not. Press Save again.");
}));
