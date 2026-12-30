import { describe, expect, test } from "bun:test";
import { createLivePreview, FIRST_PAUSE_MS, groupStart, MOST_PAUSE_MS, type LivePreviewIO, type LivePreviewState } from "../src/lib/livePreview";

const settle = async () => { for (let i = 0; i < 30; i++) await new Promise<void>(done => setImmediate(done)); };

/** A group that begins at `start`, as the backend sends it. */
function group(start: number, late = 0): ArrayBuffer {
  const view = new DataView(new ArrayBuffer(64));
  view.setUint32(8, 0x74666474); view.setUint8(12, 1);
  view.setBigUint64(16, BigInt(Math.round(start * 90_000)));
  view.setFloat64(40, late);
  return view.buffer as ArrayBuffer;
}

function bench() {
  const states: LivePreviewState[] = [], notes: string[] = [], pauses: number[] = [], asked: number[] = [], headers: number[] = [], jumps: number[] = [];
  const timers = new Map<() => void, number>();
  /** `stuck`: data is taken, but no picture comes out. `slow`: the first picture needs this many seconds, and the player stays behind by that. */
  const opts: { stuck: boolean; header: boolean; supported: boolean; length: number; start(seq: number): number; late: number; slow: number; empty: number[] } = { stuck: false, header: true, supported: true, length: 1, start: (seq: number) => seq * opts.length, late: 0, slow: 0, empty: [] };
  let now = 0, players = 0, open = 0, since = 0;
  class Buffer extends EventTarget {
    timestampOffset = 0; groups: [number, number][] = [];
    get ranges() {
      const all: [number, number][] = [];
      for (const [start, end] of this.groups) {
        const last = all.at(-1);
        if (last && Math.abs(last[1] - start) < 0.05) last[1] = end; else all.push([start, end]);
      }
      return all;
    }
    get buffered() { return { length: this.ranges.length, start: (i: number) => this.ranges[i][0], end: (i: number) => this.ranges[i][1] }; }
    private done() { setImmediate(() => this.dispatchEvent(new Event("updateend"))); }
    appendBuffer(data: ArrayBuffer) {
      if (data.byteLength > 1) {
        const at = groupStart(data)! + this.timestampOffset + new DataView(data).getFloat64(40);
        this.groups.push([at, at + opts.length]);
      }
      this.done();
    }
    /** Pictures need those before them, so a browser removes up to the next keyframe: every group that begins before `to`. */
    remove(_from: number, to: number) {
      this.groups = this.groups.filter(([start]) => start >= to);
      this.done();
    }
  }
  class Video extends EventTarget {
    time = 0; src = ""; paused = true; seeking = false; readyState = 1; buffer?: Buffer;
    get currentTime() { return this.time; }
    set currentTime(to: number) { jumps.push(to); this.time = to; }
    play() { this.paused = false; return Promise.resolve(); }
    pause() { this.paused = true; } load() {} removeAttribute() { this.src = ""; }
  }
  let video: Video | undefined;
  const io = {
    now: () => now, supports: () => opts.supported,
    timer(ms: number, fire: () => void) { timers.set(fire, now + ms); return () => timers.delete(fire); },
    create() {
      players++; open++; since = now;
      const mine = video = new Video();
      const source = Object.assign(new EventTarget(), { addSourceBuffer: () => mine.buffer = new Buffer() });
      setImmediate(() => source.dispatchEvent(new Event("sourceopen")));
      return { video: mine, source, url: "blob:x", release() { open--; } };
    },
    async open(seq: number) {
      headers.push(seq);
      if (!opts.header) throw new Error("no header yet");
      return { codec: "avc1.64001E", init: new ArrayBuffer(1), group: async (seq: number) => { asked.push(seq); return opts.empty.includes(seq) ? null : group(opts.start(seq), opts.late); } };
    },
  } as unknown as LivePreviewIO;
  const preview = createLivePreview(io, state => states.push(state), (event, data) => {
    notes.push(data?.cause ? `${event}:${data.cause}` : event);
    if (event === "restart") pauses.push(data!.pause_ms as number);
  });
  let arrived = { total: 0, session: 1 }, watched: Video | undefined, drawn = 0;
  /** One group every `length` seconds. The picture moves as long as the player has video. */
  async function run(seconds: number, how: { groups?: boolean; hidden?: boolean; still?: boolean } = {}) {
    for (let tenth = 1; tenth <= Math.round(seconds * 10); tenth++) {
      now += 100;
      if (how.groups !== false && Math.round(now / 100) % (opts.length * 10) === 0) preview.update(arrived = { ...arrived, total: arrived.total + 1 });
      for (const [fire, at] of [...timers]) if (at <= now) { timers.delete(fire); fire(); }
      await settle();
      const shown = preview.video() as unknown as Video | undefined, range = shown?.buffer?.ranges.at(-1);
      if (shown && range && !shown.paused && !opts.stuck && now - since >= opts.slow * 1000 && !how.still && shown.time >= range[0] - 0.001 && shown.time + 0.1 <= range[1] + 0.001) {
        shown.time += 0.1; shown.readyState = 3; if (!how.hidden) preview.drew();
      }
      // A jump of the preview itself is drawn too, although the clock stands.
      if (shown !== watched) { watched = shown; drawn = shown?.time ?? 0; }
      if (shown && shown.time !== drawn) { drawn = shown.time; if (how.still && !how.hidden) preview.drew(); }
      if (!how.hidden && tenth % 10 === 0) preview.check();
    }
  }
  return { preview, timers, states, notes, pauses, asked, headers, jumps, opts, run, video: () => video!, players: () => players, open: () => open,
    update: (next: typeof arrived) => preview.update(arrived = next), arrived: () => arrived };
}

describe("the live preview", () => {
  test("shows the first group without a jump, also when it opens in the middle of a stream", async () => {
    for (const first of [0, 5000]) {
      const b = bench(); b.update({ total: first, session: 1 });
      await b.run(12);
      expect(b.states).toEqual(["showing"]);
      expect(b.jumps).toEqual([]);
      expect(b.notes).toEqual(["start", "picture"]);
      expect(b.players()).toBe(1);
      expect(b.video().buffer!.ranges[0][0]).toBeGreaterThan(0); // Old video leaves the memory.
      b.preview.stop();
    }
  });

  for (const length of [1, 2, 5, 10]) test(`never removes the group that plays, with ${length} s between keyframes`, async () => {
    const b = bench(); b.opts.length = length; b.opts.slow = 0.6;
    await b.run(3 * length);
    const at = b.video().time;
    await b.run(90);
    expect(b.video().time - at).toBeGreaterThan(88);
    expect(b.states).toEqual(["showing"]); expect(b.jumps).toEqual([]); expect(b.players()).toBe(1);
    // What was shown does not stay for long.
    expect(b.video().time - b.video().buffer!.ranges[0][0]).toBeLessThanOrEqual(2 * length + 1);
  });

  for (const late of [0.066, 0.2]) test(`a first picture that comes ${late} s after its group leaves no hole`, async () => {
    const b = bench(); b.opts.late = late;
    await b.run(1.5);
    expect(b.video().buffer!.groups[0][0]).toBeCloseTo(0, 5);
    b.opts.start = seq => seq < 5 ? seq : seq + 60; // A pause does not change that.
    await b.run(10.5);
    expect(b.states).toEqual(["showing"]); expect(b.jumps).toEqual([]);
    expect(b.video().buffer!.ranges).toHaveLength(1); expect(b.video().time).toBeGreaterThan(9);
  });

  test("time that jumps after a pause leaves no hole", async () => {
    const b = bench(); b.opts.start = seq => seq < 5 ? seq : seq + 60;
    await b.run(10);
    expect(b.jumps).toEqual([]); expect(b.players()).toBe(1);
    expect(b.video().buffer!.ranges).toHaveLength(1); expect(b.video().time).toBeGreaterThan(7);
  });

  test("a new stream begins with its first group, even if both numbers change in one step", async () => {
    const b = bench(); await b.run(5);
    b.opts.start = seq => seq - 5; b.asked.length = 0;
    b.update({ total: 6, session: 2 });
    await b.run(0.3, { groups: false });
    expect(b.headers).toEqual([0, 5]); // The new stream can have another size.
    expect(b.asked).toEqual([5]); // Nothing is skipped, and no second group is needed.
    expect(b.states).toEqual(["showing", "starting", "showing"]);
    expect(b.open()).toBe(1); expect(b.jumps).toEqual([]);
  });

  test("several new streams in quick order leave one player", async () => {
    const b = bench(); await b.run(3);
    for (let session = 2; session < 6; session++) { b.update({ total: b.arrived().total + 1, session }); await b.run(0.1, { groups: false }); }
    await b.run(5);
    expect(b.open()).toBe(1); expect(b.states.at(-1)).toBe("showing");
  });

  test("a group without pictures does not hold up the next one", async () => {
    const b = bench(); b.opts.empty = [0];
    await b.run(4);
    expect(b.states).toEqual(["showing"]); expect(b.players()).toBe(1);
  });

  test("a newest group that cannot be had is asked for a few times, and noted once", async () => {
    const b = bench(); await b.run(5);
    b.opts.empty = [5]; b.asked.length = 0; b.update({ ...b.arrived(), total: 6 });
    await b.run(600, { groups: false });
    expect(b.asked).toEqual(Array(8).fill(5));
    expect(b.notes).toEqual(["start", "picture", "stall:group_missing"]);
    b.update({ ...b.arrived(), total: 7 });
    await b.run(1, { groups: false });
    expect(b.asked.at(-1)).toBe(6); expect(b.states).toEqual(["showing"]);
  }, 20_000);

  test("no timer stays behind", async () => {
    const b = bench(); await b.run(3);
    expect(b.timers.size).toBe(0); // While it waits for the next group.
    b.opts.empty = [3]; b.update({ ...b.arrived(), total: 4 }); await b.run(0.1, { groups: false });
    expect(b.timers.size).toBe(1); // It asks again soon.
    b.preview.stop(); await b.run(0.1, { groups: false });
    expect(b.timers.size).toBe(0);
  });

  test("a stuck player is replaced, then a line says so, and the pauses grow to a limit", async () => {
    const b = bench(); b.opts.stuck = true;
    await b.run(20);
    expect(b.states).toEqual(["failed"]);
    expect(b.notes.slice(0, 4)).toEqual(["start", "stall:no_picture", "restart:stalled", "start"]);
    await b.run(1200);
    expect(b.pauses.slice(0, 4)).toEqual([0, FIRST_PAUSE_MS, 2 * FIRST_PAUSE_MS, 4 * FIRST_PAUSE_MS]);
    expect(b.pauses.at(-1)).toBe(MOST_PAUSE_MS); expect(b.pauses.length).toBeLessThan(12);
    expect(b.open()).toBeLessThanOrEqual(1);
    b.opts.stuck = false;
    await b.run(320);
    expect(b.states).toEqual(["failed", "showing"]);
  });

  test("a new stream does not wait for the end of a pause", async () => {
    const b = bench(); b.opts.stuck = true; await b.run(100);
    b.opts.stuck = false; b.update({ total: b.arrived().total, session: 2 });
    await b.run(3);
    expect(b.states.slice(-2)).toEqual(["starting", "showing"]);
  });

  test("a header that is missing at first is asked for again", async () => {
    const b = bench(); b.opts.header = false; await b.run(3); b.opts.header = true; await b.run(10);
    expect(b.states.at(-1)).toBe("showing");
  });

  test("a stream that stops is no fault of the preview", async () => {
    const b = bench(); await b.run(5); await b.run(120, { groups: false });
    expect(b.players()).toBe(1); expect(b.states).toEqual(["showing"]);
  });

  test("a hidden page draws nothing, and that is no fault", async () => {
    const b = bench(); await b.run(5); await b.run(30, { hidden: true }); await b.run(5);
    expect(b.players()).toBe(1); expect(b.states).toEqual(["showing"]);
  });

  test("a player that stands still while nobody sees it stays small, and shows the newest group at once", async () => {
    for (const before of [0, 5]) { // The stream starts with the window hidden, or before that.
      const b = bench(); await b.run(before);
      await b.run(1200, { hidden: true, still: true });
      const { buffer } = b.video();
      expect(buffer!.ranges.at(-1)![1] - buffer!.ranges[0][0]).toBeLessThan(8);
      b.preview.check(true);
      await b.run(0.3, { groups: false });
      expect(b.states).toEqual(["showing"]); expect(b.players()).toBe(2); expect(b.jumps).toEqual([]);
      expect(b.asked.at(-1)).toBe(b.arrived().total - 1);
      expect(b.pauses).toEqual([0]);
    }
  }, 20_000);

  test("whoever opens the window does not wait for the end of a pause", async () => {
    const b = bench(); b.opts.stuck = true; await b.run(300);
    b.opts.stuck = false; b.preview.check(true);
    await b.run(0.3, { groups: false });
    expect(b.states).toEqual(["failed", "showing"]);
  });

  test("a picture that was covered for a moment goes on in the same player", async () => {
    const b = bench(); await b.run(5); await b.run(5, { hidden: true }); b.preview.check(true); await b.run(5);
    expect(b.players()).toBe(1); expect(b.jumps).toEqual([]); expect(b.notes).toEqual(["start", "picture"]);
  });

  test("a jump alone is no picture, so a clock that stands is noticed", async () => {
    const b = bench(); await b.run(5);
    await b.run(30, { still: true });
    expect(b.players()).toBeGreaterThan(1); expect(b.notes).toContain("stall:standing"); expect(b.states.at(-1)).toBe("failed");
  });

  test("after stop nothing is left", async () => {
    const b = bench(); await b.run(3); b.preview.stop(); await b.run(5);
    expect(b.open()).toBe(0); expect(b.players()).toBe(1);
  });
});
