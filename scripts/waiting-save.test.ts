import { expect, test } from "bun:test";
import { createRoot } from "solid-js";
import golden from "./fixtures/delay-save.json";
import { createRoomSave } from "../src/components/delay/SaveControl";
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
    }, () => over, 5) }));
  await room.client.describe();
  const settle = () => Bun.sleep(20);
  return { room, dispose, asked, settle, stop() { over = true; }, finish: async (ok = true) => { open.shift()!(ok); await settle(); } };
}

test("a Save of another moment waits for the one that is being written, exactly as it was when pressed", async () => {
  const s = await slowDisk();
  try {
    void s.room.client.save(at(0)); await s.settle();
    void s.room.client.save(at(-3000)); await s.settle();
    expect(s.asked).toEqual([0]);
    await s.finish();
    expect(s.asked).toEqual([0, -3000]);
    await s.finish();
    expect(s.room.state()).toMatchObject({ kind: "saved" });
    void s.room.client.save(at(-3000)); await s.settle();
    expect(s.asked).toHaveLength(3); // Nothing is remembered once everything is done.
  } finally { s.dispose(); }
});
test("the same part twice stays one clip, and one press too many is said out loud", async () => {
  const s = await slowDisk();
  try {
    void s.room.client.save(at(0)); await s.settle();
    void s.room.client.save(at(0)); await s.settle();
    expect(s.room.missed()).toBeUndefined();
    void s.room.client.save(at(1000)); void s.room.client.save(at(2000)); await s.settle();
    expect(s.room.missed()).toEqual(saveText.waiting);
    await s.finish(); await s.finish();
    expect(s.asked).toEqual([0, 1000]);
  } finally { s.dispose(); }
});
test("the waiting Save is still made after the first one was refused", async () => {
  const s = await slowDisk();
  try {
    void s.room.client.save(at(0)); await s.settle(); void s.room.client.save(at(1000));
    await s.finish(false);
    expect(s.asked).toEqual([0, 1000]);
    await s.finish();
    expect(s.room.state().kind).toBe("saved");
  } finally { s.dispose(); }
});
test("the waiting Save says so when Live Delay has stopped", async () => {
  const s = await slowDisk();
  try {
    void s.room.client.save(at(0)); await s.settle(); void s.room.client.save(at(1000));
    s.stop(); await s.finish();
    expect(s.asked).toEqual([0]);
    expect(s.room.missed()).toEqual(saveText.stopped);
  } finally { s.dispose(); }
});
