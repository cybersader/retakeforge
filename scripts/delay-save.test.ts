import { describe, expect, spyOn, test } from "bun:test";
import { createRoot } from "solid-js";
import { createHash } from "node:crypto";
import golden from "./fixtures/delay-save.json";
import playback from "./fixtures/delay-lookback.json";
import { libraryProblemMessage, saveOffLabel } from "../src/lib/clipLibrary";
import { libraryReasons, parseSaveReply, parseSaveRequest, type SaveIntent, type SaveRequest } from "../src/types/save";
import { parseReply, type Reply, type Request } from "../src/types/delayLoop";
import type { RemoteSaveAction } from "../src/types/remote";
import { canonicalSaveOperationId } from "../src/lib/sha256";
import { askingTime, createSaveClient, keepAskingFrozenIntent, observeSaveSource, operationId, saveRange, saveText, type SaveBasis, type SaveSource, type SaveState } from "../src/lib/delaySave";
import { createRoomSave, receiptMessage, saveLabel } from "../src/components/delay/SaveControl";

const [describeRequest, intent, status] = golden.requests as SaveRequest[];
const { op, nonce, operation_id, ...range } = intent as SaveIntent;
const [disabled, , , ready, saved, progress, missing, expired, busy] = golden.replies;
const [replySaved, replyProgress, replyMissing] = [saved, progress, missing];
const settle = () => new Promise<void>(resolve => setImmediate(resolve));

describe("save_step v1 wire", () => {
  test("canonical UTF-8 golden hash includes the final newline and no plan metadata", async () => {
    const text = ["retakeforge.save.v1", nonce, range.station_id, range.session_id, range.source_id, "16000", "22000", ""].join("\n");
    expect(createHash("sha256").update(text).digest("hex")).toBe(operation_id);
    expect(await operationId({ ...range, nonce })).toBe(operation_id);
    for (const changed of [{ nonce: "f".repeat(32) }, { session_id: "b".repeat(32) }, { source_id: "c".repeat(32) },
      { start_ms: 16001 }, { end_ms: 21999 }]) {
      expect(await operationId({ ...range, nonce, ...changed })).not.toBe(operation_id);
    }
  });
  test("all variants require every own key, no arrays or extensions", () => {
    for (const [parse, values] of [[parseSaveRequest, golden.requests], [parseSaveReply, golden.replies]] as const) {
      for (const value of values) {
        expect(parse(value)).toEqual(value);
        for (const k of Object.keys(value)) {
          const omitted = Object.fromEntries(Object.entries(value).filter(([key]) => key !== k));
          expect(() => parse(omitted)).toThrow();
        }
        for (const bad of [null, Object.values(value), { ...value, extra: true }]) expect(() => parse(bad)).toThrow();
      }
    }
  });
  test("requests reject unsafe ranges, altered identities, noncanonical counters and unknown modes", () => {
    for (const change of [{ start_ms: -1 }, { start_ms: 16000.5 }, { end_ms: 16000 }, { end_ms: 28001 },
      { end_ms: Number.MAX_SAFE_INTEGER + 1 }, { source_mode: "stage" }, { station_id: "other" }, { nonce: "A".repeat(32) },
      { session_id: "a".repeat(31) }, { source_id: 1 }, { plan_id: "9007199254740993" }, { operation_id: "a".repeat(63) },
      ...[0, "-1", "01", "18446744073709551616"].map(revision => ({ revision }))]) {
      expect(() => parseSaveRequest({ ...intent, ...change })).toThrow();
    }
    expect(parseSaveRequest({ ...intent, source_mode: "look_back", revision: "18446744073709551615" }).op).toBe("save");
    expect(() => parseSaveRequest({ ...status, operation_id: operation_id.toUpperCase() })).toThrow();
  });
  test("only nonzero playback identities and inclusive 1 to 12 second requests are valid", () => {
    for (const key of ["session_id", "source_id", "plan_id"]) {
      expect(() => parseSaveRequest({ ...intent, [key]: "0".repeat(32) })).toThrow();
    }
    for (const duration of [1, 999, 12001]) {
      expect(() => parseSaveRequest({ ...intent, end_ms: range.start_ms + duration })).toThrow();
    }
    for (const duration of [1000, 12000]) {
      expect(parseSaveRequest({ ...intent, end_ms: range.start_ms + duration }).op).toBe("save");
    }
  });
  test("retained bytes and actual duration must cover the entire requested clip", () => {
    for (const change of [{ bytes: "0" }, { actual_start_ms: 16001, duration_ms: 5999 },
      { actual_end_ms: 21999, duration_ms: 6019 }, { duration_ms: 6019 }]) {
      expect(() => parseSaveReply({ ...saved, ...change })).toThrow();
    }
    expect(parseSaveReply({ ...saved, actual_end_ms: 22001, duration_ms: 6021, bytes: "1" }).kind).toBe("saved");
  });
  test("receipts require honest wire types, explicit nullable bounds and valid audio origin", () => {
    for (const bad of [{ ...disabled, reason: "unknown" }, { ...ready, library_ready: 1 }, { ...ready, default_duration_ms: 5000 },
      { ...ready, max_duration_ms: 9000 }, { ...ready, max_concurrent: 1 }, { ...ready, active_saves: -1 },
      { ...ready, saved_count: Number.MAX_SAFE_INTEGER + 1 }, { ...saved, take_id: "!".repeat(32) },
      { ...saved, object_sha256: "F".repeat(64) }, { ...saved, audio_origin: "none" }, { ...saved, reused: "true" },
      { ...saved, duration_ms: 0 }, { ...saved, actual_end_ms: null }, { ...busy, code: "failed" },
      { ...busy, earliest_ms: undefined }, { ...busy, wall_ms: "0" }, { ...busy, message: false },
      ...[0, " 1", "1.0", "012", "18446744073709551616"].map(bytes => ({ ...saved, bytes }))]) {
      expect(() => parseSaveReply(bad)).toThrow();
    }
    for (const code of ["not_ready", "invalid_range", "stale_session", "storage_error", "audio_unsupported", "timing_unsupported"]) {
      expect(parseSaveReply({ ...busy, code }).kind).toBe("rejected");
    }
  });
});

const replay = parseReply(playback.replies[1]) as Extract<Reply, { kind: "replay_window" }>;
const peek = parseReply(playback.replies[0]) as Extract<Reply, { kind: "replay_bounds" }>;
const live: SaveSource = { mode: "live_delay", target: peek.target, bounds: peek.bounds,
  plan: { ...replay.plan!, planned_target_ms: 22000 } };
const snapshot: Reply = { kind: "snapshot", mode: "stage", configured_delay_ms: 12000, target: peek.target,
  node_ms: 1, edge_pts_ms: 34000, edge_arrival_ms: 1, completed_start_ms: 33000, consecutive_underruns: 0,
  buffer_sufficient: true, state: { kind: "ready", plan: live.plan } };
const query: Request = { op: "query", target: peek.target };

describe("the room uses existing delay_step ownership, never a new reader", () => {
  test("Live Delay uses its plan and both-track boundary, not a stale replay cursor or the capture edge", () => {
    const span = saveRange(live, 1)!;
    expect(span).toEqual({ ...range, revision: peek.target.revision, start_ms: 15000, end_ms: 21000,
      continuity: `${range.station_id}:${range.session_id}:${range.source_id}:0:9007199254740993:18446744073709551615` });
    expect(saveLabel(span)).toBe("Save 6s");
    expect(saveRange({ ...live, plan: { ...live.plan, planned_target_ms: 19750 } }, 0)?.end_ms).toBe(19750);
  });
  test("Look-Back offers exactly the available history at the presented cursor, never under one second", () => {
    const source = { ...live, mode: "look_back" as const, target: replay.target };
    expect(saveRange(source, 10999)).toBeUndefined();
    expect(saveLabel(saveRange(source, 11000)!)).toBe("Save 1s");
    const short = saveRange(source, 12213)!;
    expect(short).toMatchObject({ source_mode: "look_back", start_ms: 10000, end_ms: 12213, revision: "2" });
    expect(saveLabel(short)).toBe("Save 2.2s");
    expect(saveRange(source, 25000)?.end_ms).toBe(21000);
    expect(saveRange(source, 18000)?.start_ms).toBe(12000);
  });
  test("stale reader, session and source evidence cannot produce a range", () => {
    const axis = live.bounds.axis;
    for (const target of [{ ...live.target, reader: null }, { ...live.target, session_id: "9".repeat(32) }]) {
      expect(saveRange({ ...live, target }, 0)).toBeUndefined();
    }
    for (const change of [{ source_id: "f".repeat(32) }, { publisher_epoch: "1" }, { ring_generation: "99" }]) {
      const bounds = { ...live.bounds, axis: { ...axis, fence: { ...axis.fence, ...change } } };
      expect(saveRange({ ...live, bounds }, 0)).toBeUndefined();
    }
  });
  test("a stalled metadata peek cannot stall playback or overwrite newer Look-Back evidence", async () => {
    const calls: Request[] = [];
    let resolve!: (r: Reply) => void, source: SaveSource | undefined, watching = false;
    const port = observeSaveSource({ async step(request) {
      calls.push(request);
      if (request.op === "replay_bounds") return new Promise<Reply>(r => resolve = r);
      return request.op === "query" ? snapshot : replay;
    } }, () => watching, s => source = s);
    expect(await port.step(query)).toBe(snapshot);
    expect(calls).toEqual([query]);
    watching = true;
    expect(await port.step(query)).toBe(snapshot);
    expect(calls.at(-1)).toEqual({ op: "replay_bounds", target: peek.target });
    expect(await port.step(playback.requests[1] as Request)).toBe(replay);
    expect(source?.mode).toBe("look_back");
    resolve(peek); await settle();
    expect(source?.mode).toBe("look_back");
    expect(calls).toHaveLength(4);
  });
  test("a hung bounds peek releases its slot and its late result cannot clear a newer Save", async () => {
    let resolve!: (r: Reply) => void, source: SaveSource | undefined, peeks = 0;
    const port = observeSaveSource({ async step(r) {
      if (r.op === "query") return snapshot;
      if (++peeks === 1) return new Promise<Reply>(r => resolve = r);
      return peek;
    } }, () => true, s => source = s, undefined, 10);
    await port.step(query); await port.step(query);
    expect(peeks).toBe(1);
    await Bun.sleep(25);
    await port.step(query); await settle();
    expect(peeks).toBe(2); expect(source).toEqual(live);
    resolve({ ...peek, target: replay.target }); await settle();
    expect(source).toEqual(live);
  });
  test("the tucked dock tracks current playback without polling bounds or restoring a stopped plan", async () => {
    let active: SaveBasis | undefined;
    const calls: Request[] = [];
    const port = observeSaveSource({ async step(r) {
      calls.push(r);
      if (r.op === "stop") return { kind: "stopped", target: { ...peek.target, reader: null } };
      return r.op === "query" ? snapshot : replay;
    } }, () => false, s => expect(s).toBeUndefined(), next => active = next);
    await port.step(query);
    expect(active).toMatchObject({ source_mode: "live_delay", source_id: range.source_id, revision: peek.target.revision });
    await port.step(playback.requests[1] as Request);
    expect(active).toMatchObject({ source_mode: "look_back", revision: replay.target.revision, plan_id: range.plan_id });
    await port.step({ op: "stop", target: replay.target });
    expect(active).toBeUndefined(); expect(calls).toHaveLength(3);
  });
  test("a delayed query from the previous camera cannot replace the new retry basis", async () => {
    let resolve!: (r: Reply) => void, active: SaveBasis | undefined;
    const old = new Promise<Reply>(r => resolve = r);
    const axis = live.plan.range.axis, source_id = "d".repeat(32);
    const plan = { ...live.plan, range: { ...live.plan.range, axis: { ...axis, fence: { ...axis.fence, source_id } } } };
    const switched: Reply = { ...snapshot, state: { kind: "ready", plan } };
    const port = observeSaveSource({ async step(r) { return r.op === "query" ? old : switched; } },
      () => false, () => {}, next => active = next);
    const pending = port.step(query);
    await port.step({ op: "start", target: peek.target, mode: "stage", delay_ms: 12000 });
    resolve(snapshot); await pending;
    expect(active?.source_id).toBe(source_id);
  });
  test("Live Delay peek must match the target; no plan or unavailable history suppresses Save", async () => {
    let response: Reply = peek, source: SaveSource | undefined;
    const port = observeSaveSource({ async step(r) { return r.op === "query" ? snapshot : response; } },
      () => true, s => source = s);
    await port.step(query); await settle();
    expect(source).toEqual(live);
    response = { ...peek, target: replay.target };
    await port.step(query); await settle();
    expect(source).toBeUndefined();
    response = { ...replay, plan: null };
    await port.step(playback.requests[1] as Request);
    expect(source).toBeUndefined();
  });
  test("routine same-reader polls do not discard an in-flight slow replay_bounds peek", async () => {
    let resolveBounds!: (v: Reply) => void;
    let boundsCalls = 0;
    const sources: (SaveSource | undefined)[] = [];
    const port = observeSaveSource({
      async step(r) {
        if (r.op === "replay_bounds") {
          boundsCalls++;
          return new Promise<Reply>(res => resolveBounds = res);
        }
        return snapshot;
      },
    }, () => true, s => sources.push(s), () => {}, 200);
    await port.step(query);
    await port.step(query);
    await port.step(query);
    expect(boundsCalls).toBe(1);
    resolveBounds(peek);
    await settle();
    expect(sources.at(-1)).toEqual(live);
  });
});

function harness(responses: unknown[], timeout = 1000, timing: { limitMs?: number; quietMs?: number; pause?: (turn: number) => number; session?: () => number | undefined } = {}) {
  const calls: SaveRequest[] = [], states: SaveState[] = [];
  let active: SaveBasis | undefined = range;
  const client = createSaveClient(async r => {
    calls.push(r);
    const response = responses.shift();
    if (response instanceof Error) throw response;
    return typeof response === "function" ? response() : response;
  }, s => states.push(s), () => active, () => nonce, timeout, 10, { quietMs: 0, pause: () => 1, ...timing });
  return { client, calls, states, last: () => states.at(-1), play(next?: SaveBasis) { active = next; } };
}
const failure = new Error("lost IPC");
const storageError = { ...busy, code: "storage_error", message: "/private/path" };
const staleSession = { ...busy, code: "stale_session", message: "stale" };
const { source_id } = range;
const continuity = `${range.station_id}:${range.session_id}:${range.source_id}`;
const retrying = (text: { message: string; hint: string }) => ({ kind: "retry", source_id, continuity, ...text });
const failed = (text: { message: string; hint: string }) => ({ kind: "failed", source_id, continuity, ...text });
const savedState = { kind: "saved", source_id, continuity, duration_ms: 6020 };
const saves = (calls: SaveRequest[]) => calls.filter((r): r is SaveIntent => r.op === "save");

describe("explicit Save and durable receipt", () => {
  test("disabled, unreachable, malformed and unready libraries add no controls and cannot save", async () => {
    for (const reply of [disabled, failure, { ...ready, library_ready: false }, { ...ready, extra: 1 }, saved]) {
      const { client, states, calls } = harness([reply]);
      await client.describe(); await client.save(range); await client.retry();
      expect(states).toEqual([]); expect(calls).toEqual([describeRequest]);
      client.close();
    }
  });
  test("a library that cannot be used says why, stays off and is not asked again", async () => {
    for (const reason of libraryReasons.filter(r => r !== "not_pilot")) {
      const { client, calls, last } = harness([{ kind: "disabled", reason }]);
      await client.describe(); await client.save(range); await client.retry();
      expect(last()).toEqual({ kind: "hidden", problem: reason });
      expect(calls).toEqual([describeRequest]);
      expect(saveOffLabel[reason].length).toBeGreaterThan(0);
      expect(libraryProblemMessage[reason].length).toBeGreaterThan(0);
      client.close();
    }
    expect(golden.replies.filter(r => r.kind === "disabled").map(r => r.reason)).toEqual([...libraryReasons]);
    expect(JSON.stringify([saveOffLabel, libraryProblemMessage])).not.toContain("only on Linux");
    expect(libraryProblemMessage.library_synced).toContain("stays on this computer");
  });
  test("only an initializing library schedules another describe and teardown cancels it", async () => {
    const starting = { ...ready, library_ready: false };
    const { client, calls, last } = harness([starting, starting, ready, saved]);
    await client.describe(); await client.save(range);
    expect(last()).toBeUndefined();
    await Bun.sleep(50);
    expect(last()).toEqual({ kind: "idle" });
    await client.save(range);
    expect(calls).toEqual([describeRequest, describeRequest, describeRequest, intent]);
    const other = harness([starting, ready]);
    await other.client.describe(); other.client.close(); await Bun.sleep(25);
    expect(other.calls).toEqual([describeRequest]);
  });
  test("a tap freezes the payload before hashing and duplicate clicks cannot start a second save", async () => {
    for (const audio_origin of ["real_paired", "synthetic_silence"]) {
      const { client, calls, states, last } = harness([ready, { ...saved, audio_origin }]);
      await client.describe();
      const moving = { ...range };
      const first = client.save(moving);
      moving.end_ms++; moving.start_ms++;
      expect(last()).toEqual({ kind: "saving", source_id, continuity });
      await client.save(moving); await first;
      expect(calls).toEqual([describeRequest, intent]);
      expect(Object.isFrozen(calls[1])).toBe(true);
      expect(states).toEqual([{ kind: "idle" }, { kind: "saving", source_id, continuity }, { kind: "saved", source_id, continuity, duration_ms: 6020 }]);
      client.dismiss(); await client.retry();
      expect(last()).toEqual({ kind: "idle" }); expect(calls).toHaveLength(2);
    }
  });
  test("a lost answer is asked about, and only a matching not_found sends the exact Save again", async () => {
    const { client, calls, states, last } = harness([ready, failure, missing, saved]);
    await client.describe();
    const run = client.save(range);
    await client.save({ ...range, session_id: "f".repeat(32), end_ms: 24000 });
    await run;
    expect(calls).toEqual([describeRequest, intent, status, intent]);
    expect(states).toContainEqual(retrying(saveText.checking));
    expect(Object.isFrozen(calls[3])).toBe(true); expect(last()).toEqual(savedState);
  });
  test("each new try samples the matching reader after status and refreshes only its three plan fields", async () => {
    for (const initial of [failure, busy, storageError, staleSession, { ...busy, code: "not_ready" }]) {
      const update = { revision: "4", plan_id: "b".repeat(32), source_mode: "look_back" as const };
      const moving = { ...range, ...update, start_ms: 30000, end_ms: 36000, nonce: "d".repeat(32), operation_id: "e".repeat(64) };
      const h = harness([ready, initial, () => { h.play(moving); return missing; }, saved]);
      await h.client.describe(); await h.client.save(range);
      expect(h.calls).toEqual([describeRequest, intent, status, { ...intent, ...update }]);
      expect(Object.isFrozen(h.calls[3])).toBe(true);
      expect(h.last()).toEqual(savedState);
    }
  });
  test("missing status on another session, source or replacement publisher never renews onto the new feed", async () => {
    const replacedPublisher = `${range.station_id}:${range.session_id}:${range.source_id}:1:2:1`;
    for (const change of [{ session_id: "a".repeat(32) }, { source_id: "b".repeat(32) }, { continuity: replacedPublisher, plan_id: "c".repeat(32), revision: "9" }]) {
      const h = harness([ready, storageError, () => { h.play({ ...range, ...change }); return missing; }, staleSession]);
      await h.client.describe(); await h.client.save(range);
      expect(h.last()).toEqual(failed(saveText.otherCamera));
      // Resends ONLY the exact original frozen intent for manifest-only recovery, never renewed plan_id!
      expect(h.calls).toEqual([describeRequest, intent, status, intent]);
    }
  });
  test("a Save whose manifest was written is finished even after playback stops", async () => {
    const h = harness([ready, storageError, () => { h.play(); return missing; }, { ...saved, reused: true }]);
    await h.client.describe(); await h.client.save(range);
    const next = `${range.station_id}:${range.session_id}:${range.source_id}:1:2:1`;
    expect(receiptMessage(retrying(saveText.checking) as SaveState, next)).toBe("Still checking the previous clip");
    expect(receiptMessage(h.last()!, next)).toBe("Saved previous clip");
    expect(receiptMessage(h.last()!, continuity)).toBe("Saved clip, 6s");
    expect(h.calls).toEqual([describeRequest, intent, status, intent]);
  });
  test("an answer that never arrives ends as saved, with one clip and without a second Save", async () => {
    let resolve!: (value: unknown) => void;
    const hung = new Promise(r => resolve = r);
    const { client, calls, states, last } = harness([ready, hung, progress, { ...saved, reused: true }], 10);
    await client.describe();
    const run = client.save(range);
    await client.save({ ...range, end_ms: 23000 });
    await run;
    expect(states.map(s => s.kind)).toEqual(["idle", "saving", "retry", "saved"]);
    expect(last()).toEqual(savedState);
    expect(calls).toEqual([describeRequest, intent, status, status]);
    resolve(saved); await settle(); expect(states).toHaveLength(4);
  });
  test("in-progress, malformed or unrelated receipts never confirm or trigger a blind resend", async () => {
    for (const reply of [progress, failure, { ...missing, operation_id: "b".repeat(64) }, { ...saved, extra: 1 },
      { ...saved, operation_id: "c".repeat(64) }, { ...saved, requested_start_ms: 16001 }, { ...saved, requested_end_ms: 22001 }]) {
      const { client, calls, states } = harness([ready, progress, reply, { ...saved, reused: true }]);
      await client.describe(); await client.save(range);
      expect(states.slice(2)).toEqual([retrying(saveText.checking), savedState] as SaveState[]);
      expect(calls).toEqual([describeRequest, intent, status, status]);
    }
  });
  test("busy and then free saves the clip that was asked for, once, whatever is pressed meanwhile", async () => {
    // The real pauses, against a station that is busy for 3 seconds.
    const began = Date.now(), calls: SaveIntent[] = [], states: SaveState[] = [];
    let written = 0;
    const client = createSaveClient(async r => {
      if (r.op === "describe") return ready;
      if (r.op === "status") return written ? { ...saved, reused: true } : missing;
      calls.push(r);
      if (Date.now() - began < 3000) return busy;
      written++; return saved;
    }, s => states.push(s), () => range, () => nonce);
    await client.describe();
    const run = client.save(range);
    for (const at of [100, 1200, 2500]) setTimeout(() => void client.save({ ...range, start_ms: 17000, end_ms: 23000 }), at);
    await run;
    expect(states.map(s => s.kind)).toEqual(["idle", "saving", "retry", "saved"]);
    expect(states[2]).toEqual(retrying(saveText.busy) as SaveState);
    expect(written).toBe(1);
    expect(new Set(calls.map(c => `${c.operation_id} ${c.source_id} ${c.start_ms} ${c.end_ms}`)).size).toBe(1);
    expect(calls.length).toBeLessThan(8);
    expect(Date.now() - began).toBeLessThan(8000);
  }, 10_000);
  test("busy until the video has rolled off says that nothing was saved, and the next press works", async () => {
    const next = { ...saved, requested_start_ms: 16000 };
    const { client, calls, last } = harness([ready, busy, missing, busy, busy, missing, expired, next]);
    await client.describe(); await client.save(range);
    expect(last()).toEqual(failed(saveText.gone));
    expect(new Set(saves(calls).map(c => c.operation_id))).toEqual(new Set([operation_id]));
    const before = calls.length;
    await client.save(range);
    expect(calls).toHaveLength(before + 1); expect(last()).toEqual(savedState);
  });
  test("asking always ends. Without proof it says so, and the next press works", async () => {
    for (const [answer, text] of [[busy, saveText.gone], [failure, saveText.unconfirmed], [progress, saveText.unconfirmed]] as const) {
      let asked = 0, free = false;
      const states: SaveState[] = [];
      const client = createSaveClient(async r => {
        if (r.op === "describe") return ready;
        if (free) return saved;
        asked++;
        if (answer === failure) throw failure;
        return r.op === "status" && answer === busy ? missing : answer;
      }, s => states.push(s), () => range, () => nonce, 1000, 10, { limitMs: 40, quietMs: 0, pause: () => 10 });
      await client.describe(); await client.save(range);
      expect(states.at(-1)).toEqual(failed(text) as SaveState);
      const stopped = asked; await Bun.sleep(40); expect(asked).toBe(stopped);
      free = true; await client.save(range);
      expect(states.at(-1)).toEqual(savedState as SaveState);
    }
  });
  test("a computer that slept during a question asks once more before it gives up", async () => {
    let slept = 0;
    const clocks = [spyOn(Date, "now"), spyOn(performance, "now")];
    const start = process.hrtime.bigint();
    clocks.forEach(c => c.mockImplementation(() => 1e6 + Number(process.hrtime.bigint() - start) / 1e6 + slept));
    try {
      const night = (reply: unknown) => () => { slept += 28_800_000; if (reply instanceof Error) throw reply; return reply; };
      for (const first of [busy, failure]) {
        const { client, last } = harness([ready, night(first), missing, saved]);
        await client.describe(); await client.save(range);
        expect(last()).toEqual(savedState);
      }
      // It is only once. A station that is still busy after that ends the Save.
      const { client, calls, last } = harness([ready, night(busy), missing, busy, missing, saved]);
      await client.describe(); await client.save(range);
      expect(last()).toEqual(failed(saveText.gone)); expect(saves(calls)).toHaveLength(2);
    } finally { clocks.forEach(c => c.mockRestore()); }
  });
  test("Save is never held much longer than 75 seconds and one question", () => {
    let now = 1000;
    const clock = spyOn(performance, "now").mockImplementation(() => now);
    try {
      const time = askingTime(75_000, 15_000);
      time.next(); expect(time.left()).toBe(15_000); expect(time.last()).toBe(false);
      now += 74_900; time.next(); expect(time.left()).toBe(1000); expect(time.last()).toBe(false);
      now += 1000; time.next(); expect(time.last()).toBe(true);
      now += 5000; expect(time.left()).toBe(10_000); // Both halves of the last question share its time.
    } finally { clock.mockRestore(); }
  });
  test("Live Delay stopped: a busy Save ends soon, and one that may be on the disk is still looked up", async () => {
    const stopped = async (replies: unknown[]) => {
      const h = harness(replies, 1000, { session: () => h.calls.length > 1 ? 2 : 1 });
      await h.client.describe(); h.play(); await h.client.save(range);
      return h;
    };
    const none = await stopped([ready, busy]);
    expect(none.last()).toEqual(failed(saveText.stopped)); expect(none.calls).toHaveLength(2);
    const written = await stopped([ready, storageError, missing, busy, missing, { ...saved, reused: true }]);
    expect(written.last()).toEqual(savedState);
    const refused = await stopped([ready, storageError, missing, staleSession]);
    expect(refused.last()).toEqual(failed(saveText.stopped));
  });
  test("a part that is too large and media that cannot be copied are refused at once", async () => {
    for (const [code, text] of [["invalid_range", saveText.tooLarge], ["audio_unsupported", saveText.refused],
      ["timing_unsupported", saveText.refused]] as const) {
      const { client, calls, last } = harness([ready, { ...busy, code }]);
      await client.describe(); await client.save(range);
      expect(last()).toEqual(failed(text)); expect(calls).toHaveLength(2);
    }
  });
  test("a busy first question about the library does not leave Save switched off", async () => {
    const { client, last } = harness([busy, ready]);
    await client.describe(); await Bun.sleep(30);
    expect(last()).toEqual({ kind: "idle" });
    client.close();
  });
  test("every new text is a plain sentence", () => {
    for (const { message, hint } of Object.values(saveText)) {
      expect(`${message} ${hint}`).not.toMatch(/[\u2014\u00b7\u2022!]|operation|retry|manifest|buffer|busy saving/i);
      expect(hint).toMatch(/^[A-Z].*\.$/);
    }
  });
  test("the room, not the playing-only overlay, mounts the receipt above stopped playback", async () => {
    const stage = await Bun.file(new URL("../src/components/delay/DelayStage.tsx", import.meta.url)).text();
    const overlay = await Bun.file(new URL("../src/components/delay/LookBackOverlay.tsx", import.meta.url)).text();
    expect(stage).toMatch(/<\/Show>\s*<SaveReceipt room=\{room\} \/>\s*<\/main>/);
    expect(overlay).not.toContain("SaveReceipt");
  });
  test("server diagnostics and private receipt fields never reach the shared screen", async () => {
    const { client, last, states } = harness([ready, storageError, { ...saved, reused: true }]);
    await client.describe(); await client.save(range);
    expect(last()).toEqual(savedState);
    expect(JSON.stringify(states)).not.toContain("private");
    const ui = await Bun.file(new URL("../src/components/delay/SaveControl.tsx", import.meta.url)).text();
    expect(ui).not.toMatch(/Queued|\b(Trim|Gallery|Release|Library)\b|thumbnail|<img|<video|href=|location\.reload|[\u00b7\u2022\u2219]/i);
    for (const copy of ["Saving clip...", "Saved clip"]) expect(ui).toContain(copy);
    expect(ui).not.toContain("Check / Retry");
    expect(ui).toContain("setTimeout(room.client.dismiss"); expect(ui).toContain("setTimeout(client.dismiss");
  });
  test("teardown during status cannot resend or publish a late receipt", async () => {
    let resolve!: (value: unknown) => void;
    const { client, calls, states } = harness([ready, failure, new Promise(r => resolve = r)]);
    await client.describe();
    const run = client.save(range);
    await Bun.sleep(20);
    const shown = states.length;
    client.close(); resolve(missing); await run; await Bun.sleep(20);
    expect(states).toHaveLength(shown); expect(calls).toEqual([describeRequest, intent, status]);
  });
});

describe("a Save from a phone is followed to its end by the station", () => {
  const stream = "1:1:1", fields = { nonce, station_id: range.station_id, session_id: range.session_id,
    source_id: range.source_id, run: stream, start_ms: range.start_ms, end_ms: range.end_ms };
  const operation_id = canonicalSaveOperationId(fields);
  const action: RemoteSaveAction = { op: "save_6s", operation_id, ...fields, source_mode: range.source_mode };
  const live: SaveBasis = { ...range, continuity: `${continuity}:${stream}` };
  const [saved, missing, progress] = [replySaved, replyMissing, replyProgress].map(reply => ({ ...reply, operation_id }));
  async function run(replies: unknown[], current: () => SaveBasis | undefined = () => live) {
    const calls: SaveRequest[] = [];
    const outcome = await keepAskingFrozenIntent(async r => {
      calls.push(r);
      const reply = replies.length > 1 ? replies.shift() : replies[0];
      if (reply instanceof Error) throw reply;
      return reply;
    }, action, current, { limitMs: 40, pause: () => 5 });
    return { outcome, calls };
  }
  test("busy, in progress or a lost answer end as saved with the same operation ID", async () => {
    for (const replies of [[missing, busy, missing, saved], [progress, progress, saved], [failure, saved], [missing, staleSession, missing, saved]]) {
      const { outcome, calls } = await run(replies);
      expect(outcome).toMatchObject({ kind: "saved", operation_id });
      expect(calls.every(c => c.op !== "describe" && c.operation_id === operation_id)).toBe(true);
    }
  });
  test("Look-Back and Live Delay may change hands during a retry", async () => {
    // Like Pilot::pin: a request that names the other kind of playback is stale.
    for (const [before, now] of [["look_back", "live_delay"], ["live_delay", "look_back"]] as const) {
      const asked: SaveIntent[] = [];
      const outcome = await keepAskingFrozenIntent(async r => {
        if (r.op !== "save") return missing;
        asked.push(r);
        if (asked.length === 1) return busy;
        return r.source_mode === now ? saved : staleSession;
      }, { ...action, source_mode: before }, () => ({ ...live, source_mode: asked.length ? now : before }), { limitMs: 60, pause: () => 5 });
      expect(outcome).toMatchObject({ kind: "saved", operation_id });
      expect(new Set(asked.map(a => `${a.operation_id} ${a.source_id} ${a.start_ms} ${a.end_ms}`)).size).toBe(1);
    }
  });
  test("Live Delay stopped: a busy Save ends soon, and one that may be on the disk is still finished", async () => {
    let on = true;
    const ask = (replies: unknown[]) => {
      on = true;
      return keepAskingFrozenIntent(async () => { const reply = replies.shift(); if (reply !== missing) on = false; return reply; },
        action, () => on ? live : undefined, { limitMs: 1000, pause: () => 5, session: () => on ? 1 : undefined });
    };
    const busyThenStopped = [missing, busy, missing, saved];
    expect(await ask(busyThenStopped)).toMatchObject({ kind: "rejected", reason: "stale_session" });
    expect(busyThenStopped).toHaveLength(2);
    expect((await ask([missing, storageError, missing, { ...saved, reused: true }])).kind).toBe("saved");
    expect(await ask([missing, storageError, missing, staleSession])).toMatchObject({ kind: "rejected", reason: "stale_session" });
  });
  test("a phone that asks after the station gave up gets a fresh look, and never a new recording", async () => {
    let now = 1000;
    const clock = spyOn(performance, "now").mockImplementation(() => now), calls: SaveRequest[] = [];
    let reply: () => unknown = () => { now += 80_000; return progress; };
    const { room, dispose } = createRoot(dispose => ({ dispose, room: createRoomSave({ step: async () => { throw failure; } }, () => true,
      async r => { calls.push(r); return reply(); }) }));
    try {
      const ask = () => room.saveFrozenIntent(action);
      const [one, two] = await Promise.all([ask(), ask()]);
      expect(one.kind).toBe("unconfirmed"); expect(two).toEqual(one); expect(calls).toHaveLength(2);
      reply = () => missing;
      expect((await ask()).kind).toBe("unconfirmed");
      reply = () => ({ ...saved, reused: true });
      expect((await ask()).kind).toBe("saved"); expect(calls).toHaveLength(4);
      expect((await ask()).kind).toBe("saved"); expect(calls).toHaveLength(4);
      expect(saves(calls)).toHaveLength(0);
    } finally { clock.mockRestore(); dispose(); }
  });
  test("it stops when the video is gone, when nothing is certain, and when the camera started again", async () => {
    expect((await run([missing, busy, missing, expired])).outcome.kind).toBe("expired");
    expect((await run([progress])).outcome.kind).toBe("unconfirmed");
    expect((await run([missing], () => undefined)).outcome.kind).toBe("expired");
    let asked = 0;
    const { outcome, calls } = await run([missing, busy, missing], () => asked++ < 2 ? live : { ...live, continuity: `${continuity}:2:2:1` });
    expect(outcome).toMatchObject({ kind: "rejected", reason: "stale_session" });
    expect(saves(calls)).toHaveLength(1);
  });
  test("a Save pressed before the stream started again is refused, even if it arrives only now", async () => {
    // The phone was offline at the press. The camera is the same and its times start again, so these mean other footage.
    const restarted = { ...live, continuity: `${continuity}:2:2:1` };
    for (const old of [action, { ...action, run: undefined, operation_id: canonicalSaveOperationId({ ...fields, run: undefined }) }]) {
      for (const now of [restarted, ...(old.run ? [] : [live])]) {
        const calls: SaveRequest[] = [], id = old.operation_id;
        const answer = (reply: unknown) => keepAskingFrozenIntent(async r => { calls.push(r); return reply; }, old, () => now, { limitMs: 40, pause: () => 5 });
        expect(await answer({ ...missing, operation_id: id })).toEqual({ kind: "rejected", operation_id: id, reason: "stale_session" });
        expect(calls).toEqual([{ op: "status", operation_id: id }]);
        // A clip that was finished before is still found, and not made twice.
        expect((await answer({ ...saved, operation_id: id, reused: true })).kind).toBe("saved");
        expect(saves(calls)).toHaveLength(0);
      }
    }
    // Rust checks the run once more, because the stream can start again between the two.
    const { calls } = await run([missing, saved]);
    expect(saves(calls)).toMatchObject([{ run: stream, operation_id }]);
  });
  test("a Save that takes the TV picture for granted is refused once that changed, and one ahead of the TV too", async () => {
    const assumed = { ...action, revision: range.revision };
    const ask = (frozen: RemoteSaveAction, replies: unknown[], basis: SaveBasis = live) => {
      const calls: SaveRequest[] = [];
      return keepAskingFrozenIntent(async r => { calls.push(r); return replies.length > 1 ? replies.shift() : replies[0]; }, frozen, () => basis,
        { limitMs: 60, pause: () => 5 }).then(outcome => ({ outcome, calls }));
    };
    expect((await ask(assumed, [missing, saved])).outcome.kind).toBe("saved");
    const changed = await ask(assumed, [missing, saved], { ...live, revision: "99" });
    expect(changed.outcome).toMatchObject({ kind: "rejected", reason: "stale_session" }); expect(saves(changed.calls)).toHaveLength(0);
    // 12 seconds became 45. Waiting would only end with footage that the TV had not shown at the press.
    const early = { ...busy, code: "not_ready", earliest_ms: 1000, wall_ms: range.end_ms - 2001 };
    const ahead = await ask(action, [missing, early]);
    expect(ahead.outcome).toMatchObject({ kind: "rejected", reason: "invalid_range" }); expect(saves(ahead.calls)).toHaveLength(1);
    // A little ahead is only a group of pictures that is not complete, or a clock that drifted.
    expect((await ask(action, [missing, { ...early, wall_ms: range.end_ms - 2000 }, missing, saved])).outcome.kind).toBe("saved");
  });
  test("a Save that can never be made ends soon", async () => {
    const old = { ...action, run: undefined, operation_id: canonicalSaveOperationId({ ...fields, run: undefined }) }, calls: unknown[] = [];
    const none = { ...missing, operation_id: old.operation_id };
    expect(await keepAskingFrozenIntent(async r => { calls.push(r); return none; }, old, () => undefined, { limitMs: 60, pause: () => 5 }))
      .toMatchObject({ kind: "rejected", reason: "stale_session" });
    expect(calls).toHaveLength(1);
    // A failed question about a clip says nothing about a Save that was never sent.
    expect((await run([storageError, missing], () => undefined)).outcome.kind).toBe("expired");
  });
  test("a Save from a phone ends when the saved clips are open on the TV", async () => {
    const calls: SaveRequest[] = [];
    const { room, dispose } = createRoot(dispose => ({ dispose, room: createRoomSave({ step: async () => { throw failure; } }, () => true,
      async r => { calls.push(r); return missing; }, undefined, () => true) }));
    expect(await room.saveFrozenIntent(action)).toMatchObject({ kind: "rejected", reason: "stale_session" });
    expect(calls).toHaveLength(1); dispose();
  });
  test("disk_full on live Save stops immediately and tells the user the drive is full", async () => {
    const diskFull = { ...busy, code: "disk_full", message: "Nothing was saved because the drive is full. Free up space and try again." };
    const { client, calls, last } = harness([ready, diskFull]);
    await client.describe();
    await client.save(range);
    expect(last()).toEqual(failed(saveText.diskFull));
    expect(calls).toEqual([describeRequest, intent]);
  });
});
