import {
  parsePublicRemoteState,
  parseRemoteCommandEnvelope,
  type PublicRemoteState,
  type RemoteAck,
  type RemoteAction,
  type RemoteCommandEnvelope,
  type RemoteControlReply,
  type RemoteControlRequest,
  type RemoteSaveAction,
  type RemoteSaveStatus,
} from "../types/remote";
import type { ReplayRate } from "../types/delayLoop";

export interface RemoteHostPort {
  control(request: RemoteControlRequest): Promise<RemoteControlReply>;
  publishState(state: PublicRemoteState): Promise<void>;
  ackCommand(ack: RemoteAck): Promise<void>;
  reportSaveOutcome(status: RemoteSaveStatus): Promise<void>;
  onCommand(handler: (envelope: RemoteCommandEnvelope) => void): Promise<() => void> | (() => void);
}

export interface RemoteStageController {
  canControl(): boolean;
  /** The TV is only changing its picture, so a press can wait for it. */
  settling?(): boolean;
  /** A press is still on its way into Look-Back, and another one would replace it. */
  entryWaits?(): boolean;
  /** How often Back was pressed on the TV. It takes back a press that still waits. */
  backs?(): number;
  togglePause(): void;
  setPaused(paused: boolean): void;
  rewind10s(): void;
  setSpeed(speed: ReplayRate): void;
  returnLive(): void;
  saveFrozenIntent(intent: RemoteSaveAction): Promise<RemoteSaveStatus>;
}

export interface RemoteBridgeOptions {
  port: RemoteHostPort;
  stage: RemoteStageController;
  minIntervalMs?: number;
  now?: () => number;
}

function discreteKey(s: PublicRemoteState): string {
  return [
    s.station_label,
    s.mode,
    s.configured_delay_ms,
    s.paused ? "1" : "0",
    s.speed,
    s.can_control ? "1" : "0",
    s.can_save ? "1" : "0",
    s.signal_lost ? "1" : "0",
    s.active_save_op ?? "",
    s.save_window ? `${s.save_window.source_id}:${s.save_window.run}:${s.save_window.source_mode}` : "",
  ].join("|");
}

function exactKey(s: PublicRemoteState): string {
  return JSON.stringify({
    ...s,
    state_seq: "0",
    revocation_epoch: "0",
  });
}

const SETTLE_MS = 1500;

export function createRemoteBridge(options: RemoteBridgeOptions) {
  const { port, stage } = options;
  const minIntervalMs = options.minIntervalMs ?? 250;
  const now = options.now ?? (() => performance.now());

  let stateSeq = 0n;
  let lastSentAt = -Infinity;
  let lastDiscrete = "";
  let lastExact = "";
  let pendingState: PublicRemoteState | undefined;
  let flushTimer: ReturnType<typeof setTimeout> | undefined;
  let closed = false;
  let turn = Promise.resolve();
  let waiting = 0;
  let unsub: (() => void) | undefined;

  function flushNow(next: PublicRemoteState) {
    if (closed) return;
    clearTimeout(flushTimer);
    flushTimer = undefined;
    pendingState = undefined;

    const exact = exactKey(next);
    if (exact === lastExact) return;

    stateSeq += 1n;
    const wire = parsePublicRemoteState({
      ...next,
      state_seq: String(stateSeq),
    });
    lastSentAt = now();
    lastDiscrete = discreteKey(wire);
    lastExact = exact;
    void port.publishState(wire).catch(() => {});
  }

  function pushState(next: PublicRemoteState) {
    if (closed) return;
    const exact = exactKey(next);
    if (exact === lastExact) return;

    const discrete = discreteKey(next);
    const elapsed = now() - lastSentAt;
    if (discrete !== lastDiscrete || elapsed >= minIntervalMs) {
      flushNow(next);
      return;
    }

    pendingState = next;
    if (flushTimer === undefined) {
      const delay = Math.max(1, Math.ceil(minIntervalMs - elapsed));
      flushTimer = setTimeout(() => {
        flushTimer = undefined;
        if (pendingState && !closed) {
          flushNow(pendingState);
        }
      }, delay);
    }
  }

  function press(action: Exclude<RemoteAction, RemoteSaveAction>) {
    if (action.op === "toggle_pause") stage.togglePause();
    else if (action.op === "set_paused") stage.setPaused(action.paused);
    else if (action.op === "rewind_10s") stage.rewind10s();
    else if (action.op === "set_speed") stage.setSpeed(action.speed);
    else stage.returnLive();
  }

  async function handleCommand(raw: RemoteCommandEnvelope) {
    if (closed) return;
    let env: RemoteCommandEnvelope;
    try {
      env = parseRemoteCommandEnvelope(raw);
    } catch {
      return;
    }

    const { command_id, action } = env;
    if (action.op === "save_6s") {
      try {
        const saveStatus = await stage.saveFrozenIntent(action);
        if (closed) return;
        await port.reportSaveOutcome(saveStatus).catch(() => {});
        const accepted = saveStatus.kind === "saved" || saveStatus.kind === "saving";
        const reason =
          accepted
            ? null
            : saveStatus.kind === "rejected" && saveStatus.reason === "busy"
              ? "busy"
              : saveStatus.kind === "expired"
                ? "stale_state"
                : "unavailable";
        await port.ackCommand({
          command_id,
          accepted,
          reason,
          save_status: saveStatus,
        }).catch(() => {});
      } catch {
        if (closed) return;
        const status: RemoteSaveStatus = { kind: "unconfirmed", operation_id: action.operation_id };
        await port.reportSaveOutcome(status).catch(() => {});
        await port.ackCommand({
          command_id,
          accepted: false,
          reason: "unavailable",
          save_status: status,
        }).catch(() => {});
      }
      return;
    }

    // One after the other, in the order of the presses, also from two phones. A jump covers the picture for a
    // moment, and a quick second press then belongs to the picture that comes. The phone waits 2.5 seconds.
    const until = now() + SETTLE_MS, before = turn, backs = stage.backs?.();
    const wanted = () => stage.backs?.() === backs;
    let done!: () => void;
    waiting++;
    turn = new Promise(resolve => { done = () => { waiting--; resolve(); }; });
    await before;
    // Live ends an entry that waits, so it need not.
    const ready = () => stage.canControl() && !(action.op !== "return_live" && stage.entryWaits?.());
    while (!closed && !ready() && stage.settling?.() && wanted() && now() < until) {
      await new Promise(resolve => setTimeout(resolve, 40));
    }
    if (closed) return done();
    const allowed = ready() && wanted() && now() < until + 200;
    try { if (allowed) press(action); } finally { done(); }

    if (!allowed) {
      await port.ackCommand({
        command_id,
        accepted: false,
        reason: "unavailable",
        save_status: null,
      }).catch(() => {});
      return;
    }

    await port.ackCommand({
      command_id,
      accepted: true,
      reason: null,
      save_status: null,
    }).catch(() => {});
  }

  async function start() {
    const res = await port.onCommand(env => {
      void handleCommand(env);
    });
    if (closed) {
      res();
    } else {
      unsub = res;
    }
  }

  function close() {
    closed = true;
    clearTimeout(flushTimer);
    flushTimer = undefined;
    pendingState = undefined;
    unsub?.();
    unsub = undefined;
  }

  return {
    start,
    pushState,
    handleCommand,
    /** Whether a press from a phone still waits for the picture. */
    waiting: () => waiting > 0,
    close,
  };
}

export type RemoteBridge = ReturnType<typeof createRemoteBridge>;
