import { createSignal } from "solid-js";
import { countLabel } from "./countLabel";
import { sanitizeLogError } from "./failureMessages";
import { hasTauri } from "./globalKeymap";
import { log } from "../logger";

/** How far Rewind goes back, in seconds. The backend uses the same setting; this is for the words. */
const [rewindSeconds, setRewindSeconds] = createSignal(10);
export { rewindSeconds };

const DEFAULT_SECONDS = 10;
const CHOICES = [5, 10, 15, 30];

/** The same rule as `seconds_of` in rewind.rs: a value that means nothing counts as the default. */
export function secondsOf(settings: Record<string, unknown> | undefined): number {
  const seconds = Number(settings?.default_rewind_seconds);
  return Number.isFinite(seconds) && seconds > 0 ? seconds : DEFAULT_SECONDS;
}

/** What the settings offer. Older versions could store other values, and the one in use is always shown. */
export function rewindChoices(current: number): number[] {
  return [...new Set([...CHOICES, current])].sort((a, b) => a - b);
}

/** Take the number from the settings as they were loaded or saved. */
export function noteRewindSeconds(settings: Record<string, unknown> | undefined): void {
  if (settings) setRewindSeconds(secondsOf(settings));
}

export async function loadRewindSeconds(): Promise<void> {
  if (!hasTauri()) return;
  try {
    const { invoke } = await import("@tauri-apps/api/core");
    noteRewindSeconds(await invoke<Record<string, unknown>>("get_settings"));
  } catch (error) {
    log.warn("settings", "Rewind duration not loaded; using default 10 s", {
      command: "get_settings",
      error: sanitizeLogError(error),
    });
  }
}

export const rewindLabel = (seconds: number) => `Rewind ${seconds} s`;
/** A cut is only possible at a keyframe, so the hint never promises the exact second. */
export const rewindHint = (seconds: number) =>
  `Leave out the last ${countLabel(seconds, "second")}, or a little more, and go on recording`;
