import { StageHttpError, stageLive } from "../ipc/delayLoop";
import type { StageIO } from "./delayStage";

/** How often new pictures are fetched. Three pictures at a time keep a slow computer calm. */
const FETCH_MS = 100;
/** The picture stays this far behind the newest one, so it does not stand still between two answers. */
const BEHIND_S = 0.15;
/** Further behind than this, it jumps forward again. */
const MOST_BEHIND_S = 1;
/** Without a new picture for this long, nothing on the screen is live any more. */
export const LIVE_STALE_MS = 1500;
const RETRY_MS = 500;
const KEEP_S = 6;

/** `none` while no video arrives, `denied` when the screen is not private, `unsupported` when this computer cannot play it. */
export type LiveState = "none" | "showing" | "denied" | "unsupported";

/** The camera as it is now, for a private screen only. It has its own player, so whatever happens to it, the
 * delayed picture goes on. The desktop side checks the screen again and again and stops answering. */
export function createLiveVideo(io: StageIO, report: (state: LiveState) => void) {
  const life = new AbortController();
  let state: LiveState = "none", media: ReturnType<StageIO["create"]> | undefined, shownAt = -Infinity;
  let stale: (() => void) | undefined;
  function show(next: LiveState) {
    if (next === state) return;
    state = next;
    report(next);
  }
  const wait = (ms: number) => new Promise<void>(done => {
    const cancel = io.timer(ms, done);
    life.signal.addEventListener("abort", () => { cancel(); done(); }, { once: true });
  });
  const event = (target: EventTarget, name: string, run: () => void) => new Promise<void>((done, failed) => {
    const over = new AbortController(), options = { once: true, signal: over.signal };
    const end = (act: () => void) => () => { over.abort(); cancel(); act(); };
    const cancel = io.timer(3000, end(() => failed(new Error("The live player does not answer"))));
    target.addEventListener(name, end(done), options);
    target.addEventListener("error", end(() => failed(new Error("The live player failed"))), options);
    life.signal.addEventListener("abort", end(() => failed(new Error("Closed"))), options);
    run();
  });
  function drop() {
    stale?.(); stale = undefined;
    const old = media;
    media = undefined;
    if (!old) return;
    old.video.pause();
    old.video.removeAttribute("src");
    old.video.load();
    old.release();
  }
  function watch(video: HTMLVideoElement) {
    const check = () => {
      if (media?.video !== video) return;
      const left = shownAt + LIVE_STALE_MS - io.now();
      if (left <= 0) show("none");
      stale = io.timer(Math.max(left, 100), check);
    };
    const picture = () => {
      if (media?.video !== video) return;
      shownAt = io.now();
      show("showing");
      video.requestVideoFrameCallback(picture);
    };
    video.requestVideoFrameCallback(picture);
    check();
  }
  /** Plays one run of the source until it ends. */
  async function play() {
    const head = await stageLive(io, life.signal);
    const type = `video/mp4; codecs="${head.codec}"`;
    if (!io.supports(type)) { show("unsupported"); life.abort(); return; }
    const { video, source, url } = media = io.create();
    video.muted = true;
    video.dataset.rfLiveVideo = "true";
    shownAt = io.now();
    await event(source, "sourceopen", () => { video.src = url; });
    const buffer = source.addSourceBuffer(type);
    const append = (bytes: Uint8Array) => event(buffer, "updateend", () => buffer.appendBuffer(bytes as BufferSource));
    await append(head.bytes!);
    watch(video);
    let after = "0", playing = false;
    while (!life.signal.aborted) {
      const asked = io.now();
      const part = await stageLive(io, life.signal, { run: head.run, after });
      if (part.bytes) {
        await append(part.bytes);
        after = part.last;
        const ranges = buffer.buffered;
        if (ranges.length) {
          const start = ranges.start(ranges.length - 1), end = ranges.end(ranges.length - 1);
          if (!playing || end - video.currentTime > MOST_BEHIND_S) video.currentTime = Math.max(start, end - BEHIND_S);
          if (!playing) { playing = true; void video.play().catch(() => {}); }
          const old = video.currentTime - KEEP_S;
          if (old - ranges.start(0) > KEEP_S) await event(buffer, "updateend", () => buffer.remove(0, old));
        }
      }
      await wait(Math.max(0, FETCH_MS - (io.now() - asked)));
    }
  }
  async function run() {
    while (!life.signal.aborted) {
      let pause = RETRY_MS;
      try { await play(); } catch (error) {
        if (life.signal.aborted) break;
        const status = error instanceof StageHttpError ? error.status : 0;
        if (status === 403) { drop(); show("denied"); break; }
        // The camera started again, or this player was away for too long.
        if (status === 409 || status === 410) pause = 0;
      }
      drop();
      if (!life.signal.aborted && pause) show("none");
      await wait(pause);
    }
    drop();
  }
  void run();
  return {
    /** The element that shows the picture now. It changes when the camera starts again. */
    video: () => media?.video,
    stop() { life.abort(); drop(); },
  };
}
export type LiveVideo = ReturnType<typeof createLiveVideo>;
