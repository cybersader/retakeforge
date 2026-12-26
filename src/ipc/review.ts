import { isHex, type Hex } from "../types/delayLoop";
import { parseReviewReply, parseReviewRequest, type ReviewReply, type ReviewRequest } from "../types/review";

export interface ReviewPort {
  step(request: ReviewRequest): Promise<ReviewReply>;
}

export const reviewPortLive: ReviewPort = {
  async step(request) {
    parseReviewRequest(request);
    const { invoke } = await import("@tauri-apps/api/core");
    let reply: unknown;
    try {
      reply = await invoke("review_step", { request });
    } catch (error) {
      if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window) ||
          /command ["'`]?review_step["'`]? not found/i.test(String(error))) {
        return { kind: "disabled", reason: "not_pilot", only_tv: false };
      }
      throw error;
    }
    return parseReviewReply(reply);
  },
};

// WebKitGTK can fetch rfcache grants but its media pipeline cannot open them directly.
export async function loadReviewClipBlob(url: string, expectedBytes: string, signal: AbortSignal,
  fetchImpl: (url: string, init: RequestInit) => Promise<Response> = fetch): Promise<Blob> {
  signal.throwIfAborted();
  const res = await fetchImpl(url, { method: "GET", cache: "no-store", credentials: "omit", redirect: "error", signal });
  if (!res.ok || res.headers.get("x-rf-proto") !== "1" ||
      res.headers.get("content-type")?.split(";", 1)[0].trim().toLowerCase() !== "video/mp4") {
    throw new Error("Invalid private media response");
  }
  const buf = await res.arrayBuffer();
  signal.throwIfAborted();
  if (!buf.byteLength || buf.byteLength > 17 * 1024 * 1024 || BigInt(buf.byteLength) !== BigInt(expectedBytes)) {
    throw new Error("Invalid private media length");
  }
  return new Blob([buf], { type: "video/mp4" });
}

export function reviewMediaUrl(mediaToken: Hex, takeId: Hex,
  windows = typeof navigator !== "undefined" && /Windows/i.test(navigator.userAgent)) {
  if (!isHex(mediaToken) || !isHex(takeId)) throw new Error("Invalid private media grant");
  const base = windows ? "http://rfcache.localhost" : "rfcache://localhost";
  return `${base}/review/v1/${mediaToken}/${takeId}`;
}
