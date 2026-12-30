import { countLabel } from "./countLabel";

/** Mirrors `rewind::LeftOut` in Rust. */
export interface LeftOut {
  /** Another number for every press on Rewind. */
  press: number;
  ms: number;
  /** The last part has arrived, so the length no longer changes. */
  settled: boolean;
}

export const LEFT_OUT_SHOWN_MS = 5_000;

export function leftOutText(ms: number): string {
  // Rounded like the time in the row that it is about.
  const seconds = Math.round(ms / 1000);
  return `Left out: ${seconds ? countLabel(seconds, "second") : "less than a second"}`;
}

/**
 * Says once after every press on Rewind how much was left out. It waits for the true length. After a
 * second press the old line stays until the new length is known, so nothing goes away and comes back.
 */
export function createLeftOutLine(show: (text: string) => void): {
  report: (now: LeftOut | null | undefined) => void;
  clear: () => void;
} {
  let last: number | undefined;
  let waitsFor = 0;
  let shows = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const clear = () => {
    clearTimeout(timer);
    if (shows) show("");
    shows = false;
  };
  return {
    report(now) {
      // Nothing has been heard from the backend yet.
      if (now === undefined) {
        clear();
        return;
      }
      // What was left out before the page was there is old news.
      last ??= now?.settled ? now.press : 0;
      if (!now) {
        clear();
        return;
      }
      // Undo goes back to an earlier press. That one was said long ago.
      if (now.press < last) clear();
      if (now.press <= last) return;
      if (!now.settled) {
        if (waitsFor !== now.press) clearTimeout(timer);
        waitsFor = now.press;
        return;
      }
      last = now.press;
      clearTimeout(timer);
      if (now.ms <= 0) {
        clear();
        return;
      }
      shows = true;
      show(leftOutText(now.ms));
      timer = setTimeout(clear, LEFT_OUT_SHOWN_MS);
    },
    clear,
  };
}
