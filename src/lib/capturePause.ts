/**
 * One capture pause/resume coordinator shared by buttons, in-app commands, and OS-global
 * commands. Explicit pause/resume requests are idempotent. Opposing requests that arrive
 * while an invoke is pending are coalesced to the latest desired state and executed in order.
 */
import { createSignal } from "solid-js";
import { hasTauri } from "./globalKeymap";
import { log } from "../logger";
import { sanitizeLogError } from "./failureMessages";

export type CapturePauseInvoke = (paused: boolean) => Promise<void>;

interface CapturePauseControllerOptions {
  invoke: CapturePauseInvoke;
  onOptimistic: (paused: boolean) => void;
  onFailure: (error: unknown) => void;
}

/** Pure async coordinator; exported so pending/idempotence/failure behavior is testable. */
export class CapturePauseController {
  private desired: boolean | undefined;
  private active: boolean | undefined;
  private running: Promise<void> | undefined;

  constructor(private readonly options: CapturePauseControllerOptions) {}

  waitSettled(): Promise<void> {
    return this.running ?? Promise.resolve();
  }

  request(targetPaused: boolean, currentPaused: boolean): Promise<void> {
    if (this.running) {
      const pendingTarget = this.desired ?? this.active;
      if (pendingTarget !== targetPaused) {
        this.desired = targetPaused;
        this.options.onOptimistic(targetPaused);
      }
      return this.running;
    }
    if (currentPaused === targetPaused) return Promise.resolve();

    this.desired = targetPaused;
    this.options.onOptimistic(targetPaused);
    const operation = this.drain(currentPaused)
      .catch((error) => {
        this.options.onFailure(error);
        throw error;
      })
      .finally(() => {
        if (this.running === operation) this.running = undefined;
      });
    this.running = operation;
    return operation;
  }

  private async drain(initialPaused: boolean): Promise<void> {
    let knownPaused: boolean | undefined = initialPaused;
    while (this.desired !== undefined) {
      const target = this.desired;
      this.desired = undefined;
      if (knownPaused === target) continue;
      this.active = target;
      try {
        await this.options.invoke(target);
        knownPaused = target;
      } catch (error) {
        // If an opposing request arrived while the failed operation was pending, continue
        // with that explicit idempotent operation. Otherwise surface the failure immediately.
        knownPaused = undefined;
        if (this.desired === undefined) throw error;
      } finally {
        this.active = undefined;
      }
    }
  }
}

const [pauseOverride, setPauseOverride] = createSignal<boolean | undefined>();
let expiry: ReturnType<typeof setTimeout> | undefined;

function setOptimistic(paused: boolean): void {
  setPauseOverride(paused);
  clearTimeout(expiry);
  expiry = setTimeout(() => setPauseOverride(undefined), 3000);
}

function clearOptimistic(): void {
  clearTimeout(expiry);
  setPauseOverride(undefined);
}

async function invokePause(paused: boolean): Promise<void> {
  log.info("action", paused ? "pause" : "resume");
  if (!hasTauri()) return;
  const { invoke } = await import("@tauri-apps/api/core");
  await (paused ? invoke("pause_buffer", { recordingOnly: true }) : invoke("resume_buffer"));
}

const controller = new CapturePauseController({
  invoke: invokePause,
  onOptimistic: setOptimistic,
  onFailure: (error) => {
    clearOptimistic();
    log.warn("action", "Capture pause state not changed", {
      command: "capture.pause",
      error: sanitizeLogError(error),
    });
  },
});

/** Effective paused state: optimistic target until backend truth catches up. */
export function effectivePaused(backendPaused: boolean): boolean {
  return pauseOverride() ?? backendPaused;
}

/** Clear the optimistic target once the backend poll confirms it. */
export function reconcilePauseOverride(backendPaused: boolean): void {
  if (pauseOverride() !== undefined && backendPaused === pauseOverride()) clearOptimistic();
}

/** Set capture pause state explicitly. Repeated requests for the effective state are no-ops. */
export function setCapturePaused(paused: boolean, currentPaused: boolean): Promise<void> {
  return controller.request(paused, currentPaused);
}

/** Wait for any in-flight pause/resume IPC to finish before acting on the new state. */
export function waitForPauseSettled(): Promise<void> {
  return controller.waitSettled();
}

/** Preserve the existing pause-toggle command over the same serialized coordinator. */
export function toggleCapturePause(currentPaused: boolean): Promise<void> {
  return setCapturePaused(!currentPaused, currentPaused);
}
