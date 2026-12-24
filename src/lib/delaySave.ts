import type { DelayPort } from "../ipc/delayLoop";
import { sameAxis, type Bounds, type Plan, type Reply, type StreamAxis, type Target } from "../types/delayLoop";
import { parseSaveReply, parseSaveRequest, type SaveIntent, type LibraryProblem, type SaveRange, type SaveRequest } from "../types/save";
import type { RemoteSaveAction, RemoteSaveStatus } from "../types/remote";
import { libraryProblem } from "./clipLibrary";
import { sameTarget } from "./delayLoopController";
import { requestFor, type Span } from "./saveSpan";
import { canonicalSaveOperationId } from "./sha256";

export type SaveSource = { mode: SaveRange["source_mode"]; target: Target; plan: Plan; bounds: Bounds };

export function continuityKey({ station_id, session_id, fence }: StreamAxis) {
  return `${station_id}:${session_id}:${fence.source_id}:${fence.ring_generation}:${fence.publisher_epoch}:${fence.codec_epoch}`;
}

export type SaveBasis = Omit<SaveRange, "start_ms" | "end_ms"> & { continuity?: string };
export type TrackedSaveRange = SaveRange & { continuity?: string };
function basis({ mode, target, plan }: Omit<SaveSource, "bounds">): SaveBasis | undefined {
  const axis = plan.range.axis;
  if (!target.reader || axis.session_id !== target.session_id || axis.station_id !== target.station_id) return;
  return { station_id: target.station_id, session_id: target.session_id, source_id: axis.fence.source_id,
    source_mode: mode, revision: target.revision, plan_id: BigInt(plan.plan_id).toString(16).padStart(32, "0"),
    continuity: continuityKey(axis) };
}

export type SaveObservedPort = DelayPort & { peek(): Promise<SaveSource | undefined> };

/** Track playback plans even with the dock tucked. Only a visible Save button needs
 * extra bounds metadata; that peek must never hold up a reader tick. */
export function observeSaveSource(port: DelayPort, watching: () => boolean,
  publish: (source?: SaveSource) => void, track: (active?: SaveBasis) => void = () => {}, timeoutMs = 1500): SaveObservedPort {
  let sequence = 0, peekId = 0, pending: number | undefined;
  let latestLive: Omit<SaveSource, "bounds"> | undefined;
  let latestReplay: SaveSource | undefined;
  let onDemandPeek: Promise<SaveSource | undefined> | undefined;
  function clearLive() {
    latestLive = undefined;
    latestReplay = undefined;
    pending = undefined;
  }
  function observe(reply: Reply, id: number) {
    if (id !== sequence) return;
    if (reply.kind === "replay_window" && reply.plan) {
      clearLive();
      const source: SaveSource = { mode: "look_back", target: reply.target, plan: reply.plan, bounds: reply.bounds };
      latestReplay = source;
      track(basis(source));
      return publish(watching() ? source : undefined);
    }
    if (reply.kind !== "snapshot" || reply.mode !== "stage" || reply.state.kind !== "ready") {
      clearLive();
      track();
      return publish();
    }
    const live = { mode: "live_delay" as const, target: reply.target, plan: reply.state.plan };
    const sameStream = latestLive !== undefined
      && sameTarget(latestLive.target, live.target)
      && sameAxis(latestLive.plan.range.axis, live.plan.range.axis);
    latestReplay = undefined;
    latestLive = live;
    track(basis(live));
    if (!watching()) {
      pending = undefined;
      return publish();
    }
    if (pending !== undefined) {
      if (sameStream) return;
      pending = undefined;
    }
    const currentPeek = ++peekId;
    pending = currentPeek;
    const timer = setTimeout(finish, timeoutMs);
    function finish(result?: Reply) {
      if (pending !== currentPeek) return;
      clearTimeout(timer);
      pending = undefined;
      if (!watching() || !latestLive) return;
      publish(result?.kind === "replay_bounds"
        && sameTarget(latestLive.target, result.target)
        && sameAxis(latestLive.plan.range.axis, result.bounds.axis)
        ? { ...latestLive, bounds: result.bounds } : undefined);
    }
    void port.step({ op: "replay_bounds", target: live.target }).then(finish, () => finish());
  }
  function peek(): Promise<SaveSource | undefined> {
    if (latestReplay) return Promise.resolve(latestReplay);
    if (!latestLive) return Promise.resolve(undefined);
    if (onDemandPeek) return onDemandPeek;
    const live = latestLive;
    const reqSeq = sequence;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const run = new Promise<SaveSource | undefined>(resolve => {
      let settled = false;
      const done = (result?: Reply) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        if (sequence !== reqSeq || latestLive !== live) {
          resolve(undefined);
          return;
        }
        resolve(result?.kind === "replay_bounds"
          && sameTarget(live.target, result.target)
          && sameAxis(live.plan.range.axis, result.bounds.axis)
          ? { ...live, bounds: result.bounds } : undefined);
      };
      timer = setTimeout(() => done(), timeoutMs);
      void port.step({ op: "replay_bounds", target: live.target }).then(done, () => done());
    }).finally(() => {
      if (onDemandPeek === run) onDemandPeek = undefined;
    });
    onDemandPeek = run;
    return run;
  }
  return {
    peek,
    step(request) {
      const result = port.step(request);
      if (!["start", "play", "query", "look_back", "replay_window", "return_live", "cancel_switch", "stop"].includes(request.op)) return result;
      // Order by request, not response: an old camera can answer after its replacement.
      const id = ++sequence;
      void result.then(reply => observe(reply, id)).catch(() => {
        if (id === sequence) { clearLive(); track(); publish(); }
      });
      return result;
    },
  };
}

/** Freeze the exact available span on the first tap, never on a retry. Both tracks
 * must be complete, even if the visible delay wall is already further ahead. */
export function saveRange(source: SaveSource, cursorMs: number): TrackedSaveRange | undefined {
  const { plan, bounds, mode } = source;
  const active = basis(source);
  if (!active || !sameAxis(plan.range.axis, bounds.axis)) return;
  const anchor = mode === "live_delay" ? plan.planned_target_ms : cursorMs;
  const end_ms = Math.min(anchor, bounds.wall_ms, bounds.safe_end_ms);
  const start_ms = Math.max(bounds.oldest_ms, end_ms - 6000);
  if (!Number.isSafeInteger(end_ms) || end_ms - start_ms < 1000) return;
  return { ...active, start_ms, end_ms };
}

/** Freeze the range someone chose. It is saved whole or not at all. */
export function chosenSaveRange(source: SaveSource, shown: Span): TrackedSaveRange | undefined {
  const active = basis(source);
  if (!active || source.mode !== "look_back" || !sameAxis(source.plan.range.axis, source.bounds.axis)) return;
  const wanted = requestFor(source.bounds, shown);
  return wanted && { ...active, ...wanted };
}

function hex(bytes: Uint8Array) {
  return Array.from(bytes, b => b.toString(16).padStart(2, "0")).join("");
}
export async function operationId(fields:
  Pick<SaveIntent, "nonce" | "station_id" | "session_id" | "source_id" | "start_ms" | "end_ms">) {
  return canonicalSaveOperationId(fields);
}

export async function saveFrozenIntent(
  step: SaveStep,
  frozen: RemoteSaveAction,
  current: () => SaveBasis | undefined,
  timeoutMs = 15000,
): Promise<RemoteSaveStatus> {
  const { operation_id } = frozen;
  const expectedId = canonicalSaveOperationId(frozen);
  if (expectedId !== operation_id || frozen.end_ms <= frozen.start_ms ||
      frozen.end_ms - frozen.start_ms < 1000 || frozen.end_ms - frozen.start_ms > 12000) {
    return { kind: "rejected", operation_id, reason: "invalid_range" };
  }

  async function send(request: SaveRequest) {
    parseSaveRequest(request);
    let timer: ReturnType<typeof setTimeout> | undefined;
    const limit = new Promise<never>((_, reject) => {
      timer = setTimeout(() => reject(new Error("Save unconfirmed")), timeoutMs);
    });
    try {
      return parseSaveReply(await Promise.race([step(request), limit]));
    } finally {
      clearTimeout(timer);
    }
  }

  try {
    let reply = await send({ op: "status", operation_id });
    if (reply.kind === "saved" && reply.operation_id === operation_id) {
      return { kind: "saved", operation_id, duration_ms: reply.duration_ms, reused: true };
    }
    if (reply.kind === "in_progress" && reply.operation_id === operation_id) {
      return { kind: "saving", operation_id };
    }
    if (reply.kind === "disabled") {
      return { kind: "rejected", operation_id, reason: "not_ready" };
    }
    if (reply.kind === "not_found" && reply.operation_id === operation_id) {
      const active = current();
      if (
        !active ||
        active.station_id !== frozen.station_id ||
        active.session_id !== frozen.session_id ||
        active.source_id !== frozen.source_id
      ) {
        return { kind: "rejected", operation_id, reason: "not_ready" };
      }
      const wireIntent: SaveIntent = Object.freeze({
        op: "save",
        operation_id,
        nonce: frozen.nonce,
        station_id: frozen.station_id,
        session_id: frozen.session_id,
        source_id: frozen.source_id,
        start_ms: frozen.start_ms,
        end_ms: frozen.end_ms,
        source_mode: frozen.source_mode,
        revision: active.revision,
        plan_id: active.plan_id,
      });
      reply = await send(wireIntent);
    }

    if (reply.kind === "saved" && reply.operation_id === operation_id &&
        reply.requested_start_ms === frozen.start_ms && reply.requested_end_ms === frozen.end_ms) {
      return { kind: "saved", operation_id, duration_ms: reply.duration_ms, reused: reply.reused };
    }
    if (reply.kind === "in_progress" && reply.operation_id === operation_id) {
      return { kind: "saving", operation_id };
    }
    if (reply.kind === "disabled") {
      return { kind: "rejected", operation_id, reason: "not_ready" };
    }
    if (reply.kind === "rejected") {
      if (reply.code === "expired") return { kind: "expired", operation_id };
      if (reply.code === "storage_error") return { kind: "unconfirmed", operation_id };
      if (reply.code === "busy") return { kind: "rejected", operation_id, reason: "busy" };
      if (reply.code === "not_ready") return { kind: "rejected", operation_id, reason: "not_ready" };
      if (reply.code === "invalid_range") return { kind: "rejected", operation_id, reason: "invalid_range" };
      if (reply.code === "stale_session") return { kind: "rejected", operation_id, reason: "stale_session" };
      if (reply.code === "audio_unsupported" || reply.code === "timing_unsupported") {
        return { kind: "rejected", operation_id, reason: "unsupported" };
      }
      return { kind: "rejected", operation_id, reason: "failed" };
    }
    return { kind: "unconfirmed", operation_id };
  } catch {
    return { kind: "unconfirmed", operation_id };
  }
}

function fallbackContinuity(ref: Pick<SaveRange, "station_id" | "session_id" | "source_id">) {
  return `${ref.station_id}:${ref.session_id}:${ref.source_id}`;
}

export type SaveState =
  | { kind: "idle" }
  | { kind: "hidden"; problem?: LibraryProblem }
  | { kind: "saving"; source_id: string; continuity: string }
  | { kind: "saved"; source_id: string; continuity: string; duration_ms: number }
  | { kind: "retry" | "failed"; source_id: string; continuity: string; message: string };
export type SaveStep = (request: SaveRequest) => Promise<unknown>;
export function createSaveClient(step: SaveStep, show: (state: SaveState) => void, current: () => SaveBasis | undefined,
  nonce = () => hex(crypto.getRandomValues(new Uint8Array(16))), timeoutMs = 15000, pollMs = 1000) {
  let state: SaveState = { kind: "hidden" };
  let intent: { wire: SaveIntent; continuity: string } | undefined;
  let poll: ReturnType<typeof setTimeout> | undefined;
  let closed = false;
  let cancel: (() => void) | undefined;
  function set(next: SaveState) {
    if (closed) return;
    if (next.kind !== "retry" && next.kind !== "saving") intent = undefined;
    state = next;
    show(next);
  }
  async function send(request: SaveRequest) {
    parseSaveRequest(request);
    let timer: ReturnType<typeof setTimeout> | undefined;
    const limit = new Promise<never>((_, reject) => {
      cancel = () => reject(new Error("Save unconfirmed"));
      timer = setTimeout(cancel, timeoutMs);
    });
    try { return parseSaveReply(await Promise.race([step(request), limit])); }
    finally { clearTimeout(timer); cancel = undefined; }
  }
  async function describe() {
    if (closed || state.kind !== "hidden" || cancel) return;
    clearTimeout(poll);
    try {
      const reply = await send({ op: "describe" });
      const problem = reply.kind === "disabled" && libraryProblem(reply.reason);
      if (problem) set({ kind: "hidden", problem });
      if (closed || reply.kind !== "ready") return;
      if (reply.library_ready) set({ kind: "idle" });
      else poll = setTimeout(describe, pollMs);
    } catch { /* An older or unreachable host adds nothing to the room screen. */ }
  }
  async function submit(record: { wire: SaveIntent; continuity: string }, check: boolean) {
    const { wire: frozen, continuity } = record;
    const { operation_id, source_id } = frozen;
    const unknown = () => set({ kind: "retry", source_id, continuity, message: "Couldn't confirm save" });
    try {
      let reply = await send(check ? { op: "status", operation_id } : frozen);
      let switchedCamera = false;
      if (!closed && check && reply.kind === "not_found" && reply.operation_id === operation_id) {
        // Read after status: playback can change readers or publishers while reconciling.
        const active = current();
        const activeContinuity = active ? (active.continuity ?? fallbackContinuity(active)) : undefined;
        if (active && activeContinuity === continuity) {
          const { revision, plan_id, source_mode } = active;
          reply = await send(Object.freeze({ ...frozen, revision, plan_id, source_mode }));
        } else {
          // Even when playback stopped or switched cameras, resending the exact
          // original frozen request lets Rust repair a manifest-only Save without
          // ever capturing fresh footage from a replacement publisher.
          switchedCamera = active !== undefined && activeContinuity !== continuity;
          reply = await send(frozen);
        }
      }
      if (reply.kind === "disabled") return set({ kind: "hidden", problem: libraryProblem(reply.reason) });
      if (reply.kind === "rejected") {
        // A manifest may already exist even if the directory sync failed.
        if (reply.code === "storage_error") return unknown();
        if (reply.code === "busy") return set({ kind: "retry", source_id, continuity, message: "Busy saving, try again" });
        const msg = reply.code === "expired"
          ? "Already rolled off"
          : (switchedCamera && reply.code === "stale_session" ? "Previous clip not saved" : "Couldn't save clip");
        return set({ kind: "failed", source_id, continuity, message: msg });
      }
      if (reply.kind !== "saved" || reply.operation_id !== operation_id || reply.requested_start_ms !== frozen.start_ms ||
        reply.requested_end_ms !== frozen.end_ms) return unknown();
      set({ kind: "saved", source_id, continuity, duration_ms: reply.duration_ms });
    } catch { unknown(); }
  }
  async function save(range: TrackedSaveRange) {
    if (closed || state.kind === "hidden" || state.kind === "saving" || state.kind === "retry") return;
    const { continuity: supplied, ...wireRange } = range;
    const continuity = supplied ?? fallbackContinuity(wireRange);
    set({ kind: "saving", source_id: wireRange.source_id, continuity });
    try {
      const fields = { ...wireRange, nonce: nonce() };
      const operation_id = await operationId(fields);
      if (closed) return;
      intent = { wire: Object.freeze({ op: "save", operation_id, ...fields }), continuity };
      return submit(intent, false);
    } catch { set({ kind: "failed", source_id: wireRange.source_id, continuity, message: "Couldn't save clip" }); }
  }
  function retry() {
    if (closed || state.kind !== "retry" || !intent) return;
    set({ kind: "saving", source_id: intent.wire.source_id, continuity: intent.continuity });
    return submit(intent, true);
  }
  return { describe, save, retry,
    dismiss() { if (state.kind === "saved" || state.kind === "failed") set({ kind: "idle" }); },
    close() { closed = true; clearTimeout(poll); cancel?.(); intent = undefined; },
  };
}
