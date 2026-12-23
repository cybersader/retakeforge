import { parseCaptureReply, parseCaptureRequest, type CaptureReply, type CaptureRequest } from "../types/capture";
import { hasDelayHost } from "./delayLoop";

export interface CapturePort {
  step(request: CaptureRequest): Promise<CaptureReply>;
}

export const capturePortLive: CapturePort = {
  async step(request) {
    if (!hasDelayHost()) throw new Error("Camera setup requires the desktop app.");
    const { invoke } = await import("@tauri-apps/api/core");
    parseCaptureRequest(request);
    return parseCaptureReply(await invoke<CaptureReply>("capture_step", { request }));
  },
};
