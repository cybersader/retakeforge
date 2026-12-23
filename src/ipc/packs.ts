import { parsePackReply, parsePackRequest, type PackReply, type PackRequest } from "../types/packs";

export interface PackPort {
  step(request: PackRequest): Promise<PackReply>;
}

export const packPortLive: PackPort = {
  async step(request) {
    parsePackRequest(request);
    if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) {
      return { kind: "disabled", reason: "not_pilot" };
    }
    const { invoke } = await import("@tauri-apps/api/core");
    return parsePackReply(await invoke("pack_step", { request }));
  },
};
