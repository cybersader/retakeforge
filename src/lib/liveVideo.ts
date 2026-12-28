import { pageEvent } from "../logger";
import { StageHttpError, stageLive } from "../ipc/delayLoop";
import { onScreensChanged } from "../ipc/screens";
import { bounded, type StageIO } from "./delayStage";

/** How often new pictures are fetched. Three pictures at a time keep a slow computer calm. */
const FETCH_MS = 100;
/** The picture stays this far behind the newest one, so it does not stand still between two answers. */
const BEHIND_S = 0.15;
/** Further behind than this, it jumps forward again. */
const MOST_BEHIND_S = 1;
/** Without a new picture for this long, nothing on the screen is live any more. */
export const LIVE_STALE_MS = 1500;
/** No question may take longer. The desktop side needs at most 250 ms to look at the screen. */
export const LIVE_ANSWER_MS = 500;
const RETRY_MS = 500;
/** The video of OBS can get another format at any time, so a video that cannot be played is asked for again. */
const UNSUPPORTED_MS = 2000;
/** Behind the picture that shows, only this much stays in the player. */
const KEEP_S = 2;

/** `none` while no video arrives, `denied` when the screen is not private, `unsupported` when this computer cannot play it. */
export type LiveState = "none" | "showing" | "denied" | "unsupported";

/** The camera as it is now, for a private screen only. It has its own player, so whatever happens to it, the
 * delayed picture goes on. The desktop side stops answering when the screen is not private, and it says so when
 * the screens change. Every end of a player takes its video off the page: nothing is only hidden. */
export function createLiveVideo(io: StageIO, report: (state: LiveState) => void) {
  const life = new AbortController();
  let state: LiveState = "none", media: ReturnType<StageIO["create"]> | undefined, shownAt = -Infinity;
  let stale: (() => void) | undefined;
  /** Ends the player that runs now, and nothing else. */
  let round = new AbortController();
  function show(next: LiveState) {
    if (next === state) return;
    state = next;
    report(next);
  }
  const wait = (ms: number) => new Promise<void>(done => {
    const end = () => { cancel(); life.signal.removeEventListener("abort", end); done(); };
    const cancel = io.timer(ms, end);
    life.signal.addEventListener("abort", end);
  });
  const event = (target: EventTarget, name: string, run: () => void) => bounded(io, round.signal, 3000, signal =>
    new Promise<void>((done, failed) => {
      target.addEventListener(name, () => done(), { once: true, signal });
      target.addEventListener("error", () => failed(new Error("The live player failed")), { once: true, signal });
      run();
    }));
  const ask = (from?: { run: string; after: string }) => bounded(io, round.signal, LIVE_ANSWER_MS, signal => stageLive(io, signal, from));
  const pause = (asked: number) => wait(Math.max(0, FETCH_MS - (io.now() - asked)));
  /** The player goes with everything that it holds, in one step. */
  function drop() {
    round.abort();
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
      if (left <= 0) { drop(); return show("none"); }
      stale = io.timer(left, check);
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
  /** Plays one run of the source until it ends. Answers how long to wait before the next one. */
  async function play() {
    round = new AbortController();
    const head = await ask();
    const type = `video/mp4; codecs="${head.codec}"`;
    if (!io.supports(type)) { show("unsupported"); return UNSUPPORTED_MS; }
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
    while (!round.signal.aborted) {
      const asked = io.now();
      const part = await ask({ run: head.run, after });
      if (part.bytes) {
        await append(part.bytes);
        after = part.last;
        const ranges = buffer.buffered;
        if (ranges.length) {
          const start = ranges.start(ranges.length - 1), end = ranges.end(ranges.length - 1);
          // A start right after a keyframe has only one or two pictures. Playing them would only stop it again.
          if (!playing && end - start < BEHIND_S) { await pause(asked); continue; }
          if (!playing || end - video.currentTime > MOST_BEHIND_S) video.currentTime = Math.max(start, end - BEHIND_S);
          // The web view can pause a player by itself.
          if (!playing || video.paused) { playing = true; void video.play().catch(() => {}); }
          const old = video.currentTime - KEEP_S;
          if (old - ranges.start(0) > KEEP_S) await event(buffer, "updateend", () => buffer.remove(0, old));
        }
      }
      await pause(asked);
    }
    return RETRY_MS;
  }
  async function run() {
    while (!life.signal.aborted) {
      let pause = RETRY_MS;
      try { pause = await play(); } catch (error) {
        if (life.signal.aborted) break;
        const status = error instanceof StageHttpError ? error.status : 0;
        if (status === 403) { drop(); show("denied"); break; }
        // The camera started again, or this player was away for too long.
        if (status === 409 || status === 410) pause = 0;
      }
      drop();
      if (!life.signal.aborted && pause && pause !== UNSUPPORTED_MS) show("none");
      await wait(pause);
    }
    drop();
  }
  const deaf = onScreensChanged(() => {
    const had = !!media;
    drop();
    if (life.signal.aborted) return;
    show("none");
    // Two frames later the page has been drawn without it.
    if (had && typeof requestAnimationFrame === "function") requestAnimationFrame(() => requestAnimationFrame(() => pageEvent("live_emptied")));
  });
  void run();
  return {
    /** The element that shows the picture now. It changes when the camera starts again. */
    video: () => media?.video,
    stop() { deaf(); life.abort(); drop(); },
  };
}
export type LiveVideo = ReturnType<typeof createLiveVideo>;
