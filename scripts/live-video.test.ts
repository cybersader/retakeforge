import { describe, expect, test } from "bun:test";
import { createLiveVideo, LIVE_STALE_MS, type LiveState } from "../src/lib/liveVideo";
import type { StageIO } from "../src/lib/delayStage";

const settle = async () => { for (let i = 0; i < 20; i++) await new Promise<void>(done => setImmediate(done)); };

function bench() {
  const states: LiveState[] = [], asked: string[] = [], players: { video: FakeVideo; released: boolean }[] = [];
  const timers = new Map<() => void, number>();
  const opts = { status: 200, run: "1/2/0", pictures: 3, supported: true };
  let now = 0, last = 0;
  class FakeVideo extends EventTarget {
    muted = false; currentTime = 0; src = ""; dataset: Record<string, string> = {}; plays = 0;
    frame?: () => void;
    play() { this.plays++; return Promise.resolve(); }
    pause() {} load() {} removeAttribute() { this.src = ""; }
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
    async fetch(url: string) {
      asked.push(url.split("/live/v1/")[1]);
      const headers: Record<string, string> = { "x-rf-proto": "1", "cache-control": "no-store", "x-rf-run": opts.run };
      if (opts.status !== 200) return new Response(null, { status: opts.status, headers: { "x-rf-proto": "1" } });
      if (url.endsWith("/init")) return new Response(new Uint8Array([1]), { headers: { ...headers, "x-rf-last": "0", "x-rf-codec": "avc1.42C01F" } });
      if (!opts.pictures) return new Response(null, { status: 204, headers: { ...headers, "x-rf-last": String(last) } });
      last += opts.pictures;
      return new Response(new Uint8Array(opts.pictures).fill(7), { headers: { ...headers, "x-rf-last": String(last) } });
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
  return { live, states, asked, players, buffers, opts, advance };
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
    expect(b.asked.length).toBe(7); expect(b.asked.at(-1)).toBe("frames/1/2/0/15");
    // The player fell behind by more than a second.
    await b.advance(1500);
    expect(b.buffers[0].end - video.currentTime).toBeLessThan(1.01);
    b.live.stop();
  });
  test("goes away when no new picture comes, and comes back", async () => {
    const b = bench(); await settle();
    b.players[0].video.present(); b.opts.pictures = 0;
    await b.advance(LIVE_STALE_MS + 200);
    expect(b.states).toEqual(["showing", "none"]);
    b.players[0].video.present(); expect(b.states.at(-1)).toBe("showing");
    b.live.stop();
  });
  test("ends at once when the screen is not private any more", async () => {
    const b = bench(); await settle();
    b.players[0].video.present(); b.opts.status = 403;
    await b.advance(200);
    expect(b.states).toEqual(["showing", "denied"]); expect(b.players[0].released).toBe(true);
    const asked = b.asked.length;
    await b.advance(3000); expect(b.asked.length).toBe(asked);
  });
  test("begins again with another run of the camera, without asking a person", async () => {
    const b = bench(); await settle();
    b.opts.status = 409; await b.advance(100);
    b.opts.status = 200; b.opts.run = "2/3/0"; await b.advance(600);
    expect(b.players.length).toBe(2); expect(b.players[0].released).toBe(true);
    expect(b.asked.at(-1)!.startsWith("frames/2/3/0/")).toBe(true);
    b.live.stop(); expect(b.players[1].released).toBe(true);
  });
  test("says so when this computer cannot play the video", async () => {
    const b = bench(); b.opts.supported = false; await settle();
    expect(b.states).toEqual(["unsupported"]); expect(b.players.length).toBe(0);
  });
});
