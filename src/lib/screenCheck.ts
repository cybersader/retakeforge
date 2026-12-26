import { createSignal } from "solid-js";
import type { ReviewPort } from "../ipc/review";
import type { ReviewReply } from "../types/review";

/** Without a clear answer for this long, the screen no longer counts as private. */
export const UNCLEAR_MS = 3000;
const ASK_AGAIN_MS = 100;
const unclear: ReviewReply = { kind: "rejected", code: "denied", message: "This screen could not be checked." };

/**
 * Every question about the screen goes through here. The computer answers one at a time, so whoever asks
 * meanwhile gets the same answer. "Busy" says nothing about the screen: ask again, and let everyone keep what
 * they knew until there is an answer.
 */
export function createScreenCheck(port: ReviewPort) {
  const [onlyTv, setOnlyTv] = createSignal(false);
  let running: Promise<ReviewReply> | undefined;

  function within<T>(ms: number, work?: Promise<T>): Promise<T | undefined> {
    return new Promise(done => {
      const timer = setTimeout(done, ms, undefined);
      work?.then(value => { clearTimeout(timer); done(value); });
    });
  }
  async function ask(): Promise<ReviewReply> {
    const end = performance.now() + UNCLEAR_MS;
    for (;;) {
      const left = end - performance.now();
      if (left <= 0) return unclear;
      const reply = await within(left, port.step({ op: "describe" }).catch(() => undefined));
      if (reply && !(reply.kind === "rejected" && reply.code === "busy")) return reply;
      await within(Math.min(ASK_AGAIN_MS, left));
    }
  }
  return {
    /** A TV is the only screen, also while Live Delay plays or the clips are allowed. */
    onlyTv,
    /** The screen may be another one now. An answer that is still on its way counts for nobody who asks from here on. */
    forget() { running = undefined; },
    step(request: Parameters<ReviewPort["step"]>[0]): Promise<ReviewReply> {
      if (request.op !== "describe") return port.step(request);
      if (running) return running;
      const mine: Promise<ReviewReply> = ask().then(reply => {
        if (running === mine) {
          running = undefined;
          if (reply.kind === "ready" || reply.kind === "blocked") setOnlyTv(reply.only_tv);
        }
        return reply;
      });
      running = mine;
      return mine;
    },
  };
}
