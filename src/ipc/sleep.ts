import { hasDelayHost } from "./delayLoop";

/** Where the picture is shown. `shared` is a mirrored TV. Otherwise it is a private Desk screen. */
export interface DisplayEvidence { shared: boolean; id: string }
/** `slept_ms` grows only while the computer sleeps, never while the app is paused, hidden or covered. */
export interface SleepReply { awake_ms: number; slept_ms: number; minimized: boolean; display: DisplayEvidence | null }
export interface SleepPort {
  read(): Promise<SleepReply>;
  /** Live Delay runs, or it does not. True if this computer refused to keep the screen on for it. */
  running?(on: boolean): Promise<boolean>;
}

const ms = (v: unknown): v is number => typeof v === "number" && Number.isSafeInteger(v) && v >= 0;
export function parseSleepReply(v: unknown): SleepReply {
  const r = v as SleepReply | null;
  if (typeof r === "object" && r !== null && ms(r.awake_ms) && ms(r.slept_ms) && typeof r.minimized === "boolean" &&
    (r.display === null || (typeof r.display === "object" && typeof r.display.shared === "boolean" &&
      typeof r.display.id === "string" && r.display.id.length > 0))) return r;
  throw new TypeError("Invalid sleep_status reply");
}

export const sleepPortLive: SleepPort = {
  async read() {
    if (!hasDelayHost()) throw new Error("Sleep status requires the desktop app.");
    const { invoke } = await import("@tauri-apps/api/core");
    return parseSleepReply(await invoke("sleep_status"));
  },
  async running(on) {
    if (!hasDelayHost()) return false;
    const { invoke } = await import("@tauri-apps/api/core");
    return await invoke("stage_running", { running: on }) === true;
  },
};
