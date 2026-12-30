import { createSignal, onCleanup, onMount, type Accessor } from "solid-js";
import { hasTauri } from "./globalKeymap";
import { log } from "../logger";
import { sanitizeLogError } from "./failureMessages";

/** Live OBS state returned by the existing OBS WebSocket IPC. */
export interface ObsStatus {
  connected: boolean;
  streaming: boolean;
  recording: boolean;
  virtual_cam: boolean;
  error?: string | null;
}

export type ObsResource = "stream" | "record" | "vcam";
export type ObsOperation = "start" | "stop" | "toggle";
export type ObsActionResult = "changed" | "noop" | "dropped";

/** Scene names + current program scene (obs_list_scenes). */
export interface ObsSceneList {
  scenes: string[];
  current: string | null;
}

export const OFFLINE_OBS_STATUS: ObsStatus = {
  connected: false,
  streaming: false,
  recording: false,
  virtual_cam: false,
};

const PW_KEY = "rf-obs-password";
const DEFAULT_RECONCILE_DELAYS_MS = [0, 250, 750, 1500] as const;

const STATUS_FIELD: Record<ObsResource, keyof Pick<ObsStatus, "streaming" | "recording" | "virtual_cam">> = {
  stream: "streaming",
  record: "recording",
  vcam: "virtual_cam",
};

const RESOURCE_LABEL: Record<ObsResource, string> = {
  stream: "streaming",
  record: "recording",
  vcam: "virtual camera",
};

const MUTATION_COMMAND: Record<ObsResource, Record<"start" | "stop", string>> = {
  stream: { start: "obs_start_stream", stop: "obs_stop_stream" },
  record: { start: "obs_start_record", stop: "obs_stop_record" },
  vcam: { start: "obs_start_virtual_cam", stop: "obs_stop_virtual_cam" },
};

export interface ObsControlClient {
  status(password: string | null): Promise<ObsStatus>;
  mutate(command: string, password: string | null): Promise<void>;
  launch(): Promise<string>;
  getCustomPath?(): Promise<string | null>;
  pickCustomPath?(): Promise<string | null>;
  clearCustomPath?(): Promise<void>;
  pointStreamToLocal(port: number, password: string | null): Promise<void>;
  listScenes(password: string | null): Promise<ObsSceneList>;
  switchScene(scene: string, password: string | null): Promise<void>;
}

const tauriObsClient: ObsControlClient = {
  async status(password) {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<ObsStatus>("obs_status", { password });
  },
  async mutate(command, password) {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke(command, { password });
  },
  async launch() {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<string>("obs_launch");
  },
  async getCustomPath() {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<string | null>("obs_get_custom_path");
  },
  async pickCustomPath() {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<string | null>("obs_pick_custom_path");
  },
  async clearCustomPath() {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("obs_clear_custom_path");
  },
  async pointStreamToLocal(port, password) {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("obs_point_stream_to_local", { port, password });
  },
  async listScenes(password) {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<ObsSceneList>("obs_list_scenes", { password });
  },
  async switchScene(scene, password) {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("obs_switch_scene", { scene, password });
  },
};

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function withTimeout<T>(promise: Promise<T>, timeoutMs: number, message: string): Promise<T> {
  if (timeoutMs <= 0) return promise;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<never>((_resolve, reject) => {
    timer = setTimeout(() => reject(new Error(message)), timeoutMs);
  });
  return Promise.race([promise, timeout]).finally(() => {
    if (timer) clearTimeout(timer);
  });
}

export interface ObsOperationControllerOptions {
  client: ObsControlClient;
  password: () => string | null;
  onStatus?: (status: ObsStatus, known: boolean) => void;
  onPending?: (resource: ObsResource, pending: boolean) => void;
  /** Fires when a resource starts or stops being held by an unsettled mutation. */
  onHold?: (resource: ObsResource, held: boolean) => void;
  onError?: (resource: ObsResource, error: string | null) => void;
  reconcileDelaysMs?: readonly number[];
  mutationTimeoutMs?: number;
  statusTimeoutMs?: number;
  sleep?: (ms: number) => Promise<void>;
}

interface ReconcileResult {
  confirmed: boolean;
  observedConnected: boolean;
  lastConnected?: ObsStatus;
}

/**
 * One mutation whose frontend wait expired while the request itself is still outstanding.
 * Identity matters: only the exact mutation that established a hold may release it, so a late
 * completion can never clear a hold that belongs to some newer operation.
 */
interface OutstandingMutation {
  resource: ObsResource;
  command: string;
  settled: boolean;
}

interface MutationOutcome {
  /** The frontend wait expired. The request is still outstanding and the resource is held. */
  timedOut: boolean;
  /** Set when the request itself settled with a failure inside the bounded wait. */
  error?: unknown;
}

/**
 * Serializes each OBS resource across button and command entry points. Every mutation starts
 * from a fresh status read and remains locked through bounded status reconciliation.
 *
 * The frontend wait is bounded; the request is not. A mutation that outlives its timeout keeps
 * its resource HELD until that exact request settles, because RetakeForge cannot cancel an OBS
 * WebSocket call it already issued. While a resource is held, neither a repeat nor the opposing
 * operation may run: OBS could still apply the outstanding change at any moment. A status read
 * that happens to show the requested value is not proof the outstanding request finished, and is
 * therefore never treated as cancellation. Settlement is the only thing that releases a hold,
 * and settlement alone is still not a state: the resource stays uncertain until a connected
 * status read ISSUED AFTER that settlement speaks for it. A read is evidence about the moment it
 * was sent, not the moment it answers, so every read carries its issue sequence and each
 * uncertain resource remembers the earliest sequence allowed to clear it.
 */
export class ObsOperationController {
  private current: ObsStatus = OFFLINE_OBS_STATUS;
  private known = false;
  private readonly pendingResources = new Set<ObsResource>();
  /** Resource -> earliest status-read issue sequence permitted to clear its uncertainty. */
  private readonly uncertainResources = new Map<ObsResource, number>();
  private readonly outstandingMutations = new Map<ObsResource, OutstandingMutation>();
  /**
   * Resource -> the boolean state the most recent un-dismissed request asked for. This is
   * presentation bookkeeping only: when a plain status read later shows the resource in the
   * requested state, that is the user having fixed it in OBS, so the failure copy may retire.
   * It never gates holds or uncertainty.
   */
  private readonly lastRequestedTargets = new Map<ObsResource, boolean>();
  /** Monotonic stamp assigned when a status read is ISSUED, not when it answers. */
  private statusSequence = 0;
  private refreshInFlight: Promise<ObsStatus> | undefined;
  private readonly delays: readonly number[];
  private readonly sleep: (ms: number) => Promise<void>;
  private readonly mutationTimeoutMs: number;
  private readonly statusTimeoutMs: number;

  constructor(private readonly options: ObsOperationControllerOptions) {
    this.delays = options.reconcileDelaysMs ?? DEFAULT_RECONCILE_DELAYS_MS;
    this.mutationTimeoutMs = options.mutationTimeoutMs ?? 8000;
    this.statusTimeoutMs = options.statusTimeoutMs ?? 4000;
    this.sleep = options.sleep ?? ((ms) => new Promise((resolve) => setTimeout(resolve, ms)));
  }

  status(): ObsStatus {
    return this.current;
  }

  statusKnown(): boolean {
    return this.known;
  }

  pending(resource: ObsResource): boolean {
    return this.pendingResources.has(resource);
  }

  /** True while an already-issued mutation for this resource has not settled yet. */
  held(resource: ObsResource): boolean {
    return this.outstandingMutations.has(resource);
  }

  heldReason(resource: ObsResource): string | null {
    const outstanding = this.outstandingMutations.get(resource);
    if (!outstanding) return null;
    return `OBS has not answered ${outstanding.command} yet, so the ${RESOURCE_LABEL[resource]} state is not settled`;
  }

  /** Not safe to act on: either an outstanding request or an unconfirmed settled one. */
  uncertain(resource: ObsResource): boolean {
    return this.outstandingMutations.has(resource) || this.uncertainResources.has(resource);
  }

  /** An uncertain resource may only be cleared by a read issued after this call. */
  private markUncertain(resource: ObsResource): void {
    this.uncertainResources.set(resource, this.statusSequence + 1);
  }

  /**
   * Drop the recorded target for a resource (or all of them) so an error the user explicitly
   * dismissed is not resurrected by the next status read landing on the wanted state.
   */
  forgetTarget(resource?: ObsResource): void {
    if (resource === undefined) this.lastRequestedTargets.clear();
    else this.lastRequestedTargets.delete(resource);
  }

  private clearUncertain(resource: ObsResource): void {
    this.uncertainResources.delete(resource);
  }

  async refresh(): Promise<ObsStatus> {
    if (this.refreshInFlight) return this.refreshInFlight;
    const sequence = ++this.statusSequence;
    const operation = withTimeout(
      this.options.client.status(this.options.password()),
      this.statusTimeoutMs,
      "Timed out while checking OBS status",
    )
      .then((next) => {
        this.current = next;
        this.known = true;
        if (next.connected) {
          // A connected read settles uncertainty only for resources with nothing outstanding.
          // A held resource is excluded structurally: it is never in `uncertainResources`, and
          // this guard keeps that true even if the maps are ever populated in another order.
          for (const [resource, since] of [...this.uncertainResources]) {
            if (this.outstandingMutations.has(resource)) continue;
            // This read was already in flight when the resource became uncertain, so it
            // describes the state BEFORE that change and cannot speak to it.
            if (sequence < since) continue;
            this.clearUncertain(resource);
            this.options.onError?.(resource, null);
          }
        }
        this.options.onStatus?.(next, true);
        // A resource whose request is over and whose failure text is still on screen can be
        // cleared by OBS itself: if a plain read now shows the state the user asked for, the
        // user reached it on the OBS side and the failure block is stale presentation, not a
        // live fact. The same issue-sequence guard as the uncertainty loop applies: a read
        // issued before the change cannot speak for it. This clears the TEXT only; it never
        // gates holds, and where uncertainty exists it settles through the same evidence
        // rules as any other change.
        for (const [resource, wanted] of [...this.lastRequestedTargets]) {
          if (this.outstandingMutations.has(resource)) continue;
          if (this.pendingResources.has(resource)) continue;
          if (next[STATUS_FIELD[resource]] !== wanted) continue;
          const since = this.uncertainResources.get(resource);
          if (since !== undefined && sequence < since) continue;
          this.lastRequestedTargets.delete(resource);
          this.clearUncertain(resource);
          this.options.onError?.(resource, null);
        }
        return next;
      })
      .catch((error) => {
        const next = { ...OFFLINE_OBS_STATUS, error: errorText(error) };
        this.current = next;
        this.known = true;
        this.options.onStatus?.(next, true);
        throw error;
      })
      .finally(() => {
        this.refreshInFlight = undefined;
      });
    this.refreshInFlight = operation;
    return operation;
  }

  async request(resource: ObsResource, operation: ObsOperation): Promise<ObsActionResult> {
    if (this.pendingResources.has(resource)) return "dropped";
    const blocked = this.heldReason(resource);
    if (blocked) {
      // Repeats and opposing commands alike: the earlier request may still land.
      this.options.onError?.(resource, blocked);
      return "dropped";
    }
    this.setPending(resource, true);
    this.options.onError?.(resource, null);
    let loggedFailure = false;

    try {
      const before = await this.refreshForAction(resource);
      const field = STATUS_FIELD[resource];
      const current = before[field];
      const target = operation === "toggle" ? !current : operation === "start";
      if (operation !== "toggle" && current === target) return "noop";
      this.lastRequestedTargets.set(resource, target);

      const command = MUTATION_COMMAND[resource][target ? "start" : "stop"];
      const startedAt = typeof performance !== "undefined" ? performance.now() : Date.now();
      log.info("obs", `action ${command}`);
      const mutation = await this.runTrackedMutation(resource, command, () =>
        this.options.client.mutate(command, this.options.password()),
      );
      if (mutation.timedOut) {
        // Do not reconcile: with the request still outstanding, no status read can settle this.
        const reason = `Timed out while changing OBS ${RESOURCE_LABEL[resource]}. ${command} is still outstanding.`;
        this.options.onError?.(resource, reason);
        loggedFailure = true;
        log.warn("obs", "OBS command did not finish in time", {
          command,
          error: "timeout",
        });
        throw new Error(reason);
      }
      const mutationError = mutation.error;

      const reconciliation = await this.reconcile(resource, target);
      if (reconciliation.confirmed) {
        this.lastRequestedTargets.delete(resource);
        const elapsed = Math.round((typeof performance !== "undefined" ? performance.now() : Date.now()) - startedAt);
        log.info("obs", `${command} confirmed (${elapsed}ms)`);
        return "changed";
      }

      if (!reconciliation.observedConnected) this.markUncertain(resource);
      const reason = mutationError
        ? errorText(mutationError)
        : reconciliation.observedConnected
          ? `OBS did not reach the requested ${RESOURCE_LABEL[resource]} state`
          : `OBS did not confirm the requested ${RESOURCE_LABEL[resource]} state`;
      this.options.onError?.(resource, reason);
      loggedFailure = true;
      log.warn("obs", "OBS command not applied", {
        command,
        error: sanitizeLogError(reason),
      });
      throw new Error(reason);
    } catch (error) {
      const reason = errorText(error);
      this.options.onError?.(resource, reason);
      if (!loggedFailure) {
        log.warn("obs", "OBS command not applied", {
          command: `obs_${operation}_${resource}`,
          error: sanitizeLogError(reason),
        });
      }
      throw error;
    } finally {
      this.setPending(resource, false);
    }
  }

  /** Run the existing explicit "Point OBS here" stream action under the same stream lock. */
  async pointStreamToLocal(port: number): Promise<ObsActionResult> {
    const resource: ObsResource = "stream";
    if (this.pendingResources.has(resource)) return "dropped";
    const blocked = this.heldReason(resource);
    if (blocked) {
      this.options.onError?.(resource, blocked);
      return "dropped";
    }
    this.setPending(resource, true);
    this.options.onError?.(resource, null);
    try {
      await this.refreshForAction(resource);
      this.lastRequestedTargets.set(resource, true);
      const mutation = await this.runTrackedMutation(resource, "obs_point_stream_to_local", () =>
        this.options.client.pointStreamToLocal(port, this.options.password()),
      );
      if (mutation.timedOut) {
        const reason =
          "Timed out while pointing OBS at RetakeForge. The destination change is still outstanding.";
        this.options.onError?.(resource, reason);
        throw new Error(reason);
      }
      const mutationError = mutation.error;
      const reconciliation = await this.reconcile(resource, true);
      if (reconciliation.confirmed) {
        this.lastRequestedTargets.delete(resource);
        return "changed";
      }
      if (!reconciliation.observedConnected) this.markUncertain(resource);
      const reason = mutationError
        ? errorText(mutationError)
        : reconciliation.observedConnected
          ? "OBS did not start streaming to RetakeForge"
          : "OBS did not confirm the stream destination change";
      this.options.onError?.(resource, reason);
      log.warn("obs", "OBS stream destination not updated", {
        command: "obs_point_stream_to_local",
        error: sanitizeLogError(reason),
      });
      throw new Error(reason);
    } catch (error) {
      const reason = errorText(error);
      this.options.onError?.(resource, reason);
      log.warn("obs", "OBS stream destination not updated", {
        command: "obs_point_stream_to_local",
        error: sanitizeLogError(reason),
      });
      throw error;
    } finally {
      this.setPending(resource, false);
    }
  }

  /**
   * Issue one OBS mutation and wait for it for a bounded time without ever losing the request.
   * The timeout ends the WAIT, never the request: when it fires, the resource is held against
   * this exact promise and only that promise's settlement can release it.
   */
  private async runTrackedMutation(
    resource: ObsResource,
    command: string,
    invoke: () => Promise<void>,
  ): Promise<MutationOutcome> {
    const record: OutstandingMutation = { resource, command, settled: false };
    let failure: { error: unknown } | undefined;
    const settlement = invoke().then(
      () => {
        record.settled = true;
        this.releaseOutstanding(record);
      },
      (error) => {
        record.settled = true;
        failure = { error };
        this.releaseOutstanding(record);
      },
    );

    if (this.mutationTimeoutMs <= 0) {
      await settlement;
      return { timedOut: false, error: failure?.error };
    }

    let timer: ReturnType<typeof setTimeout> | undefined;
    const expiry = new Promise<boolean>((resolve) => {
      timer = setTimeout(() => resolve(true), this.mutationTimeoutMs);
    });
    const expired = await Promise.race([settlement.then(() => false), expiry]);
    if (timer) clearTimeout(timer);
    // Re-check settlement: the request may have landed in the same turn the timer fired, and a
    // settled request must never be recorded as outstanding.
    if (!expired || record.settled) return { timedOut: false, error: failure?.error };

    this.outstandingMutations.set(resource, record);
    this.clearUncertain(resource);
    this.options.onHold?.(resource, true);
    return { timedOut: true };
  }

  /** Only the mutation that established a hold may release it. */
  private releaseOutstanding(record: OutstandingMutation): void {
    if (this.outstandingMutations.get(record.resource) !== record) return;
    this.outstandingMutations.delete(record.resource);
    // Settlement restores the right to read state, not knowledge of it: a connected status read
    // is now legitimate evidence, so stay uncertain until one arrives.
    this.markUncertain(record.resource);
    this.options.onHold?.(record.resource, false);
    // Issue the recovery read promptly rather than waiting for the next poll. It must be a NEW
    // read: a poll already in flight was sent while the request was outstanding, so its answer
    // predates the change. The issue-sequence guard in refresh() enforces that regardless of
    // which read answers first; chaining past the in-flight one just gets the answer sooner.
    const inFlight = this.refreshInFlight;
    const fresh = inFlight ? inFlight.then(() => this.refresh(), () => this.refresh()) : this.refresh();
    void fresh.catch(() => undefined);
  }

  private async refreshForAction(resource: ObsResource): Promise<ObsStatus> {
    let next: ObsStatus;
    try {
      next = await this.refresh();
    } catch (error) {
      throw new Error(`Could not refresh OBS ${RESOURCE_LABEL[resource]} state: ${errorText(error)}`);
    }
    if (!next.connected) {
      throw new Error(next.error || "OBS WebSocket is not connected");
    }
    return next;
  }

  private async reconcile(resource: ObsResource, target: boolean): Promise<ReconcileResult> {
    const field = STATUS_FIELD[resource];
    let observedConnected = false;
    let lastConnected: ObsStatus | undefined;
    for (const delay of this.delays) {
      if (delay > 0) await this.sleep(delay);
      try {
        const next = await this.refresh();
        if (!next.connected) continue;
        observedConnected = true;
        lastConnected = next;
        if (next[field] === target) {
          this.clearUncertain(resource);
          this.options.onError?.(resource, null);
          return { confirmed: true, observedConnected: true, lastConnected: next };
        }
      } catch {
        // A later bounded attempt may still establish the result.
      }
    }
    return { confirmed: false, observedConnected, lastConnected };
  }

  private setPending(resource: ObsResource, pending: boolean): void {
    if (pending) this.pendingResources.add(resource);
    else this.pendingResources.delete(resource);
    this.options.onPending?.(resource, pending);
  }
}

export interface ObsCommandStatus {
  available: boolean;
  reason?: string;
}

export interface ObsControlApi {
  status: Accessor<ObsStatus>;
  statusKnown: Accessor<boolean>;
  password: Accessor<string>;
  setPassword: (password: string) => void;
  path: Accessor<string>;
  choosePath: () => Promise<void>;
  clearPath: () => Promise<void>;
  pending: (resource: ObsResource) => boolean;
  uncertain: (resource: ObsResource) => boolean;
  actionError: (resource?: ObsResource) => string | null;
  /** Remove the failure text (one resource, or all when no arg) without mutating anything. */
  dismissError: (resource?: ObsResource) => void;
  commandStatus: (resource: ObsResource) => ObsCommandStatus;
  launch: () => Promise<void>;
  refresh: () => Promise<ObsStatus>;
  startStream: () => Promise<ObsActionResult>;
  stopStream: () => Promise<ObsActionResult>;
  toggleStream: () => Promise<ObsActionResult>;
  startRecord: () => Promise<ObsActionResult>;
  stopRecord: () => Promise<ObsActionResult>;
  toggleRecord: () => Promise<ObsActionResult>;
  startVirtualCam: () => Promise<ObsActionResult>;
  stopVirtualCam: () => Promise<ObsActionResult>;
  toggleVirtualCam: () => Promise<ObsActionResult>;
  pointStreamToLocal: (port: number) => Promise<ObsActionResult>;
  /** Current OBS scene names, refreshed with the status poll (empty while disconnected). */
  scenes: Accessor<string[]>;
  /** Current program scene name, or null while disconnected/unknown. */
  currentScene: Accessor<string | null>;
  switchScene: (scene: string) => Promise<ObsActionResult>;
  /** True while a deliberate scene switch is in flight (drives slot busy states). */
  sceneSwitchPending: Accessor<boolean>;
}

export interface CreateObsControlOptions {
  client?: ObsControlClient;
  intervalMs?: number;
  reconcileDelaysMs?: readonly number[];
  mutationTimeoutMs?: number;
  statusTimeoutMs?: number;
  sleep?: (ms: number) => Promise<void>;
  desktopAvailable?: () => boolean;
}

function readStored(key: string): string {
  try {
    return typeof localStorage !== "undefined" ? localStorage.getItem(key) || "" : "";
  } catch {
    return "";
  }
}

/** Create the one provider-owned OBS status/poll/control instance. */
export function createObsControl(options: CreateObsControlOptions = {}): ObsControlApi {
  const client = options.client ?? tauriObsClient;
  const desktopAvailable = options.desktopAvailable ?? hasTauri;
  const [status, setStatus] = createSignal<ObsStatus>(OFFLINE_OBS_STATUS);
  const [statusKnown, setStatusKnown] = createSignal(false);
  const [password, setPasswordSignal] = createSignal(readStored(PW_KEY));
  const [path, setPathSignal] = createSignal("");
  const [pendingVersion, setPendingVersion] = createSignal(0);
  const [errors, setErrors] = createSignal<Partial<Record<ObsResource, string>>>({});
  const [controlError, setControlError] = createSignal<string | null>(null);
  const [scenes, setScenes] = createSignal<string[]>([]);
  const [currentScene, setCurrentScene] = createSignal<string | null>(null);
  const [sceneSwitchPending, setSceneSwitchPending] = createSignal(false);

  const setPassword = (next: string) => {
    setPasswordSignal(next);
    try {
      localStorage.setItem(PW_KEY, next);
    } catch {
      // Storage is optional in restricted webviews and tests.
    }
  };
  const choosePath = async () => {
    if (!desktopAvailable() || !client.pickCustomPath) return;
    setControlError(null);
    try {
      const picked = await client.pickCustomPath();
      if (picked) {
        setPathSignal(picked);
        setStatus((current) => ({ ...current, error: null }));
      }
    } catch (error) {
      const reason = errorText(error);
      log.warn("obs", "OBS executable path not updated", {
        command: "obs_pick_custom_path",
        error: sanitizeLogError(reason),
      });
      setControlError(reason);
      setStatus((current) => ({ ...current, error: reason }));
    }
  };
  const clearPath = async () => {
    if (!desktopAvailable() || !client.clearCustomPath) return;
    setControlError(null);
    try {
      await client.clearCustomPath();
      setPathSignal("");
      setStatus((current) => ({ ...current, error: null }));
    } catch (error) {
      const reason = errorText(error);
      log.warn("obs", "OBS executable path not cleared", {
        command: "obs_clear_custom_path",
        error: sanitizeLogError(reason),
      });
      setControlError(reason);
      setStatus((current) => ({ ...current, error: reason }));
    }
  };

  const controller = new ObsOperationController({
    client,
    password: () => password() || null,
    onStatus: (next, known) => {
      setStatus(next);
      setStatusKnown(known);
      // Piggyback the scene list on each confirmed status read. One extra WS round trip per
      // poll while connected keeps the scene slots (hotkeys, chip popover) current with OBS,
      // whose scene set changes independently of us. Failure leaves the last known list.
      if (next.connected) {
        void client
          .listScenes(password() || null)
          .then((list) => {
            setScenes(list.scenes);
            setCurrentScene(list.current);
          })
          .catch(() => undefined);
      } else {
        setScenes([]);
        setCurrentScene(null);
      }
    },
    onPending: () => setPendingVersion((version) => version + 1),
    onHold: () => setPendingVersion((version) => version + 1),
    onError: (resource, error) => {
      setErrors((current) => {
        const next = { ...current };
        if (error) next[resource] = error;
        else delete next[resource];
        return next;
      });
    },
    reconcileDelaysMs: options.reconcileDelaysMs,
    mutationTimeoutMs: options.mutationTimeoutMs,
    statusTimeoutMs: options.statusTimeoutMs,
    sleep: options.sleep,
  });

  const pending = (resource: ObsResource) => {
    pendingVersion();
    return controller.pending(resource);
  };
  const uncertain = (resource: ObsResource) => {
    status();
    pendingVersion();
    return controller.uncertain(resource);
  };
  const actionError = (resource?: ObsResource) => {
    const current = errors();
    if (resource) return current[resource] ?? null;
    return current.stream ?? current.record ?? current.vcam ?? controlError() ?? null;
  };
  const dismissError = (resource?: ObsResource) => {
    if (resource === undefined) setControlError(null);
    setErrors((current) => {
      if (resource === undefined) return Object.keys(current).length === 0 ? current : {};
      if (!(resource in current)) return current;
      const next = { ...current };
      delete next[resource];
      return next;
    });
    controller.forgetTarget(resource);
  };
  const held = (resource: ObsResource) => {
    status();
    pendingVersion();
    return controller.heldReason(resource);
  };
  const commandStatus = (resource: ObsResource): ObsCommandStatus => {
    if (!desktopAvailable()) return { available: false, reason: "OBS controls require the RetakeForge desktop app" };
    if (pending(resource)) return { available: false, reason: `An OBS ${RESOURCE_LABEL[resource]} change is still pending` };
    // An outstanding request is reported as outstanding, not as a generic unconfirmed state:
    // the difference is whether RetakeForge is still waiting on OBS or merely unsure of it.
    const outstanding = held(resource);
    if (outstanding) return { available: false, reason: outstanding };
    if (uncertain(resource)) return { available: false, reason: `OBS ${RESOURCE_LABEL[resource]} state is awaiting confirmation` };
    if (!statusKnown()) return { available: false, reason: "Checking OBS connection" };
    const current = status();
    if (!current.connected) return { available: false, reason: current.error || "OBS WebSocket is not connected" };
    return { available: true };
  };

  let interval: ReturnType<typeof setInterval> | undefined;
  const delayedRefreshes = new Set<ReturnType<typeof setTimeout>>();
  const scheduleRefresh = (delay: number) => {
    const timer = setTimeout(() => {
      delayedRefreshes.delete(timer);
      void controller.refresh().catch(() => undefined);
    }, delay);
    delayedRefreshes.add(timer);
  };

  onMount(() => {
    if (!desktopAvailable()) return;
    void client.getCustomPath?.().then((saved) => setPathSignal(saved ?? "")).catch(() => undefined);
    void controller.refresh().catch(() => undefined);
    interval = setInterval(() => void controller.refresh().catch(() => undefined), options.intervalMs ?? 5000);
  });
  onCleanup(() => {
    if (interval) clearInterval(interval);
    for (const timer of delayedRefreshes) clearTimeout(timer);
    delayedRefreshes.clear();
  });

  const launch = async () => {
    if (!desktopAvailable()) return;
    setControlError(null);
    try {
      const where = await client.launch();
      setStatus((current) => ({
        ...current,
        error: `Launching OBS (${where}). Enable its WebSocket server if needed.`,
      }));
      scheduleRefresh(4000);
      scheduleRefresh(8000);
      scheduleRefresh(12000);
    } catch (error) {
      const reason = errorText(error);
      log.warn("obs", "OBS did not launch", {
        command: "obs_launch",
        error: sanitizeLogError(reason),
      });
      setControlError(reason);
      setStatus((current) => ({ ...current, error: reason }));
    }
  };

  // Deliberate scene switch, serialized in the backend by the shared mutation gate with
  // any in-flight monitor-follow actuation; the follow-up poll refreshes currentScene.
  const switchScene = async (scene: string): Promise<ObsActionResult> => {
    if (!desktopAvailable()) return "dropped";
    if (sceneSwitchPending()) return "noop";
    setSceneSwitchPending(true);
    setControlError(null);
    try {
      await client.switchScene(scene, password() || null);
      const current = status();
      if (!current.connected) {
        // Disconnected since the click: the switch either failed or raced the disconnect;
        // the next poll resolves which. Report changed only when OBS confirms via poll.
        return "noop";
      }
      setCurrentScene(scene);
      scheduleRefresh(250);
      return "changed";
    } catch (error) {
      const reason = errorText(error);
      log.warn("obs", "OBS scene not switched", {
        command: "obs_switch_scene",
        error: sanitizeLogError(reason),
      });
      setControlError(reason);
      setStatus((current) => ({ ...current, error: reason }));
      return "dropped";
    } finally {
      setSceneSwitchPending(false);
    }
  };

  return {
    status,
    statusKnown,
    password,
    setPassword,
    path,
    choosePath,
    clearPath,
    pending,
    uncertain,
    actionError,
    dismissError,
    commandStatus,
    launch,
    refresh: () => controller.refresh(),
    startStream: () => controller.request("stream", "start"),
    stopStream: () => controller.request("stream", "stop"),
    toggleStream: () => controller.request("stream", "toggle"),
    startRecord: () => controller.request("record", "start"),
    stopRecord: () => controller.request("record", "stop"),
    toggleRecord: () => controller.request("record", "toggle"),
    startVirtualCam: () => controller.request("vcam", "start"),
    stopVirtualCam: () => controller.request("vcam", "stop"),
    toggleVirtualCam: () => controller.request("vcam", "toggle"),
    pointStreamToLocal: (port) => controller.pointStreamToLocal(port),
    scenes,
    currentScene,
    switchScene,
    sceneSwitchPending,
  };
}
