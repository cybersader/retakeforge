import { createSignal } from "solid-js";
import type { ReviewPort } from "../ipc/review";
import { deniesPrivateDisplay, type ReviewReply } from "../types/review";

/** Without a clear answer for this long, the screen no longer counts as private. */
export const UNCLEAR_MS = 3000;
const ASK_AGAIN_MS = 100;
const unclear: ReviewReply = { kind: "rejected", code: "denied", message: "This screen could not be checked." };

/**
 * Every question about the screen goes through here. The computer answers one at a time, so whoever asks
 * meanwhile gets the same answer. "Busy" says nothing about the screen: ask again, and let everyone keep what
 * they knew until there is an answer. Any other failure is an answer: the screen is not known to be private.
 */
export function createScreenCheck(port: ReviewPort) {
  const [onlyTv, setOnlyTv] = createSignal(false);
  let running: Promise<ReviewReply> | undefined;
  /** Counts the changes after which an older answer is worth nothing. */
  let changes = 0;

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
      const before = changes;
      const reply = await within(left, port.step({ op: "describe" }).catch(() => unclear));
      if (before !== changes) continue;
      if (reply && !(reply.kind === "rejected" && reply.code === "busy")) return reply;
      await within(Math.min(ASK_AGAIN_MS, end - performance.now()));
    }
  }
  return {
    /** A TV is the only screen, also while Live Delay plays or the clips are allowed. */
    onlyTv,
    /** The screen or the setting changed. Everyone who waits gets an answer to a question asked after this. */
    forget() { changes++; },
    step(request: Parameters<ReviewPort["step"]>[0]): Promise<ReviewReply> {
      if (request.op !== "describe") return port.step(request);
      return running ??= ask().then(reply => {
        running = undefined;
        // A mirrored or unclear screen says nothing new about this, and is not private anyway.
        if ("only_tv" in reply && !deniesPrivateDisplay(reply)) setOnlyTv(reply.only_tv);
        return reply;
      });
    },
  };
}
