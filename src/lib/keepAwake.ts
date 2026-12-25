import type { SleepPort } from "../ipc/sleep";
import type { WakeIO } from "./wakeRestart";

/** The app lets the screen go dark again if it hears nothing for 20 seconds. */
export const REPORT_MS = 5000;

/** Tells the app whether Live Delay runs, and repeats it while it does. The app decides what that means. */
export function createStageReport(port: SleepPort | undefined, timer: WakeIO["timer"], refused: (value: boolean) => void) {
  let running = false;
  let cancel: (() => void) | undefined;
  function send() {
    cancel?.();
    cancel = running ? timer(REPORT_MS, send) : undefined;
    // Playback never depends on this. The next report corrects a lost one.
    port?.running?.(running).then(refused, () => {});
  }
  return (next: boolean) => {
    if (next === running) return;
    running = next;
    send();
  };
}
