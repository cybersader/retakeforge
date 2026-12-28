import { describe, expect, test } from "bun:test";
import { UNDO_MS, undoTime, type Before } from "../src/lib/undo";
import { parseReply, parseRequest, type Request, type Target } from "../src/types/delayLoop";

const target: Target = { station_id: "local-program", session_id: "2".repeat(32), binding_epoch: "1", reader: null, revision: "0" };
const axis = { station_id: "local-program", session_id: target.session_id,
  fence: { source_id: "3".repeat(32), ring_generation: "1", publisher_epoch: "1", codec_epoch: "1" } };
const held = (waited: number, latest = 45_000): Before =>
  ({ screen: "held", delaySeconds: "none", moment: { axis, seq: "27" }, latest: 45_000, ends: latest, waited, same: false, picture: undefined });

describe("Undo", () => {
  test("is offered for about ten seconds, and never for something that could not be put back", () => {
    expect(undoTime({ screen: "live", delaySeconds: "12" })).toBe(UNDO_MS);
    expect([7300, 34_000, 35_000, 40_000, 42_000, 42_500, 44_900].map(ms => undoTime(held(ms)))).toEqual([10_000, 10_000, 9000, 4000, 2000, 0, 0]);
    expect(undoTime(held(5000, 7000))).toBe(0); // "Same as before" would start by itself in a moment.
  });
  test("names the moment to the desktop side exactly, or not at all", () => {
    const start = (from?: unknown) => ({ op: "start", target, mode: "stage", delay_ms: 7300, anchor: "held", ...(from === undefined ? {} : { from }) }) as Request;
    expect(parseRequest(start({ axis, seq: "27", play: true }))).toEqual(start({ axis, seq: "27", play: true }));
    expect(parseRequest(start())).toEqual(start());
    for (const bad of [null, { axis, seq: 27, play: true }, { axis, seq: "27" }, { axis, seq: "27", play: 1 }, { axis, seq: "27", play: true, gone: 1 }]) {
      expect(() => parseRequest(start(bad))).toThrow();
    }
    const reply = { kind: "snapshot", target: { ...target, reader: `${"1".repeat(32)}-1` }, mode: "stage", configured_delay_ms: 45_000, buffer_sufficient: false,
      completed_start_ms: null, edge_pts_ms: null, edge_arrival_ms: null, node_ms: 1, state: { kind: "warming", buffered_ms: 0, required_ms: 45_000 }, consecutive_underruns: 0 };
    expect(parseReply({ ...reply, anchor_seq: "27", anchor_axis: axis } as never)).toMatchObject({ anchor_axis: axis });
    expect(parseReply(reply as never)).toMatchObject({ kind: "snapshot" });
    expect(() => parseReply({ ...reply, anchor_axis: null } as never)).toThrow();
  });
});
