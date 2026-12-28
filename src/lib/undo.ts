import type { GoOn } from "./delayStage";

/** How long a press can be taken back. */
export const UNDO_MS = 10_000;
/** A moment that is still held starts by itself at its latest time. Undo ends a little before that. */
const BEFORE_LATEST_MS = 1000;

/** What was on the screen before a press, with everything that is needed to put it back. */
export type Before = { delaySeconds: string } & (
  | { screen: "live" }
  /** `latest` is what was asked for and `ends` when it really starts by itself, which is earlier at a high bitrate.
   * `waited` says how much of that was over at the press, and `same` that "Same as before" was pressed. */
  | { screen: "held"; moment: Omit<GoOn, "play" | "gone">; latest: number; ends: number; waited: number; same: boolean; picture: HTMLCanvasElement | undefined }
  | { screen: "playing"; moment: Omit<GoOn, "play" | "gone">; delay: number; corner: boolean }
  | { screen: "look_back"; cursor: number; paused: boolean; speed: 1 | 0.5 | 0.25 }
);

/** Zero means that this cannot be put back completely, so nothing is offered. */
export function undoTime(before: Before) {
  if (before.screen !== "held") return UNDO_MS;
  const left = before.ends - before.waited - BEFORE_LATEST_MS;
  return left >= 2000 ? Math.min(UNDO_MS, left) : 0;
}
