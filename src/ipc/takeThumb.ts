import { invoke } from "@tauri-apps/api/core";
import { parseThumbReply, parseThumbRequest, type ThumbReply, type ThumbRequest } from "../types/takeThumb";

export interface ThumbPort {
  step(request: ThumbRequest): Promise<ThumbReply>;
}

export const thumbPortLive: ThumbPort = {
  async step(request) {
    try {
      return parseThumbReply(await invoke("review_thumb_step", { request: parseThumbRequest(request) }));
    } catch (error) {
      if (typeof error === "string" && /unknown command|not found/i.test(error)) {
        return { kind: "disabled", reason: "not_pilot" };
      }
      throw error;
    }
  },
};
