import { listen } from "@tauri-apps/api/event";

/** Everything that has to be gone from the page the moment the screens may have changed. */
const waiting = new Set<() => void>();
let heard = false;

/** The system says that a screen was added, removed or moved, or that the window is on another one now. */
export function screensChanged() {
  for (const run of [...waiting]) run();
}
/** Calls `run` right after the desktop side heard of it. The desktop side has already stopped sending by then. */
export function onScreensChanged(run: () => void) {
  if (!heard && typeof window !== "undefined" && "__TAURI_INTERNALS__" in window) {
    heard = true;
    void listen("delay:screens_changed", screensChanged).catch(() => { heard = false; });
  }
  waiting.add(run);
  return () => { waiting.delete(run); };
}
