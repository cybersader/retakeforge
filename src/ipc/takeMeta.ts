import { parseMetaReply, parseMetaRequest, type MetaReply, type MetaRequest } from "../types/takeMeta";

export interface MetaPort {
  step(request: MetaRequest): Promise<MetaReply>;
}

export const metaPortLive: MetaPort = {
  async step(request) {
    parseMetaRequest(request);
    if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) {
      return { kind: "disabled", reason: "not_pilot" };
    }
    const { invoke } = await import("@tauri-apps/api/core");
    let reply: unknown;
    try {
      reply = await invoke("meta_step", { request });
    } catch (error) {
      if (/command ["'`]?meta_step["'`]? not found/i.test(String(error))) {
        return { kind: "disabled", reason: "not_pilot" };
      }
      throw error;
    }
    return parseMetaReply(reply);
  },
};
