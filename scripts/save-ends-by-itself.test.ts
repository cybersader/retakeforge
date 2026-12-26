import { describe, expect, test } from "bun:test";
import golden from "./fixtures/delay-save.json";
import { createSaveClient, type SaveBasis, type SaveState } from "../src/lib/delaySave";
import type { SaveIntent, SaveRequest } from "../src/types/save";

// A press of Save must end without a person. The station here answers like save.rs: a status question first
// looks for the finished clip, a Save for a finished clip returns that clip, and only then can it be busy.
const { op: _, operation_id: __, nonce: ___, ...range } = golden.requests[1] as SaveIntent;
const [, , , ready, saved, , , expired, busy] = golden.replies;

function station(answer: (request: SaveIntent, ms: number) => "write" | "write, answer lost" | "busy" | "expired") {
  const began = Date.now(), clips = new Set<string>(), asked: SaveIntent[] = [], states: SaveState[] = [];
  let seed = 0;
  const done = (r: { operation_id: string }) => {
    const { start_ms, end_ms } = asked.find(a => a.operation_id === r.operation_id)!;
    return { ...saved, operation_id: r.operation_id, requested_start_ms: start_ms, requested_end_ms: end_ms,
      actual_start_ms: start_ms, actual_end_ms: end_ms, duration_ms: end_ms - start_ms };
  };
  const step = async (r: SaveRequest) => {
    if (r.op === "describe") return ready;
    if (r.op === "status") return clips.has(r.operation_id) ? { ...done(r), reused: true } : { kind: "not_found", operation_id: r.operation_id };
    asked.push(r);
    if (clips.has(r.operation_id)) return { ...done(r), reused: true };
    const how = answer(r, Date.now() - began);
    if (how === "busy") return busy;
    if (how === "expired") return expired;
    clips.add(r.operation_id);
    return how === "write" ? done(r) : new Promise<never>(() => {});
  };
  const client = createSaveClient(step, s => states.push(s), () => range as SaveBasis,
    () => (++seed).toString(16).padStart(32, "0"), 300);
  /** Press Save, press again on a later part while it runs, and wait for an end that nobody helped with. */
  async function press(limitMs = 7000) {
    void client.save(range);
    for (const at of [50, 1200]) setTimeout(() => {
      if (!ended()) void client.save({ ...range, start_ms: range.start_ms + at, end_ms: range.end_ms + at });
    }, at);
    const until = Date.now() + limitMs;
    while (!ended() && Date.now() < until) await Bun.sleep(20);
    return states.at(-1)!.kind;
  }
  const ended = () => ["saved", "failed"].includes(states.at(-1)!.kind);
  return { client, press, clips, asked, states };
}

describe("one press of Save ends by itself", () => {
  test("busy for 3 seconds and then free: the clip is saved, once", async () => {
    const s = station((_, ms) => ms < 3000 ? "busy" : "write");
    await s.client.describe();
    expect(await s.press()).toBe("saved");
    expect(s.clips.size).toBe(1);
    expect(s.asked.every(a => a.operation_id === s.asked[0].operation_id && a.start_ms === range.start_ms && a.end_ms === range.end_ms)).toBe(true);
    s.client.close();
  }, 15_000);
  test("busy until the video has rolled off: it says so, and the next press works", async () => {
    let gone = false;
    const s = station((_, ms) => { if (ms >= 2000) gone = true; return gone ? "expired" : "busy"; });
    await s.client.describe();
    expect(await s.press()).toBe("failed");
    expect(s.clips.size).toBe(0);
    s.client.close();
    const next = station(r => r.start_ms === range.start_ms ? "expired" : "write");
    await next.client.describe();
    await next.client.save(range);
    await next.client.save({ ...range, start_ms: range.start_ms + 500 });
    expect(next.states.at(-1)!.kind).toBe("saved");
    next.client.close();
  }, 15_000);
  test("the answer never arrives but the clip was written: it ends as saved, with one clip", async () => {
    const s = station(() => "write, answer lost");
    await s.client.describe();
    expect(await s.press()).toBe("saved");
    expect(s.clips.size).toBe(1);
    s.client.close();
  }, 15_000);
});
