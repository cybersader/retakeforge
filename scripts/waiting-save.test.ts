import { expect, test } from "bun:test";
import { createRoot } from "solid-js";
import golden from "./fixtures/delay-save.json";
import { createRoomSave, saveNews } from "../src/components/delay/SaveControl";
import { saveText, type TrackedSaveRange } from "../src/lib/delaySave";
import type { SaveIntent, SaveRequest } from "../src/types/save";

const { op: _, operation_id: __, nonce: ___, ...range } = golden.requests[1] as SaveIntent;
const [, , , ready, saved, , , expired] = golden.replies;
const at = (ms: number): TrackedSaveRange => ({ ...range, start_ms: range.start_ms + ms, end_ms: range.end_ms + ms });

/** The room with a disk that finishes each clip only when told to. */
async function slowDisk() {
  const open: ((ok: boolean) => void)[] = [], asked: number[] = [];
  let over = false;
  const { room, dispose } = createRoot(dispose => ({ dispose, room: createRoomSave({ step: async () => { throw new Error("no playback"); } }, () => false,
    (r: SaveRequest) => {
      if (r.op !== "save") return Promise.resolve(ready);
      asked.push(r.start_ms - range.start_ms);
      return new Promise(resolve => open.push(ok => resolve(ok ? { ...saved, operation_id: r.operation_id, requested_start_ms: r.start_ms, requested_end_ms: r.end_ms,
        actual_start_ms: r.start_ms, actual_end_ms: r.end_ms, duration_ms: r.end_ms - r.start_ms } : expired)));
    }, () => over) }));
  await room.client.describe();
  const settle = () => Bun.sleep(20);
  return { room, dispose, asked, settle, stop() { over = true; }, finish: async (ok = true) => { open.shift()!(ok); await settle(); } };
}

async function run(check: (s: Awaited<ReturnType<typeof slowDisk>>) => Promise<void>) {
  const s = await slowDisk();
  try { await check(s); } finally { s.dispose(); }
}
const said = (s: { room: Parameters<typeof saveNews>[0] }) => saveNews(s.room)?.text;

test("a Save of another moment waits, starts at once after the first, and never looks finished too early", () => run(async s => {
  void s.room.client.save(at(0)); await s.settle();
  void s.room.client.save(at(-3000)); await s.settle();
  expect(s.asked).toEqual([0]); expect(said(s)).toBe("Saving 2 clips...");
  await s.finish();
  expect(s.asked).toEqual([0, -3000]); expect(said(s)).toBe("One clip is saved. The next one is still being saved.");
  await s.finish();
  expect(said(s)).toBe("Saved clip, 6s");
  void s.room.client.save(at(-3000)); await s.settle();
  expect(s.asked).toHaveLength(3); expect(said(s)).toBe("Saving clip..."); // Nothing is remembered once everything is done.
}));
test("the same part twice stays one clip", () => run(async s => {
  void s.room.client.save(at(0)); await s.settle();
  void s.room.client.save(at(0)); await s.settle();
  expect(said(s)).toBe("Saving clip...");
  await s.finish();
  expect(s.asked).toEqual([0]); expect(said(s)).toBe("Saved clip, 6s");
}));
test("one press too many is said out loud, but not after everything is done", () => run(async s => {
  void s.room.client.save(at(0)); await s.settle();
  void s.room.client.save(at(1000)); void s.room.client.save(at(2000)); await s.settle();
  expect(said(s)).toBe(saveText.waiting.message);
  await s.finish();
  expect(said(s)).toBe("One press was not saved. The next clip is still being saved.");
  await s.finish();
  expect(s.asked).toEqual([0, 1000]); expect(said(s)).toBe("Saved clip, 6s. One press was not saved.");
}));
test("a third press gets the place that the first clip has left", () => run(async s => {
  void s.room.client.save(at(0)); await s.settle(); void s.room.client.save(at(1000));
  await s.finish(); void s.room.client.save(at(2000)); await s.settle();
  expect(s.room.missed()).toBeUndefined();
  await s.finish(); await s.finish();
  expect(s.asked).toEqual([0, 1000, 2000]); expect(said(s)).toBe("Saved clip, 6s");
}));
test("a refused clip is still told after the next one is saved, and the other way round", () => run(async s => {
  void s.room.client.save(at(0)); await s.settle(); void s.room.client.save(at(1000));
  await s.finish(false);
  expect(s.asked).toEqual([0, 1000]); expect(said(s)).toBe("One clip was not saved. The next one is still being saved.");
  await s.finish();
  expect(said(s)).toBe("Saved clip, 6s. One clip was not saved.");
  void s.room.client.save(at(2000)); await s.settle(); void s.room.client.save(at(3000));
  await s.finish(); await s.finish(false);
  expect(said(s)).toBe("One clip is saved, but the next one was not saved.");
}));
test("Live Delay stops: what is saved and what is not are both said", () => run(async s => {
  void s.room.client.save(at(0)); await s.settle(); void s.room.client.save(at(1000));
  s.stop(); await s.finish();
  expect(s.asked).toEqual([0]);
  expect(said(s)).toBe("One clip is saved, but the next one was not saved. Live Delay stopped.");
}));
