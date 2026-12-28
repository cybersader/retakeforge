import type { createCaptureWorld } from "../ipc/delayStageSim";

/** What the simulators remember from "before", so a demo can start without anybody pressing Play. */
export const DEMO_DELAY = { delaySeconds: "12" };

/** Presses "Same as before" and lets the time pass, with 12 more seconds to look back at. */
export async function startSame(button: HTMLButtonElement, world: Pick<ReturnType<typeof createCaptureWorld>, "getState" | "advance">, current = () => true) {
  button.click();
  for (let i = 0; i < 100 && current(); i++) {
    if (world.getState().anchorSeq) return world.advance(world.getState().configuredDelayMs + 12_000);
    await new Promise(done => setTimeout(done, 40));
  }
}
export const sameButton = (root: ParentNode | undefined) => root?.querySelector<HTMLButtonElement>('[data-rf-same="true"]:not(:disabled)') ?? undefined;
