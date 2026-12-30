import { describe, expect, test } from "bun:test";
import { createLiveVideo, LIVE_ANSWER_MS, LIVE_STALE_MS, type LiveState } from "../src/lib/liveVideo";
import { screensChanged } from "../src/ipc/screens";
import { LIVE_NEXT_AFTER, LIVE_PART_MAX_BYTES, stageLive } from "../src/ipc/delayLoop";
import type { StageIO } from "../src/lib/delayStage";

const settle = async () => { for (let i = 0; i < 20; i++) await new Promise<void>(done => setImmediate(done)); };

function bench(initOpts?: { shared?: boolean }) {
  const states: LiveState[] = [], asked: string[] = [], signals: AbortSignal[] = [], players: { video: FakeVideo; released: boolean }[] = [];
  const timers = new Map<() => void, number>();
  const opts = { status: 200, run: "1/2/0", pictures: 5, supported: true, silent: false, shared: !!initOpts?.shared, hole: 0 };
  let now = 0, last = 0;
  class FakeVideo extends EventTarget {
    muted = false; currentTime = 0; src = ""; dataset: Record<string, string> = {}; plays = 0; paused = true; emptied = false;
    frame?: () => void;
    play() { this.plays++; this.paused = false; return Promise.resolve(); }
    pause() { this.paused = true; } removeAttribute(name: string) { if (name === "src") this.src = ""; }
    /** The web view keeps the last picture until it loads again without a source. */
    load() { this.emptied = this.src === ""; }
    requestVideoFrameCallback(fire: () => void) { this.frame = fire; return 1; }
    present() { const fire = this.frame; this.frame = undefined; fire?.(); }
  }
  class FakeBuffer extends EventTarget {
    end = 0; begin = 0; removed: number[] = [];
    get buffered() { return { length: this.end > this.begin ? 1 : 0, start: () => this.begin, end: () => this.end }; }
    appendBuffer(bytes: Uint8Array) { if (bytes[0] === 7) this.end += bytes.length / 30; setImmediate(() => this.dispatchEvent(new Event("updateend"))); }
    remove(_: number, to: number) { this.removed.push(to); this.begin = to; setImmediate(() => this.dispatchEvent(new Event("updateend"))); }
  }
  const buffers: FakeBuffer[] = [];
  const io = {
    windows: false, now: () => now, supports: () => opts.supported,
    timer(ms: number, fire: () => void) { timers.set(fire, now + ms); return () => timers.delete(fire); },
    async fetch(url: string, options: RequestInit) {
      signals.push(options.signal!);
      asked.push(url.split("/live/v1/")[1]);
      if (opts.silent) return new Promise<Response>(() => {});
      const headers: Record<string, string> = { "x-rf-proto": "1", "cache-control": "no-store", "x-rf-run": opts.run };
      if (opts.status !== 200) return new Response(null, { status: opts.status, headers: { "x-rf-proto": "1" } });
      if (url.endsWith("/init")) {
        last = 0;
        return new Response(new Uint8Array([1]), { headers: { ...headers, "content-length": "1", "x-rf-after": "0", "x-rf-last": opts.shared ? LIVE_NEXT_AFTER : "0", "x-rf-codec": "avc1.42C01F" } });
      }
      const begin = last + opts.hole;
      opts.hole = 0;
      if (!opts.pictures) return new Response(null, { status: 204, headers: { ...headers, "x-rf-after": String(begin), "x-rf-last": String(begin) } });
      last = begin + opts.pictures;
      return new Response(new Uint8Array(opts.pictures).fill(7), { headers: { ...headers, "content-length": String(opts.pictures), "x-rf-after": String(begin), "x-rf-last": String(last) } });
    },
    create() {
      const player = { video: new FakeVideo(), released: false };
      players.push(player);
      const source = Object.assign(new EventTarget(), { addSourceBuffer() { const b = new FakeBuffer(); buffers.push(b); return b; } });
      setImmediate(() => source.dispatchEvent(new Event("sourceopen")));
      return { video: player.video, source, url: "blob:x", release() { player.released = true; } };
    },
  } as unknown as StageIO;
  const live = createLiveVideo(io, state => states.push(state));
  async function advance(ms: number, step = 100) {
    for (const until = now + ms; now < until;) {
      now += step;
      for (const [fire, at] of [...timers]) if (at <= now) { timers.delete(fire); fire(); }
      await settle();
    }
  }
  return { live, states, asked, signals, players, buffers, opts, advance };
}

/** Paused, without a source, emptied and off the page. */
function gone({ video, released }: { video: { paused: boolean; src: string; emptied: boolean }; released: boolean }) {
  expect({ paused: video.paused, src: video.src, emptied: video.emptied, released }).toEqual({ paused: true, src: "", emptied: true, released: true });
}

describe("the live picture of a private screen", () => {
  test("fetches the newest pictures about ten times a second and stays close to them", async () => {
    const b = bench(); await settle();
    expect(b.asked.slice(0, 2)).toEqual(["init", "frames/1/2/0/0"]);
    const { video } = b.players[0];
    expect(video.muted).toBe(true); expect(video.plays).toBe(1);
    expect(b.states).toEqual([]); // Nothing is called live before a picture is there.
    video.present(); expect(b.states).toEqual(["showing"]);
    await b.advance(500);
    expect(b.asked.length).toBe(7); expect(b.asked.at(-1)).toBe("frames/1/2/0/25");
    // The player fell behind by more than a second.
    await b.advance(1500);
    expect(b.buffers[0].end - video.currentTime).toBeLessThan(1.01);
    b.live.stop();
  });
  test("a finished request is not cancelled any more, and one that hangs is", async () => {
    const b = bench(); await settle();
    b.players[0].video.present(); await b.advance(500);
    expect(b.signals.length).toBeGreaterThan(5);
    expect(b.signals.filter(s => s.aborted).length).toBe(0);
    b.opts.silent = true; await b.advance(100);
    const hangs = b.signals.at(-1)!;
    expect(hangs.aborted).toBe(false);
    await b.advance(LIVE_ANSWER_MS + 100); expect(hangs.aborted).toBe(true);
    b.live.stop(); await settle();
  });
  test("goes away when no new picture comes, and comes back", async () => {
    const b = bench(); await settle();
    b.players[0].video.present(); b.opts.pictures = 0;
    await b.advance(LIVE_STALE_MS + 200);
    expect(b.states).toEqual(["showing", "none"]);
    gone(b.players[0]); // Not only hidden: the last picture is not on the page any more.
    b.opts.pictures = 5; await b.advance(700);
    expect(b.players.length).toBe(2); b.players[1].video.present(); expect(b.states.at(-1)).toBe("showing");
    b.live.stop(); gone(b.players[1]);
  });
  test("is emptied the moment the screens change, and asks again", async () => {
    const b = bench(); await settle();
    b.players[0].video.present();
    screensChanged();
    gone(b.players[0]); expect(b.states).toEqual(["showing", "none"]); // In the same step, without a timer.
    b.opts.status = 403; await b.advance(600);
    expect(b.states.at(-1)).toBe("denied"); expect(b.players.length).toBe(1);
    b.live.stop();
  });
  test("comes back after the TV is unplugged, and asks nothing before that", async () => {
    const b = bench(); await settle();
    b.players[0].video.present(); b.opts.status = 403; await b.advance(5000);
    const asked = b.asked.length; await b.advance(60_000, 1000);
    expect(b.asked.length).toBe(asked); expect(b.states.at(-1)).toBe("denied");
    // The first answers after a change can still be about the old screens. The state stays honest meanwhile.
    screensChanged(); await b.advance(800);
    expect(b.states.at(-1)).toBe("denied"); expect(b.asked.length).toBeGreaterThan(asked);
    b.opts.status = 200; await b.advance(1000);
    expect(b.players.length).toBe(2); b.players[1].video.present(); expect(b.states.at(-1)).toBe("showing");
    b.live.stop(); gone(b.players[1]);
  });
  test("asks only a few times after a change that did not help", async () => {
    const b = bench(); b.opts.status = 403; await settle(); await b.advance(1000);
    screensChanged(); await b.advance(60_000, 500);
    expect(b.asked.length).toBeLessThan(8); b.live.stop();
    const asked = b.asked.length; screensChanged(); await b.advance(5000); expect(b.asked.length).toBe(asked);
  });
  test("a window that draws nothing does not get a new player every two seconds", async () => {
    const b = bench(); await settle();
    await b.advance(120_000, 250); // Data keeps coming, and no picture is ever drawn.
    expect(b.players.length).toBeLessThan(12);
    b.players.at(-1)!.video.present(); await b.advance(500);
    b.live.stop();
  });
  test("a question without an answer ends the player", async () => {
    const b = bench(); await settle();
    b.players[0].video.present(); b.opts.silent = true;
    await b.advance(100 + LIVE_ANSWER_MS, 50);
    gone(b.players[0]); expect(b.states).toEqual(["showing", "none"]);
    b.opts.silent = false; await b.advance(700);
    expect(b.players.length).toBe(2); b.live.stop();
  });
  test("keeps only a few seconds behind the picture that shows", async () => {
    const b = bench(); await settle();
    for (let i = 0; i < 100; i++) { await b.advance(100); b.players.at(-1)!.video.present(); }
    const [buffer] = b.buffers;
    expect(b.players.length).toBe(1); expect(buffer.removed.length).toBeGreaterThan(1);
    expect(buffer.end - buffer.begin).toBeLessThan(6);
    b.live.stop();
  });
  test("waits for a few pictures before it plays, and plays again when the web view paused it", async () => {
    const b = bench(); b.opts.pictures = 2; await settle();
    expect(b.players[0].video.plays).toBe(0);
    await b.advance(200); expect(b.players[0].video.plays).toBe(1);
    b.players[0].video.paused = true; await b.advance(100);
    expect(b.players[0].video.plays).toBe(2); b.live.stop();
  });
  test("empties the player at once when the screen is not private any more", async () => {
    const b = bench(); await settle();
    b.players[0].video.present(); b.opts.status = 403;
    await b.advance(200);
    expect(b.states).toEqual(["showing", "denied"]); gone(b.players[0]);
    const asked = b.asked.length;
    await b.advance(3000); expect(b.asked.length).toBe(asked);
  });
  // 409: the camera started again. 410: this player was away for too long. Both go on at once.
  for (const status of [409, 410]) test(`begins again after ${status}, without asking a person`, async () => {
    const b = bench(); await settle();
    b.players[0].video.present();
    b.opts.status = status; await b.advance(100);
    b.opts.status = 200; b.opts.run = "2/3/0"; await b.advance(200);
    expect(b.players.length).toBe(2); gone(b.players[0]);
    expect(b.states).not.toContain("denied"); expect(b.states.filter(s => s === "none")).toEqual([]);
    expect(b.asked.at(-1)!.startsWith("frames/2/3/0/")).toBe(true);
    b.live.stop(); expect(b.players[1].released).toBe(true);
  });
  test("says so when this computer cannot play the video", async () => {
    const b = bench(); b.opts.supported = false; await settle();
    expect(b.states).toEqual(["unsupported"]); expect(b.players.length).toBe(0);
    // OBS went back to a profile that plays here.
    b.opts.supported = true; await b.advance(2200);
    expect(b.players.length).toBe(1); b.players[0].video.present(); expect(b.states.at(-1)).toBe("showing");
    b.live.stop();
  });
  test("reuses the shared address, restarts on a hole, and stays on the same player without one", async () => {
    const b = bench({ shared: true }); await settle();
    b.players[0].video.present();
    await b.advance(400);
    expect(b.players.length).toBe(1);
    const framePolls = b.asked.filter(p => p.startsWith("frames/"));
    expect(framePolls.length).toBeGreaterThanOrEqual(4);
    expect(framePolls.every(p => p === `frames/1/2/0/${LIVE_NEXT_AFTER}`)).toBe(true);
    // A missing answer or another reader advances the server boundary; the page restarts immediately.
    b.opts.hole = 5;
    await b.advance(200);
    expect(b.players.length).toBe(2);
    gone(b.players[0]);
    expect(b.states).not.toContain("none");
    expect(b.states).not.toContain("denied");
    b.players[1].video.present();
    await b.advance(300);
    expect(b.players.length).toBe(2);
    b.live.stop(); gone(b.players[1]);
  });
  test("refuses a body longer or shorter than announced, or without length or boundary header", async () => {
    const base = { "x-rf-proto": "1", "cache-control": "no-store", "x-rf-run": "1/2/0", "x-rf-after": "0", "x-rf-last": "3" };
    const answer = (length: string | undefined, size: number, extra: Record<string, string | undefined> = {}) => {
      let sent = 0;
      const body = new ReadableStream({ pull(c) { if (sent >= size) return c.close(); sent += 100; c.enqueue(new Uint8Array(100)); } });
      const headers: Record<string, string> = { ...base };
      if (length !== undefined) headers["content-length"] = length;
      for (const [k, v] of Object.entries(extra)) {
        if (v === undefined) delete headers[k];
        else headers[k] = v;
      }
      const io = { windows: false, fetch: async () => new Response(body, { headers }) } as unknown as StageIO;
      return { ask: stageLive(io, new AbortController().signal, { run: "1/2/0", after: "0" }), sent: () => sent };
    };
    const ok = await answer("300", 300).ask;
    expect(ok.bytes!.length).toBe(300);
    expect(ok.after).toBe("0");
    for (const [length, size] of [["300", 100_000], ["300", 200]] as const) {
      await expect(answer(length, size).ask).rejects.toThrow();
    }
    for (const [length, extra] of [[undefined, {}], [String(LIVE_PART_MAX_BYTES + 1), {}], ["300", { "x-rf-after": undefined }]] as const) {
      const a = answer(length, 300, extra);
      await expect(a.ask).rejects.toThrow();
      expect(a.sent()).toBeLessThanOrEqual(100);
    }
  });
});
