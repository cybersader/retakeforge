import { askAgainAfter, askingTime, KEEP_ASKING_MS } from "./delaySave";
import { createPressGuard } from "./onePress";
import { canonicalSaveOperationId } from "./sha256";
import type { ReplayRate } from "../types/delayLoop";

export const TV_NOMINAL_EXTRA_DELAY_MS = 3_000;
export const TV_LEASE_TTL_MS = 2_000;
export const TV_LEASE_RENEW_MS = 500;
export const TV_IDLE_AUTO_RETURN_MS = 30_000;
export const TV_SAVE_DURATION_MS = 6_000;
export const TV_SAVE_MIN_DURATION_MS = 1_000;
export const TV_REPLAY_SPEEDS: readonly ReplayRate[] = [1, 0.5, 0.25];

export type TvActionRowItem =
  | "toggle_pause"
  | "rewind_10s"
  | "cycle_speed"
  | "toggle_frames"
  | "return_live"
  | "save_clip";

export const TV_ACTION_ROW_ITEMS: readonly TvActionRowItem[] = [
  "toggle_pause",
  "rewind_10s",
  "cycle_speed",
  "toggle_frames",
  "return_live",
  "save_clip",
];

export type TvSatelliteConnection =
  | "connected"
  | "reconnecting"
  | "revoked"
  | "lease_expired";

export type TvSatelliteMode = "live_delay" | "look_back";

export type TvSatelliteKeyAction =
  | { kind: "toggle_pause" }
  | { kind: "rewind_10s" }
  | { kind: "scrub_step"; deltaMs: number }
  | { kind: "open_action_row" }
  | { kind: "close_action_row" }
  | { kind: "focus_move"; delta: -1 | 1 }
  | { kind: "activate_focused" }
  | { kind: "cycle_speed" }
  | { kind: "toggle_frames" }
  | { kind: "return_live" }
  | { kind: "save_clip" };

export interface TvKeyEventLike {
  key: string;
  code: string;
  shiftKey?: boolean;
  ctrlKey?: boolean;
  altKey?: boolean;
  metaKey?: boolean;
  repeat?: boolean;
  defaultPrevented?: boolean;
}

export interface TvKeyContext {
  actionRowOpen: boolean;
  targetEditable: boolean;
}

export type TvSatelliteSaveReceipt =
  | { kind: "idle" }
  | { kind: "saving"; operationId: string; startMs: number; endMs: number }
  | {
      kind: "saved";
      operationId: string;
      startMs: number;
      endMs: number;
      durationMs: number;
      reused: boolean;
    }
  | { kind: "unconfirmed"; operationId: string; startMs: number; endMs: number }
  | { kind: "expired"; operationId: string; startMs: number; endMs: number }
  | { kind: "rejected"; message: string };

export interface TvPendingSaveIntent {
  operationId: string;
  nonce: string;
  stationId: string;
  sessionId: string;
  sourceId: string;
  startMs: number;
  endMs: number;
  sourceMode: TvSatelliteMode;
}

export interface TvSatelliteSnapshot {
  deviceId: string;
  deviceLabel: string;
  connection: TvSatelliteConnection;
  allowSave: boolean;
  tlsPinned: boolean;
  tlsFingerprintShort: string;
  mode: TvSatelliteMode;
  paused: boolean;
  speed: ReplayRate;
  cursorMs: number;
  wallMs: number;
  oldestMs: number;
  safeEndMs: number;
  configuredDelayMs: number;
  nominalDelayMs: number;
  lookbackOffsetMs: number;
  idleRemainingMs: number;
  actionRowOpen: boolean;
  focusedIndex: number;
  framesOpen: boolean;
  leaseRemainingMs: number;
  ramFlushedCount: number;
  saveReceipt: TvSatelliteSaveReceipt;
  pendingSave: TvPendingSaveIntent | null;
}

export interface TvSaveCommitResult {
  kind: "saved" | "expired" | "unconfirmed" | "busy" | "rejected";
  durationMs?: number;
  reused?: boolean;
  message?: string;
}

export function nextTvReplaySpeed(current: ReplayRate): ReplayRate {
  const idx = TV_REPLAY_SPEEDS.indexOf(current);
  return TV_REPLAY_SPEEDS[(idx + 1) % TV_REPLAY_SPEEDS.length];
}

export function resolveTvSatelliteKey(
  event: TvKeyEventLike,
  ctx: TvKeyContext,
): TvSatelliteKeyAction | null {
  if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey) return null;
  if (ctx.targetEditable) return null;

  const { key, code } = event;
  const isSave =
    key === "MediaRecord" ||
    code === "MediaRecord" ||
    code === "KeyS" ||
    key === "F13" ||
    code === "F13";
  if (isSave) {
    return event.repeat ? null : { kind: "save_clip" };
  }

  const isBack =
    key === "Escape" ||
    key === "Backspace" ||
    key === "GoBack" ||
    key === "BrowserBack" ||
    code === "BrowserBack" ||
    key === "End";

  if (ctx.actionRowOpen) {
    if (isBack || key === "ArrowDown") {
      return { kind: "close_action_row" };
    }
    if (key === "ArrowLeft") {
      return { kind: "focus_move", delta: -1 };
    }
    if (key === "ArrowRight") {
      return { kind: "focus_move", delta: 1 };
    }
    if (key === "Enter" || code === "Enter" || code === "NumpadEnter" || code === "Space" || key === " ") {
      return event.repeat ? null : { kind: "activate_focused" };
    }
    return null;
  }

  if (
    key === "MediaPlayPause" ||
    code === "MediaPlayPause" ||
    code === "Space" ||
    key === " " ||
    key === "Enter" ||
    code === "Enter" ||
    code === "NumpadEnter"
  ) {
    return event.repeat ? null : { kind: "toggle_pause" };
  }
  if (key === "MediaRewind" || code === "MediaRewind" || code === "KeyJ") {
    return event.repeat ? null : { kind: "rewind_10s" };
  }
  if (key === "ArrowLeft" || key === "ArrowRight") {
    const step = event.shiftKey || event.repeat ? 5_000 : 1_000;
    return { kind: "scrub_step", deltaMs: key === "ArrowLeft" ? -step : step };
  }
  if (key === "ArrowUp") {
    return event.repeat ? null : { kind: "open_action_row" };
  }
  if (key === "ArrowDown") {
    return event.repeat ? null : { kind: "toggle_frames" };
  }
  if (key === "MediaFastForward" || code === "MediaFastForward" || code === "KeyV") {
    return event.repeat ? null : { kind: "cycle_speed" };
  }
  if (isBack) {
    return event.repeat ? null : { kind: "return_live" };
  }
  return null;
}

export function computeTvSaveRange(
  cursorMs: number,
  oldestMs: number,
  safeEndMs: number,
): { startMs: number; endMs: number } | null {
  const endMs = Math.min(Math.round(cursorMs), Math.round(safeEndMs));
  const floorMs = Math.round(oldestMs);
  if (endMs <= floorMs) return null;
  const startMs = Math.max(floorMs, endMs - TV_SAVE_DURATION_MS);
  if (endMs - startMs < TV_SAVE_MIN_DURATION_MS) return null;
  return { startMs, endMs };
}

export interface TvSatelliteControllerOptions {
  deviceId?: string;
  deviceLabel?: string;
  stationId?: string;
  sessionId?: string;
  sourceId?: string;
  allowSave?: boolean;
  configuredDelayMs?: number;
  initialEdgePtsMs?: number;
  initialOldestMs?: number;
  onChange?: (snapshot: TvSatelliteSnapshot) => void;
}

export function createTvSatelliteController(options: TvSatelliteControllerOptions = {}) {
  const stationId = options.stationId ?? "local-program";
  const sessionId = options.sessionId ?? "24".repeat(16);
  const sourceId = options.sourceId ?? "36".repeat(16);
  const initialDelay = options.configuredDelayMs ?? 12_000;
  const initialEdge = options.initialEdgePtsMs ?? 90_000;
  const initialWall = Math.max(0, initialEdge - initialDelay);
  const initialOldest = options.initialOldestMs ?? Math.max(0, initialWall - 42_000);
  const initialTarget = Math.max(initialOldest, initialWall - TV_NOMINAL_EXTRA_DELAY_MS);

  let nonceSeq = 1;
  let partitioned = false;
  let shedding = false;

  let state: TvSatelliteSnapshot = {
    deviceId: options.deviceId ?? "tvsat01",
    deviceLabel: options.deviceLabel ?? "Pool Deck TV",
    connection: "connected",
    allowSave: options.allowSave ?? true,
    tlsPinned: true,
    tlsFingerprintShort: "9a4f2c18...d70e",
    mode: "live_delay",
    paused: false,
    speed: 1,
    cursorMs: initialTarget,
    wallMs: initialWall,
    oldestMs: initialOldest,
    safeEndMs: initialWall,
    configuredDelayMs: initialDelay,
    nominalDelayMs: initialDelay + TV_NOMINAL_EXTRA_DELAY_MS,
    lookbackOffsetMs: 0,
    idleRemainingMs: TV_IDLE_AUTO_RETURN_MS,
    actionRowOpen: false,
    focusedIndex: 0,
    framesOpen: false,
    leaseRemainingMs: TV_LEASE_TTL_MS,
    ramFlushedCount: 0,
    saveReceipt: { kind: "idle" },
    pendingSave: null,
  };

  function emit() {
    options.onChange?.({ ...state });
  }

  function flushRamAndBlank(nextConnection: "revoked" | "lease_expired") {
    state = {
      ...state,
      connection: nextConnection,
      mode: "live_delay",
      paused: false,
      speed: 1,
      cursorMs: 0,
      lookbackOffsetMs: 0,
      actionRowOpen: false,
      framesOpen: false,
      leaseRemainingMs: 0,
      ramFlushedCount: state.ramFlushedCount + 1,
    };
    emit();
  }

  function nominalTarget(wallMs: number, oldestMs: number, safeEndMs: number): number {
    const raw = wallMs - TV_NOMINAL_EXTRA_DELAY_MS;
    return Math.max(oldestMs, Math.min(safeEndMs, raw));
  }

  function returnToLiveDelay() {
    const target = nominalTarget(state.wallMs, state.oldestMs, state.safeEndMs);
    state = {
      ...state,
      mode: "live_delay",
      paused: false,
      speed: 1,
      cursorMs: target,
      lookbackOffsetMs: 0,
      idleRemainingMs: TV_IDLE_AUTO_RETURN_MS,
      framesOpen: false,
    };
  }

  function enterLookBack(nextCursorMs: number, paused: boolean) {
    const targetLive = nominalTarget(state.wallMs, state.oldestMs, state.safeEndMs);
    const clamped = Math.max(state.oldestMs, Math.min(state.safeEndMs, nextCursorMs));
    state = {
      ...state,
      mode: "look_back",
      paused,
      cursorMs: clamped,
      lookbackOffsetMs: Math.max(0, Math.round(targetLive - clamped)),
      idleRemainingMs: TV_IDLE_AUTO_RETURN_MS,
    };
  }

  function tick(
    dtMs: number,
    coreEdgePtsMs: number,
    coreConfiguredDelayMs: number,
    coreOldestEligibleMs: number,
  ) {
    const step = Math.max(0, dtMs);
    const wallMs = Math.max(0, coreEdgePtsMs - coreConfiguredDelayMs);
    const oldestMs = Math.min(wallMs, Math.max(0, coreOldestEligibleMs));
    const safeEndMs = wallMs;

    state = {
      ...state,
      configuredDelayMs: coreConfiguredDelayMs,
      nominalDelayMs: coreConfiguredDelayMs + TV_NOMINAL_EXTRA_DELAY_MS,
      wallMs,
      oldestMs,
      safeEndMs,
    };

    if (state.connection === "revoked") {
      emit();
      return;
    }

    if (partitioned) {
      const nextLease = Math.max(0, state.leaseRemainingMs - step);
      if (nextLease === 0 && state.connection !== "lease_expired") {
        flushRamAndBlank("lease_expired");
        return;
      }
      state = { ...state, leaseRemainingMs: nextLease };
      emit();
      return;
    }

    if (shedding) {
      if (state.connection !== "reconnecting") {
        state = { ...state, connection: "reconnecting" };
      }
      emit();
      return;
    }

    const wasDisconnected = state.connection !== "connected";
    const targetLive = nominalTarget(wallMs, oldestMs, safeEndMs);

    if (wasDisconnected) {
      state = {
        ...state,
        connection: "connected",
        leaseRemainingMs: TV_LEASE_TTL_MS,
        mode: "live_delay",
        paused: false,
        speed: 1,
        cursorMs: targetLive,
        lookbackOffsetMs: 0,
        idleRemainingMs: TV_IDLE_AUTO_RETURN_MS,
      };
      emit();
      return;
    }

    state = { ...state, leaseRemainingMs: TV_LEASE_TTL_MS };

    if (state.mode === "live_delay") {
      state = {
        ...state,
        cursorMs: targetLive,
        lookbackOffsetMs: 0,
        idleRemainingMs: TV_IDLE_AUTO_RETURN_MS,
      };
      emit();
      return;
    }

    // Look-Back mode: advance at selected speed (0 when paused) and auto-return at 30s idle or replay end.
    const nextIdle = Math.max(0, state.idleRemainingMs - step);
    if (nextIdle === 0) {
      returnToLiveDelay();
      emit();
      return;
    }

    let nextCursor = state.paused ? state.cursorMs : state.cursorMs + step * state.speed;
    if (nextCursor < oldestMs) {
      nextCursor = oldestMs;
    }
    if (!state.paused && nextCursor >= targetLive) {
      returnToLiveDelay();
      emit();
      return;
    }

    state = {
      ...state,
      cursorMs: Math.min(safeEndMs, nextCursor),
      lookbackOffsetMs: Math.max(0, Math.round(targetLive - nextCursor)),
      idleRemainingMs: nextIdle,
    };
    emit();
  }

  function applyRowItem(item: TvActionRowItem, triggerSaveCb?: () => void) {
    switch (item) {
      case "toggle_pause":
        if (state.mode === "live_delay") {
          enterLookBack(state.cursorMs, true);
        } else {
          state = {
            ...state,
            paused: !state.paused,
            idleRemainingMs: TV_IDLE_AUTO_RETURN_MS,
          };
        }
        break;
      case "rewind_10s": {
        const base =
          state.mode === "live_delay"
            ? nominalTarget(state.wallMs, state.oldestMs, state.safeEndMs)
            : state.cursorMs;
        enterLookBack(base - 10_000, false);
        break;
      }
      case "cycle_speed": {
        const nextSpeed = nextTvReplaySpeed(state.speed);
        if (state.mode === "live_delay") {
          enterLookBack(state.cursorMs, false);
        }
        state = {
          ...state,
          speed: nextSpeed,
          idleRemainingMs: TV_IDLE_AUTO_RETURN_MS,
        };
        break;
      }
      case "toggle_frames":
        state = {
          ...state,
          framesOpen: !state.framesOpen,
          idleRemainingMs: TV_IDLE_AUTO_RETURN_MS,
        };
        break;
      case "return_live":
        returnToLiveDelay();
        state = { ...state, actionRowOpen: false };
        break;
      case "save_clip":
        triggerSaveCb?.();
        break;
    }
  }

  const guard = createPressGuard();
  function dispatchAction(action: TvSatelliteKeyAction, triggerSaveCb?: () => void) {
    if (action.kind !== "save_clip" && !(action.kind === "activate_focused" && TV_ACTION_ROW_ITEMS[state.focusedIndex] === "save_clip")) guard.clear();
    if (state.connection !== "connected") return;

    switch (action.kind) {
      case "open_action_row":
        state = {
          ...state,
          actionRowOpen: true,
          idleRemainingMs: TV_IDLE_AUTO_RETURN_MS,
        };
        break;
      case "close_action_row":
        state = {
          ...state,
          actionRowOpen: false,
          idleRemainingMs: TV_IDLE_AUTO_RETURN_MS,
        };
        break;
      case "focus_move": {
        const len = TV_ACTION_ROW_ITEMS.length;
        const next = (state.focusedIndex + action.delta + len) % len;
        state = {
          ...state,
          focusedIndex: next,
          idleRemainingMs: TV_IDLE_AUTO_RETURN_MS,
        };
        break;
      }
      case "activate_focused": {
        const item = TV_ACTION_ROW_ITEMS[state.focusedIndex] ?? "toggle_pause";
        applyRowItem(item, triggerSaveCb);
        break;
      }
      case "toggle_pause":
        applyRowItem("toggle_pause", triggerSaveCb);
        break;
      case "rewind_10s":
        applyRowItem("rewind_10s", triggerSaveCb);
        break;
      case "scrub_step": {
        const targetLive = nominalTarget(state.wallMs, state.oldestMs, state.safeEndMs);
        const base = state.mode === "live_delay" ? targetLive : state.cursorMs;
        const next = base + action.deltaMs;
        if (action.deltaMs > 0 && next >= targetLive) {
          returnToLiveDelay();
        } else {
          enterLookBack(next, state.paused);
        }
        break;
      }
      case "cycle_speed":
        applyRowItem("cycle_speed", triggerSaveCb);
        break;
      case "toggle_frames":
        applyRowItem("toggle_frames", triggerSaveCb);
        break;
      case "return_live":
        applyRowItem("return_live", triggerSaveCb);
        break;
      case "save_clip":
        applyRowItem("save_clip", triggerSaveCb);
        break;
    }
    emit();
  }

  async function executeSaveIntent(
    intent: TvPendingSaveIntent,
    commitFn: (intent: TvPendingSaveIntent) => Promise<TvSaveCommitResult> | TvSaveCommitResult,
  ): Promise<TvSatelliteSaveReceipt> {
    const again = state.pendingSave?.operationId === intent.operationId;
    state = {
      ...state,
      pendingSave: intent,
      // Keep saying the same thing while the same Save is asked about again.
      saveReceipt: again ? state.saveReceipt : {
        kind: "saving",
        operationId: intent.operationId,
        startMs: intent.startMs,
        endMs: intent.endMs,
      },
      // Only a press shows that someone is there. Asking again by itself does not.
      idleRemainingMs: again ? state.idleRemainingMs : TV_IDLE_AUTO_RETURN_MS,
    };
    emit();

    const result = await commitFn(intent);
    if (state.connection === "revoked") {
      return state.saveReceipt;
    }

    if (result.kind === "saved") {
      const receipt: TvSatelliteSaveReceipt = {
        kind: "saved",
        operationId: intent.operationId,
        startMs: intent.startMs,
        endMs: intent.endMs,
        durationMs: result.durationMs ?? intent.endMs - intent.startMs,
        reused: Boolean(result.reused),
      };
      state = { ...state, pendingSave: null, saveReceipt: receipt };
      emit();
      return receipt;
    }
    if (result.kind === "expired") {
      const receipt: TvSatelliteSaveReceipt = {
        kind: "expired",
        operationId: intent.operationId,
        startMs: intent.startMs,
        endMs: intent.endMs,
      };
      state = { ...state, pendingSave: null, saveReceipt: receipt };
      emit();
      return receipt;
    }
    if (result.kind === "unconfirmed") {
      const receipt: TvSatelliteSaveReceipt = {
        kind: "unconfirmed",
        operationId: intent.operationId,
        startMs: intent.startMs,
        endMs: intent.endMs,
      };
      state = { ...state, pendingSave: intent, saveReceipt: receipt };
      emit();
      return receipt;
    }
    const receipt: TvSatelliteSaveReceipt = {
      kind: "rejected",
      message: result.kind === "busy" ? "Still saving the clip. You do not need to do anything."
        : result.message ?? "Nothing was saved. Press Save again.",
    };
    state = { ...state, pendingSave: result.kind === "busy" ? intent : null, saveReceipt: receipt };
    emit();
    return receipt;
  }

  async function triggerSave(
    commitFn: (intent: TvPendingSaveIntent) => Promise<TvSaveCommitResult> | TvSaveCommitResult,
  ): Promise<TvSatelliteSaveReceipt> {
    // One press makes one clip. A new Save must not push out one that is still open.
    if (state.pendingSave) return state.saveReceipt;
    if (state.saveReceipt.kind === "rejected" || state.saveReceipt.kind === "expired") guard.clear();
    if (guard.press()) return state.saveReceipt;
    if (state.connection !== "connected") {
      const receipt: TvSatelliteSaveReceipt = { kind: "rejected", message: "TV not connected." };
      state = { ...state, saveReceipt: receipt };
      emit();
      return receipt;
    }
    if (!state.allowSave) {
      const receipt: TvSatelliteSaveReceipt = { kind: "rejected", message: "Save disabled for this TV." };
      state = { ...state, saveReceipt: receipt };
      emit();
      return receipt;
    }
    const range = computeTvSaveRange(state.cursorMs, state.oldestMs, state.safeEndMs);
    if (!range) {
      const receipt: TvSatelliteSaveReceipt = { kind: "rejected", message: "Need at least 1s buffered." };
      state = { ...state, saveReceipt: receipt };
      emit();
      return receipt;
    }
    const nonce = (nonceSeq++).toString(16).padStart(32, "0");
    const operationId = canonicalSaveOperationId({
      nonce,
      station_id: stationId,
      session_id: sessionId,
      source_id: sourceId,
      start_ms: range.startMs,
      end_ms: range.endMs,
    });
    const intent: TvPendingSaveIntent = {
      operationId,
      nonce,
      stationId,
      sessionId,
      sourceId,
      startMs: range.startMs,
      endMs: range.endMs,
      sourceMode: state.mode,
    };
    return executeSaveIntent(intent, commitFn);
  }

  async function retryPendingSave(
    commitFn: (intent: TvPendingSaveIntent) => Promise<TvSaveCommitResult> | TvSaveCommitResult,
  ): Promise<TvSatelliteSaveReceipt | null> {
    if (!state.pendingSave || state.connection === "revoked") return null;
    return executeSaveIntent(state.pendingSave, commitFn);
  }

  /** Ask about an open Save until it is saved, refused or no longer in the buffer. Nobody has to press Retry. */
  async function settlePendingSave(
    commitFn: (intent: TvPendingSaveIntent) => Promise<TvSaveCommitResult> | TvSaveCommitResult,
    { limitMs = KEEP_ASKING_MS, pause = askAgainAfter } = {},
  ): Promise<void> {
    const open = state.pendingSave?.operationId, time = askingTime(limitMs);
    for (let turn = 0; open && state.pendingSave?.operationId === open && state.connection !== "revoked"; turn++) {
      if (time.last()) {
        state = { ...state, pendingSave: null, saveReceipt: { kind: "rejected",
          message: "Replay could not confirm this clip. Look for it in the saved clips." } };
        emit();
        return;
      }
      await time.pause(pause(turn));
      time.next();
      await retryPendingSave(commitFn);
    }
  }

  function revoke() {
    flushRamAndBlank("revoked");
  }

  function repair(nextAllowSave = state.allowSave) {
    partitioned = false;
    shedding = false;
    const targetLive = nominalTarget(state.wallMs, state.oldestMs, state.safeEndMs);
    state = {
      ...state,
      connection: "connected",
      allowSave: nextAllowSave,
      mode: "live_delay",
      paused: false,
      speed: 1,
      cursorMs: targetLive,
      lookbackOffsetMs: 0,
      idleRemainingMs: TV_IDLE_AUTO_RETURN_MS,
      leaseRemainingMs: TV_LEASE_TTL_MS,
      actionRowOpen: false,
      framesOpen: false,
      saveReceipt: { kind: "idle" },
      pendingSave: null,
    };
    emit();
  }

  function setAllowSave(allow: boolean) {
    state = { ...state, allowSave: allow };
    emit();
  }

  function setNetworkPartition(next: boolean) {
    partitioned = next;
    if (!next && state.connection === "lease_expired") {
      const targetLive = nominalTarget(state.wallMs, state.oldestMs, state.safeEndMs);
      state = {
        ...state,
        connection: "connected",
        leaseRemainingMs: TV_LEASE_TTL_MS,
        mode: "live_delay",
        paused: false,
        speed: 1,
        cursorMs: targetLive,
        lookbackOffsetMs: 0,
        idleRemainingMs: TV_IDLE_AUTO_RETURN_MS,
      };
      emit();
    }
  }

  function setOverloadShedding(next: boolean) {
    shedding = next;
    if (state.connection === "revoked") return;
    if (next) {
      state = { ...state, connection: "reconnecting" };
      emit();
    } else if (!partitioned) {
      const targetLive = nominalTarget(state.wallMs, state.oldestMs, state.safeEndMs);
      state = {
        ...state,
        connection: "connected",
        leaseRemainingMs: TV_LEASE_TTL_MS,
        mode: "live_delay",
        paused: false,
        speed: 1,
        cursorMs: targetLive,
        lookbackOffsetMs: 0,
      };
      emit();
    }
  }

  return {
    getState: () => ({ ...state }),
    tick,
    dispatchAction,
    triggerSave,
    retryPendingSave,
    settlePendingSave,
    revoke,
    repair,
    setAllowSave,
    setNetworkPartition,
    setOverloadShedding,
  };
}
