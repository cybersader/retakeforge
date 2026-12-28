import type { createCaptureWorld } from "../ipc/delayStageSim";

/** What the simulators remember from "before", so a demo can start without anybody pressing Play. */
export const DEMO_DELAY = { delaySeconds: "12" };

/** Presses "Same as before" and lets the time pass. `since` is how long ago the moment was held then, so all of it can be looked back at. */
export async function startSame(button: HTMLButtonElement, world: Pick<ReturnType<typeof createCaptureWorld>, "getState" | "advance">, current = () => true, since = 24_000) {
  button.click();
  for (let i = 0; i < 100 && current(); i++) {
    if (world.getState().anchorSeq) return world.advance(Math.max(since, world.getState().configuredDelayMs + 12_000));
    await new Promise(done => setTimeout(done, 40));
  }
}
export const sameButton = (root: ParentNode | undefined) => root?.querySelector<HTMLButtonElement>('[data-rf-same="true"]:not(:disabled)') ?? undefined;
