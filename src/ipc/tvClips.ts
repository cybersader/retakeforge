import { hasDelayHost } from "./delayLoop";

/** `saved` is false if a change could not be stored, or if this screen may not change it. */
export interface TvClipsReply { allowed: boolean; saved: boolean; only_tv: boolean }
export interface TvClipsPort {
  read(): Promise<TvClipsReply>;
  set(allowed: boolean): Promise<TvClipsReply>;
}

export function parseTvClipsReply(v: unknown): TvClipsReply {
  const r = v as TvClipsReply | null;
  if (typeof r === "object" && r !== null && Object.keys(r).length === 3 &&
    [r.allowed, r.saved, r.only_tv].every(flag => typeof flag === "boolean")) return r;
  throw new TypeError("Invalid tv_clips_step reply");
}

async function step(request: { op: "read" } | { op: "set"; allowed: boolean }) {
  if (!hasDelayHost()) throw new Error("This setting requires the desktop app.");
  const { invoke } = await import("@tauri-apps/api/core");
  return parseTvClipsReply(await invoke("tv_clips_step", { request }));
}
export const tvClipsPortLive: TvClipsPort = {
  read: () => step({ op: "read" }),
  set: allowed => step({ op: "set", allowed }),
};
