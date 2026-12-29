import { createSignal } from "solid-js";
import { hasTauri } from "./globalKeymap";

/** How far Rewind goes back, in seconds. The backend uses the same setting; this is for the words. */
const [rewindSeconds, setRewindSeconds] = createSignal(10);
export { rewindSeconds };

/** Take the number from the settings as they were loaded or saved. */
export function noteRewindSeconds(settings: Record<string, unknown> | undefined): void {
  const seconds = Number(settings?.default_rewind_seconds);
  if (seconds > 0) setRewindSeconds(seconds);
}

export async function loadRewindSeconds(): Promise<void> {
  if (!hasTauri()) return;
  try {
    const { invoke } = await import("@tauri-apps/api/core");
    noteRewindSeconds(await invoke<Record<string, unknown>>("get_settings"));
  } catch (error) {
    console.warn("get_settings failed:", error);
  }
}

export const rewindLabel = (seconds: number) => `Rewind ${seconds} s`;
/** A cut is only possible at a keyframe, so the hint never promises the exact second. */
export const rewindHint = (seconds: number) =>
  `Leave out the last ${seconds} seconds, or a little more, and go on recording`;
