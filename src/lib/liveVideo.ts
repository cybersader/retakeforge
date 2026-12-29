import { pageEvent } from "../logger";
import { LIVE_PART_MAX_BYTES, StageHttpError, type LivePart } from "../ipc/delayLoop";
import { onScreensChanged } from "../ipc/screens";
import { bounded, boundedRequest, type StageIO } from "./delayStage";

/** How often new pictures are fetched. Three pictures at a time keep a slow computer calm. */
const FETCH_MS = 100;
/** The picture stays this far behind the newest one, so it does not stand still between two answers. */
const BEHIND_S = 0.15;
/** Further behind than this, it jumps forward again. */
const MOST_BEHIND_S = 1;
/** Without a new picture for this long, nothing on the screen is live any more. */
export const LIVE_STALE_MS = 1500;
/** No question may take longer. The desktop side needs at most 250 ms to look at the screen. Windows and macOS do not
 * tell about a changed screen, so there a question that hangs ends sooner. */
export const LIVE_ANSWER_MS = typeof navigator !== "undefined" && /Windows|Macintosh/i.test(navigator.userAgent) ? 300 : 500;
const RETRY_MS = 500;
/** While nobody can see the window, some systems draw nothing. Each new player without a picture waits longer. */
const MOST_RETRY_MS = 30_000;
/** After the screens changed, it can take a moment until the system knows all of it. */
const ASK_AGAIN_MS = 700, ASK_AGAIN = 4;
/** The video of OBS can get another format at any time, so a video that cannot be played is asked for again. */
const UNSUPPORTED_MS = 2000;
/** Behind the picture that shows, only this much stays in the player. */
const KEEP_S = 2;

const U64 = /^(0|[1-9][0-9]{0,19})$/;
const isU64 = (v: string | null): v is string => !!v && U64.test(v) && (v.length < 20 || v <= "18446744073709551615");
const NEXT_AFTER = "18446744073709551615";

/** Reads live responses with `arrayBuffer()` instead of `body.getReader()` so WebKitGTK does not retain
 * per-request stream state in WKFastMalloc across hours of 10 Hz polling. */
async function fetchLive(io: StageIO, signal: AbortSignal, from?: { run: string; after: string }): Promise<LivePart> {
  if (from && (!/^\d+\/\d+\/\d+$/.test(from.run) || !isU64(from.after))) throw new Error("Invalid live route");
  const base = io.windows ? "http://rfcache.localhost" : "rfcache://localhost";
  const path = from ? `/live/v1/frames/${from.run}/${from.after}` : "/live/v1/init";
  const response = await io.fetch(base + path, {
    method: "GET", cache: "no-store", credentials: "omit",
    redirect: "error", referrerPolicy: "no-referrer", signal,
  });
  if (response.status !== 200 && !(from && response.status === 204)) throw new StageHttpError(response.status);
  const h = response.headers;
  if (response.redirected || h.get("x-rf-proto") !== "1") throw new Error("Stage protocol mismatch");
  const run = h.get("x-rf-run"), last = h.get("x-rf-last"), codec = h.get("x-rf-codec");
  if (h.get("cache-control") !== "no-store" || !run || !/^\d+\/\d+\/\d+$/.test(run) || !isU64(last) ||
    (from ? run !== from.run : !codec || !/^avc1\.[\da-f]{6}$/i.test(codec) || response.status !== 200) ||
    Number(h.get("content-length")) > LIVE_PART_MAX_BYTES) throw new Error("Invalid live response");
  if (response.status === 204) return { run, last, codec, bytes: null };
  const length = Number(h.get("content-length"));
  if (!Number.isSafeInteger(length) || length <= 0) throw new Error("Invalid live response");
  const bytes = new Uint8Array(await response.arrayBuffer());
  if (bytes.length !== length || signal.aborted) throw new Error("Invalid live response");
  return { run, last, codec, bytes };
}

/** `none` while no video arrives, `denied` when the screen is not private, `unsupported` when this computer cannot play it. */
export type LiveState = "none" | "showing" | "denied" | "unsupported";

/** The camera as it is now, for a private screen only. It has its own player, so whatever happens to it, the
 * delayed picture goes on. The desktop side stops answering when the screen is not private, and it says so when
 * the screens change. Every end of a player takes its video off the page: nothing is only hidden. */
export function createLiveVideo(io: StageIO, report: (state: LiveState) => void) {
  const life = new AbortController();
  /** How often a 403 is still asked again, and how many players in a row showed no picture. */
  let asks = 0, blind = 0;
  /** Ends a wait that has no time: for the screens to change, or for the window to draw again. */
  let changed: (() => void) | undefined;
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
  const ask = (from?: { run: string; after: string }) => boundedRequest(io, round.signal, LIVE_ANSWER_MS, signal => fetchLive(io, signal, from));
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
      if (left <= 0) { blind++; drop(); return show("none"); }
      stale = io.timer(left, check);
    };
    const picture = () => {
      if (media?.video !== video) return;
      shownAt = io.now();
      blind = 0;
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
    shownAt = io.now();
    await event(source, "sourceopen", () => { video.src = url; });
    const buffer = source.addSourceBuffer(type);
    const append = (bytes: Uint8Array) => event(buffer, "updateend", () => buffer.appendBuffer(bytes as BufferSource));
    await append(head.bytes!);
    watch(video);
    const sameUrl = head.last === NEXT_AFTER;
    let after = sameUrl ? NEXT_AFTER : "0", playing = false;
    while (!round.signal.aborted) {
      const asked = io.now();
      const part = await ask({ run: head.run, after });
      if (part.bytes) {
        await append(part.bytes);
        if (!sameUrl) after = part.last;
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
        if (status === 403) {
          drop(); show("denied");
          if (asks > 0) { asks--; await wait(ASK_AGAIN_MS); }
          else await new Promise<void>(done => { changed = done; });
          continue;
        }
        // The camera started again, or this player was away for too long.
        if (status === 409 || status === 410) pause = 0;
      }
      drop();
      if (!life.signal.aborted && pause && pause !== UNSUPPORTED_MS) show("none");
      if (pause === RETRY_MS && blind > 1) {
        // Data came, but no picture was drawn. A window that is covered draws again when somebody can see it. If it
        // draws and still shows nothing, the pauses grow.
        await wait(blind > 3 ? Math.min(MOST_RETRY_MS, RETRY_MS * 2 ** blind) : RETRY_MS);
        if (typeof requestAnimationFrame === "function" && !life.signal.aborted) await new Promise<void>(done => { changed = done; requestAnimationFrame(() => done()); });
      } else await wait(pause);
    }
    drop();
  }
  const deaf = onScreensChanged(() => {
    const had = !!media;
    drop();
    if (life.signal.aborted) return;
    asks = ASK_AGAIN;
    if (state !== "denied") show("none");
    changed?.(); changed = undefined;
    // Two frames later the page has been drawn without it.
    if (had && typeof requestAnimationFrame === "function") requestAnimationFrame(() => requestAnimationFrame(() => pageEvent("live_emptied")));
  });
  void run();
  return {
    /** The element that shows the picture now. It changes when the camera starts again. */
    video: () => media?.video,
    stop() { deaf(); life.abort(); drop(); changed?.(); },
  };
}
export type LiveVideo = ReturnType<typeof createLiveVideo>;
