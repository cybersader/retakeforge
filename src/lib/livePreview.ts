/**
 * Plays the arriving video in the Capture preview. It only reads finished groups: whatever happens here, the
 * recording goes on.
 *
 * WebKitGTK may never finish a jump that is made before the first picture is out. `currentTime` then follows
 * every new jump, but nothing is decoded and the picture stays black. So a player starts without one: the first
 * group is moved to the time 0, and each group plays after the one before it.
 */
export type LivePreviewState = "starting" | "showing" | "failed";
export type LivePreviewEvent = "start" | "picture" | "stall" | "restart";

export interface LivePreviewIO {
  now(): number;
  timer(ms: number, fire: () => void): () => void;
  supports(mime: string): boolean;
  create(): { video: HTMLVideoElement; source: MediaSource; url: string; release(): void };
  /** The header that this group was encoded with, and a reader for it and those after it. */
  open(seq: number): Promise<{ codec: string; init: ArrayBuffer; group(seq: number): Promise<ArrayBuffer | null> }>;
}
export interface Arrived {
  /** Number of the newest finished group plus one. It only goes up, also over several streams. */
  total: number;
  /** Goes up with every new stream. */
  session?: number;
}

/** No new picture for this long, and at least this many groups arrived meanwhile: the player is stuck. */
export const STALL_MS = 4000, STALL_GROUPS = 3;
/** The second try follows at once. After that the pauses double up to the longest one. */
export const FIRST_PAUSE_MS = 5000, MOST_PAUSE_MS = 300_000;
/** Without a `check` for this long, nobody sees the picture. After the longer time, the preview starts afresh. */
const UNSEEN_MS = 2500, AWAY_MS = 10_000;
/** A preview that ran this long starts again without a pause. */
const GOOD_MS = 30_000;
/** The newest group may only need a moment. After this many questions, the next one has to come first. */
const ASK_AGAIN_MS = 300, ASK_AGAIN = 8;
const STEP_MS = 10_000, KEEP_S = 1, TICKS_PER_S = 90_000;

class Ended extends Error {
  constructor(readonly cause: string) { super(cause); }
}

/** Where a group begins in its stream, in seconds. */
export function groupStart(data: ArrayBuffer): number | undefined {
  const view = new DataView(data);
  // The time stands near the start of a group, before its pictures.
  for (let i = 4, end = Math.min(view.byteLength - 16, 512); i <= end; i++) {
    if (view.getUint32(i) !== 0x74666474) continue; // "tfdt"
    return (view.getUint8(i + 4) === 1 ? Number(view.getBigUint64(i + 8)) : view.getUint32(i + 8)) / TICKS_PER_S;
  }
}

export function createLivePreview(io: LivePreviewIO, report: (state: LivePreviewState) => void,
  note: (event: LivePreviewEvent, data?: Record<string, unknown>) => void) {
  let arrived: Arrived = { total: 0 }, from = 0, state: LivePreviewState = "starting";
  let stopped = false, failures = 0, startedAt = 0, shownSince: number | undefined;
  let media: ReturnType<LivePreviewIO["create"]> | undefined;
  /** Ends the player that runs now. Each has its own, so a late answer cannot reach the next one. */
  let round: { ended?: Ended; end?: (why: Ended) => void; last: number; longest: number } = { last: 0, longest: 0 };
  let wake: (() => void) | undefined, cutPause: (() => void) | undefined;
  /** Where the last jump led. The time there proves no picture, only one that goes on from it does. */
  let jumpedTo: number | undefined;
  let pictureAt = 0, groups = 0, checkedAt = -Infinity;

  function show(next: LivePreviewState) {
    if (state !== next) report(state = next);
  }
  function end(cause: string) {
    if (round.ended) return;
    round.ended = new Ended(cause);
    round.end?.(round.ended);
  }
  const unseen = () => io.now() - checkedAt > UNSEEN_MS;
  /** More video waits than two groups and a little. */
  const behind = () => !!media && round.last - media.video.currentTime > 2 * round.longest + 2;
  /** Every wait ends with its player, and after `ms`, unless that is 0. Its timer goes with it. */
  function step<T>(cause: string, work: Promise<T>, ms = STEP_MS): Promise<T> {
    const mine = round;
    return new Promise<T>((done, failed) => {
      if (mine.ended) return failed(mine.ended);
      const clear = ms ? io.timer(ms, () => failed(new Ended(cause))) : undefined;
      mine.end = why => { clear?.(); failed(why); };
      work.then(done, () => failed(new Ended(cause))).finally(clear);
    });
  }
  function event(target: EventTarget, name: string, run: () => void) {
    const heard = new AbortController(), listen = { signal: heard.signal };
    return step(name, new Promise<void>((done, failed) => {
      target.addEventListener(name, () => done(), listen);
      target.addEventListener("error", () => failed(new Error(name)), listen);
      run();
    })).finally(() => heard.abort());
  }
  /** Until another group is there. Without `ms` this can take as long as it likes. */
  function more(ms?: number) {
    let clear: (() => void) | undefined;
    return step("groups", new Promise<void>(done => {
      if (ms !== undefined) clear = io.timer(ms, done);
      wake = done;
    }), 0).finally(() => clear?.());
  }

  function drop() {
    const old = media;
    media = undefined;
    if (!old) return;
    old.video.pause();
    old.video.removeAttribute("src");
    old.video.load();
    old.release();
  }

  async function play() {
    const mine = round = { last: 0, longest: 0 } as typeof round;
    pictureAt = startedAt = io.now(); groups = 0; shownSince = jumpedTo = undefined;
    while (arrived.total <= from) await more();
    pictureAt = startedAt = io.now();
    note("start", { attempt: failures + 1 });
    let next = Math.max(from, arrived.total - 1);
    const head = await step("header", io.open(next));
    const type = `video/mp4; codecs="${head.codec}"`;
    if (!io.supports(type)) throw new Ended("unsupported");
    const { video, source, url } = media = io.create();
    video.addEventListener("error", () => { if (round === mine) end("video_error"); });
    await event(source, "sourceopen", () => { video.src = url; });
    const buffer = source.addSourceBuffer(type);
    const append = (data: ArrayBuffer) => event(buffer, "updateend", () => buffer.appendBuffer(data));
    await append(head.init);
    let offset: number | undefined, refused = false, asks = 0;
    /** With reordered pictures, the first one of a group comes this much later than the group begins. */
    let lead = 0;
    /** Where the groups in the buffer begin. */
    let begins: number[] = [];
    for (;;) {
      // Nobody sees it, and the web view may not play it either. The memory must not fill up meanwhile.
      if (next >= arrived.total || (unseen() && behind())) { await more(); continue; }
      // This preview is live. After a long wait it goes on with the newest group.
      if (arrived.total - next > 4) next = arrived.total - 1;
      const data = await step("read", head.group(next));
      if (!data?.byteLength) {
        // A group without pictures is left out.
        if (next < arrived.total - 1) { next++; asks = 0; continue; }
        if (!asks) note("stall", { cause: "group_missing" });
        await more(++asks < ASK_AGAIN ? ASK_AGAIN_MS * 2 ** (asks - 1) : undefined);
        continue;
      }
      next++; asks = 0;
      const start = groupStart(data);
      // After a pause or in a new stream the time jumps. The picture goes on without a hole.
      if (start !== undefined && (offset === undefined || Math.abs(start + offset + lead - mine.last) > 0.1)) {
        buffer.timestampOffset = offset = mine.last - start - lead;
      }
      await append(data);
      if (!mine.last && buffer.buffered.length && buffer.buffered.start(0) > 0.001) {
        // Nothing plays before the first picture, so move it to 0 too.
        lead = buffer.buffered.start(0);
        await event(buffer, "updateend", () => buffer.remove(0, Infinity));
        buffer.timestampOffset = offset = (offset ?? 0) - lead;
        await append(data);
      }
      const ranges = buffer.buffered;
      if (!ranges.length) continue;
      const newest = ranges.end(ranges.length - 1);
      mine.longest = Math.max(mine.longest, newest - mine.last);
      begins.push(mine.last);
      mine.last = newest;
      groups++;
      // A slow computer fell behind. By now pictures were out, so a jump is safe.
      if (shownSince !== undefined && !unseen() && behind()) video.currentTime = jumpedTo = Math.max(0, newest - mine.longest);
      // The web view can pause a player by itself.
      if (video.paused) video.play().catch(error => {
        if (refused || round !== mine || mine.ended) return;
        refused = true;
        note("stall", { cause: `play_${error?.name ?? "refused"}` });
      });
      // A browser removes up to the next keyframe. So only whole groups go, and never the one that plays.
      const keep = begins.filter(begin => begin <= video.currentTime - KEEP_S).at(-1);
      if (keep) {
        await event(buffer, "updateend", () => buffer.remove(0, keep - 0.01));
        begins = begins.filter(begin => begin >= keep);
      }
    }
  }

  async function run() {
    while (!stopped) {
      let cause = "failed";
      try { await play(); } catch (error) { if (error instanceof Ended) cause = error.cause; }
      // A failed step leaves the player open for a moment, so nothing late may reach it.
      round.ended ??= new Ended(cause);
      drop();
      if (stopped) return;
      if (cause === "new_stream") { failures = 0; continue; }
      from = Math.max(from, arrived.total - 1);
      if (cause === "hidden") { note("restart", { cause, pause_ms: 0 }); continue; }
      if (shownSince !== undefined && io.now() - shownSince >= GOOD_MS) failures = 0;
      failures++;
      const pause = failures < 2 ? 0 : Math.min(MOST_PAUSE_MS, FIRST_PAUSE_MS * 2 ** (failures - 2));
      note("restart", { cause, pause_ms: pause });
      if (failures > 1) show("failed");
      if (pause) await new Promise<void>(done => { const clear = io.timer(pause, done); cutPause = () => { clear(); done(); }; });
      cutPause = undefined;
      from = Math.max(from, arrived.total - 1);
    }
  }
  void run();

  return {
    /** The element to draw from. It changes when the preview starts again. */
    video: () => media?.video,
    update(next: Arrived) {
      const fresh = next.session !== arrived.session && arrived.session !== undefined;
      // Both numbers can change in one step, so the groups of the new stream begin after the last known one.
      if (fresh) from = arrived.total;
      const grew = next.total !== arrived.total;
      arrived = { ...next };
      if (fresh) { failures = 0; show("starting"); end("new_stream"); cutPause?.(); }
      if (grew) { const go = wake; wake = undefined; go?.(); }
    },
    /** A decoded picture was really drawn. */
    drew() {
      if (jumpedTo !== undefined && Math.abs(media!.video.currentTime - jumpedTo) < 0.01) return;
      jumpedTo = undefined;
      const now = io.now();
      pictureAt = now; groups = 0;
      if (shownSince === undefined) { shownSince = now; note("picture", { after_ms: Math.round(now - startedAt) }); }
      show("showing");
    },
    /** Call about once a second while somebody can see the picture, and with `appeared` when it comes into sight.
     * What nobody sees is not drawn, and that is no fault. */
    check(appeared = false) {
      const now = io.now(), away = now - checkedAt;
      checkedAt = now;
      if (appeared || away > AWAY_MS) {
        // Whoever looks now does not wait for the end of a long pause, or for old video.
        failures = 0;
        cutPause?.();
        if (behind() || media?.video.seeking) end("hidden");
      }
      if (appeared || away > UNSEEN_MS) { pictureAt = now; groups = 0; return; }
      const video = media?.video;
      if (!video || groups < STALL_GROUPS || now - pictureAt < STALL_MS) return;
      note("stall", { cause: video.seeking ? "seeking" : video.readyState < 2 ? "no_picture" : "standing", ready: video.readyState, groups });
      end("stalled");
    },
    stop() { stopped = true; end("stopped"); cutPause?.(); drop(); },
  };
}
