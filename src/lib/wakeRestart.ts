import type { DisplayEvidence, SleepPort, SleepReply } from "../ipc/sleep";
import type { StageDelay } from "./delayStage";

/** The camera that was running, in a form that can be found again in a newer list. */
export type CameraIdentity =
  /** OBS keeps its own connection, so there is nothing to open again. */
  | { source: "obs" }
  | { source: "direct"; device_id: string; mode_id: string; name: string; deinterlace?: boolean };
/** What was running, and therefore the only thing that may start again without a person. */
export interface Kept { delay: StageDelay; camera: CameraIdentity; playNowAt?: number }
/** Why Live Delay is not back yet. */
export type WakeProblem = "screen" | "screen_changed" | "screen_unknown" | "camera" | "video";

const POLL_MS = 1000;
const ANSWER_MS = 5000;
/** Shorter than any real sleep. The two clocks are read a moment apart. */
const MIN_SLEEP_MS = 500;
/** Screens and cameras often go away just before the computer sleeps. A stop this long before it,
 * in time awake, belongs to that sleep. An earlier one was a stop of its own. */
const JUST_BEFORE_MS = 30_000;
/** A window that moves to another Desk screen has to stay there this long to belong there. */
const SETTLED_MS = 10_000;
/** Screens, cameras and sound can take a while to return. The pauses grow, then it gives up. */
const RETRY_MS = [1000, 2000, 4000, 8000, 15_000, 30_000];
export const GIVE_UP_MS = 5 * 60_000;

export const waitingFor: Record<WakeProblem, string> = {
  screen: "Waiting for the screen to come back.",
  screen_changed: "Waiting for the screen it used before.",
  screen_unknown: "Waiting for the screen to come back.",
  camera: "Waiting for the camera to come back.",
  video: "Trying again soon.",
};
const why: Record<WakeProblem, string> = {
  screen: "The screen it used did not come back. Check the screen and its cable.",
  screen_changed: "It is on a different screen now.",
  screen_unknown: "It could not tell whether another screen shows the same picture.",
  camera: "The camera it used did not come back. Check the camera and its cable.",
  video: "The delayed video could not start.",
};
export const gaveUp = (problem: WakeProblem) =>
  `Live Delay did not start again after the computer slept. ${why[problem]}`;

export interface WakeIO { now(): number; timer(ms: number, fire: () => void): () => void }
export const browserIO: WakeIO = {
  now: () => performance.now(),
  timer(ms, fire) { const id = setTimeout(fire, ms); return () => clearTimeout(id); },
};
export interface WakeHost {
  /** The computer slept. Take down everything from before the sleep. */
  pause(): void;
  /** Try once. Ask `current` after every wait and `display` right before anything is switched on. */
  restart(kept: Kept, current: () => boolean, display: () => Promise<WakeProblem | undefined>): Promise<WakeProblem | undefined>;
  waiting(problem: WakeProblem): void;
  giveUp(problem: WakeProblem): void;
  /** The delay a person picked with Play now, while it is playing. */
  playNowAt?(): number | undefined;
}

/** Remembers what a person left running and starts exactly that again after the computer slept. */
export function createWakeRestart(port: SleepPort | undefined, host: WakeHost, io: WakeIO = browserIO) {
  let kept: Kept | undefined, home: DisplayEvidence | undefined;
  let moved: { id: string; since: number } | undefined;
  let slept: number | undefined;
  let stopped = false, stoppedAt: number | undefined;
  let run: { until: number; tries: number; launched: boolean; problem?: WakeProblem } | undefined;
  let cancelPoll: (() => void) | undefined, cancelTry: (() => void) | undefined;
  let cancelEnd: (() => void) | undefined;
  let trying = false;

  function read(): Promise<SleepReply> {
    let cancel!: () => void;
    const late = new Promise<never>((_, reject) => { cancel = io.timer(ANSWER_MS, () => reject(new Error("No answer"))); });
    return Promise.race([port!.read(), late]).finally(() => cancel());
  }
  function clear() {
    cancelPoll?.(); cancelTry?.(); cancelEnd?.();
    cancelPoll = cancelTry = cancelEnd = undefined;
    run = undefined;
  }
  /** A person took over. Nothing may start by itself any more. */
  function forget() {
    clear();
    kept = home = moved = slept = stoppedAt = undefined;
    stopped = false;
  }
  function keep(next: Kept) {
    if (!port) return;
    if (run) { run.launched = true; return; } // The same thing again, after a wake.
    forget();
    kept = next;
    void poll();
  }
  async function poll() {
    cancelPoll?.();
    cancelPoll = undefined;
    const mine = kept;
    let reply: SleepReply | undefined;
    try { reply = await read(); } catch { /* Ask again. Without an answer nothing restarts. */ }
    if (!kept || kept !== mine) return;
    if (reply) observe(reply);
    if (kept && !cancelPoll) cancelPoll = io.timer(POLL_MS, () => void poll());
  }
  /** True when the computer slept since the last answer. */
  function observe(reply: SleepReply) {
    const before = slept;
    slept = Math.max(before ?? 0, reply.slept_ms);
    if (before !== undefined && reply.slept_ms - before >= MIN_SLEEP_MS) { begin(); return true; }
    if (stopped) {
      stoppedAt ??= reply.awake_ms;
      if (reply.minimized || reply.awake_ms - stoppedAt > JUST_BEFORE_MS) forget();
      return false;
    }
    if (run) {
      const problem = run.launched ? differs(reply) : undefined;
      if (problem) lost(problem);
      return false;
    }
    const at = host.playNowAt?.();
    if (at !== undefined) kept!.playNowAt = at;
    const now = reply.display;
    // The role never changes while it runs. The app itself stops the shared picture if it does.
    if (!now || (home && now.shared !== home.shared)) moved = undefined;
    else if (!home) home = now;
    else if (now.id === home.id || home.shared) moved = undefined;
    else if (moved?.id !== now.id) moved = { id: now.id, since: reply.awake_ms };
    else if (reply.awake_ms - moved.since >= SETTLED_MS) { home = now; moved = undefined; }
    return false;
  }
  function begin() {
    cancelTry?.();
    stopped = false; stoppedAt = moved = undefined;
    const mine: NonNullable<typeof run> = run = { until: io.now() + GIVE_UP_MS, tries: 0, launched: false };
    cancelEnd?.();
    // A driver that never answers must not leave the screen waiting for ever.
    cancelEnd = io.timer(GIVE_UP_MS, () => { if (run === mine && !mine.launched) end(mine.problem ?? "video"); });
    host.pause();
    if (!home) return end("screen_unknown");
    void attempt();
  }
  function end(problem: WakeProblem) {
    forget();
    host.giveUp(problem);
  }
  function differs(reply: SleepReply): WakeProblem | undefined {
    if (!reply.display) return "screen";
    if (reply.display.id !== home?.id || reply.display.shared !== home.shared) return "screen_changed";
  }
  async function attempt() {
    cancelTry?.();
    cancelTry = undefined;
    // A new sleep replaces the run while an attempt may still wait for its answer.
    if (trying || !run || run.launched || !kept) return;
    const mine = run;
    const current = () => run === mine;
    trying = true;
    let problem: WakeProblem | undefined;
    try {
      problem = await host.restart(kept, current, async () => {
        const reply = await read();
        if (!current() || observe(reply)) return "screen";
        if (reply.minimized) { end("screen"); return "screen"; }
        return differs(reply);
      });
    } catch { problem = "video"; }
    trying = false;
    if (!current()) { if (run) void attempt(); return; }
    if (problem) again(problem);
  }
  function again(problem: WakeProblem) {
    const pause = RETRY_MS[Math.min(run!.tries++, RETRY_MS.length - 1)];
    if (io.now() + pause > run!.until) return end(problem);
    run!.launched = false;
    run!.problem = problem;
    host.waiting(problem);
    cancelTry = io.timer(pause, () => void attempt());
  }
  /** Something failed that no person asked for. True when another try follows. */
  function lost(problem: WakeProblem) {
    if (!run) return false;
    if (!run.launched) return true;
    host.pause();
    again(problem);
    return true;
  }
  return {
    keep, forget, lost,
    /** Delayed video is on screen again. */
    playing() { if (run?.launched) { cancelEnd?.(); run = undefined; } },
    /** It stopped without a person. That may be the first sign of a sleep. */
    interrupted() {
      if (!kept || stopped) return;
      stopped = true;
      void poll();
    },
    /** The window is visible again, so do not wait for the rest of a long pause. */
    hurry() { if (run && !run.launched && cancelTry) void attempt(); },
    waking: () => run !== undefined,
  };
}
