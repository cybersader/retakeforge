import {
  advanceReplay, applyReplayAction, computeDriftCorrection, computeDriftMs, initialReplayState,
  isBufferSufficient, isFrozen, sameTarget, walkBackToDelay,
} from "../lib/delayLoopController";
import { isPlayheadId, isU64, parseReply, parseRequest } from "../types/delayLoop";
import type {
  DelayDriftTelemetry, DelayTargetInfo, GopEntry, Plan, ReadError, ReplayAction, ReplayState, Reply, Request, State, Target,
} from "../types/delayLoop";

// Do not import globalKeymap during host discovery. It migrates creator preferences on import.
export function hasDelayHost() {
  if (typeof window === "undefined") return false;
  if ("__TAURI_INTERNALS__" in window || ("isTauri" in window && window.isTauri === true)) return true;
  // Custom schemes can report an opaque origin, so compare the scheme and host directly.
  const { protocol, host } = window.location;
  return (protocol === "tauri:" && host === "localhost") ||
    ((protocol === "http:" || protocol === "https:") && host === "tauri.localhost");
}

export interface DelayPort {
  step(request: Request): Promise<Reply>;
}

export const delayPortLive: DelayPort = {
  async step(request) {
    parseRequest(request);
    return parseReply(await invoke<Reply>("delay_step", { request }));
  },
};

// This transport deliberately does not inherit creator cache discovery or fallback.
export interface StageTransport {
  windows: boolean;
  fetch(url: string, options: RequestInit): Promise<Response>;
}
export function stillTransport(): StageTransport {
  return { windows: /Windows/i.test(navigator.userAgent), fetch: (url, options) => fetch(url, options) };
}
export class StageHttpError extends Error {
  constructor(readonly status: number) { super(`Stage request failed (${status})`); }
}
async function stageGet(io: StageTransport, path: string, signal: AbortSignal, orStatus = 200) {
  const base = io.windows ? "http://rfcache.localhost" : "rfcache://localhost";
  const response = await io.fetch(base + path, { method: "GET", cache: "no-store", credentials: "omit",
    redirect: "error", referrerPolicy: "no-referrer", signal });
  if (path !== "/health" && response.status !== 200 && response.status !== orStatus) throw new StageHttpError(response.status);
  if (response.redirected || response.headers.get("x-rf-proto") !== "1") throw new Error("Stage protocol mismatch");
  return response;
}
export async function stageHealth(io: StageTransport, signal: AbortSignal) {
  if ((await stageGet(io, "/health", signal)).status !== 204) throw new Error("Stage unavailable");
}
export async function stageBytes(io: StageTransport, signal: AbortSignal, target: Target, plan: Plan,
  track: "v" | "a", seq: string | null, reservation: Uint8Array) {
  const limit = reservation.byteLength;
  if (!isPlayheadId(target.reader) || !isU64(target.revision) || !isU64(plan.plan_id) ||
    (track !== "v" && track !== "a") || (seq !== null && (!isU64(seq) || !plan.stage?.rows.some(r => r.seq === seq)))) {
    throw new Error("Invalid Stage route");
  }
  const path = `/delay/v1/${target.reader}/${target.revision}/${plan.plan_id}/` +
    (seq === null ? `init/${track}` : `frag/${track}/${seq}`);
  const response = await stageGet(io, path, signal);
  const h = response.headers;
  if (response.status !== 200 || h.get("content-type") !== (track === "v" ? "video/mp4" : "audio/mp4") ||
    h.get("cache-control") !== "no-store" || h.get("x-rf-plan") !== plan.plan_id || h.get("x-rf-seq") !== seq ||
    !response.body || Number(h.get("content-length")) > limit) throw new Error("Invalid Stage response");
  return readStageBody(response.body, signal, reservation);
}
export async function stageThumb(io: StageTransport, signal: AbortSignal, target: Target,
  planId: string, generation: string, seq: string) {
  if (!isPlayheadId(target.reader) || ![target.revision, planId, generation, seq].every(isU64)) {
    throw new Error("Invalid thumbnail route");
  }
  const path = `/stage/v1/${target.reader}/${target.revision}/${planId}/${generation}/thumb/${seq}`;
  const { headers: h, body } = await stageGet(io, path, signal);
  const pts = h.get("x-rf-pts-ms");
  if (h.get("content-type") !== "image/jpeg" || h.get("cache-control") !== "no-store" ||
    h.get("x-rf-plan") !== planId || h.get("x-rf-generation") !== generation || h.get("x-rf-seq") !== seq ||
    !isU64(pts) || !Number.isSafeInteger(Number(pts)) || !body || Number(h.get("content-length")) > 65536) {
    throw new Error("Invalid thumbnail response");
  }
  return { bytes: await readStageBody(body, signal, new Uint8Array(65536)), ptsMs: Number(pts) };
}
export const LIVE_STILL_MAX_BYTES = 256 * 1024;

export interface LiveStill {
  bytes: Uint8Array;
  seq: string;
  ptsMs: number;
}

export async function stageLiveStill(io: StageTransport, signal: AbortSignal): Promise<LiveStill> {
  const { headers: h, body } = await stageGet(io, "/live/v1/still", signal);
  const seq = h.get("x-rf-seq");
  const pts = h.get("x-rf-pts-ms");
  if (h.get("content-type") !== "image/jpeg" || h.get("cache-control") !== "no-store" ||
    !isU64(seq) || !isU64(pts) || !Number.isSafeInteger(Number(pts)) || !body ||
    Number(h.get("content-length")) > LIVE_STILL_MAX_BYTES) {
    throw new Error("Invalid live still response");
  }
  return {
    bytes: await readStageBody(body, signal, new Uint8Array(LIVE_STILL_MAX_BYTES)),
    seq,
    ptsMs: Number(pts),
  };
}
export const LIVE_PART_MAX_BYTES = 8 * 1024 * 1024;
export const LIVE_NEXT_AFTER = "18446744073709551615";
export interface LivePart { run: string; after: string; last: string; codec: string | null; bytes: Uint8Array | null }
/** The header of the live video, or its pictures after `after`. No bytes means that there is no newer picture yet.
 * Reads via `arrayBuffer()` rather than `body.getReader()` so WebKitGTK does not retain stream reader state per poll. */
export async function stageLive(io: StageTransport, signal: AbortSignal, from?: { run: string; after: string }): Promise<LivePart> {
  if (from && (!/^\d+\/\d+\/\d+$/.test(from.run) || !isU64(from.after))) throw new Error("Invalid live route");
  const response = await stageGet(io, from ? `/live/v1/frames/${from.run}/${from.after}` : "/live/v1/init", signal, 204);
  const h = response.headers, run = h.get("x-rf-run"), after = h.get("x-rf-after"), last = h.get("x-rf-last"), codec = h.get("x-rf-codec");
  if (h.get("cache-control") !== "no-store" || !run || !/^\d+\/\d+\/\d+$/.test(run) || !isU64(after) || !isU64(last) ||
    (from ? run !== from.run : !codec || !/^avc1\.[\da-f]{6}$/i.test(codec) || response.status !== 200) ||
    Number(h.get("content-length")) > LIVE_PART_MAX_BYTES) throw new Error("Invalid live response");
  if (response.status === 204) return { run, after, last, codec, bytes: null };
  const length = Number(h.get("content-length"));
  if (!Number.isSafeInteger(length) || length <= 0) throw new Error("Invalid live response");
  const bytes = new Uint8Array(await response.arrayBuffer());
  if (bytes.length !== length || signal.aborted) throw new Error("Invalid live response");
  return { run, after, last, codec, bytes };
}
async function readStageBody(body: ReadableStream<Uint8Array>, signal: AbortSignal, reservation: Uint8Array) {
  const limit = reservation.byteLength;
  // Bound the body even when the scheme handler omits Content-Length.
  const reader = body.getReader();
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.length;
    if (size > limit || signal.aborted) {
      void reader.cancel().catch(() => {});
      throw new Error("Stage response exceeded reservation");
    }
    reservation.set(value, size - value.length);
  }
  if (!size) throw new Error("Empty Stage response");
  return reservation.subarray(0, size);
}

// Deterministic metadata for the media-backend.flv parity fixture. No media or
// presentation lives in this port. Callers must explicitly supply source events.
const fixtureInit = {
  avc_sha256: "c28be26d6c6d934686778ac0f764d50a2c09600a856d563a10a01f86f604e75b",
  aac_sha256: "17cd00fcf8dd62e7646dbff9bebb644ab7f3ace53a2080730991666e2cc904e0",
  pair_sha256: "e91b85f0b1c7f6abd75505817a0cdaf966e403dc5607cfa98cb26218bc4de615",
};

export function makeDelayPortSim(now = () => Math.floor(performance.now())) {
  let target: Target = { station_id: "local-program", session_id: "22".repeat(16), binding_epoch: "1",
    reader: null, revision: "0" };
  let serial = 0n, revision = 0n, generation = 0n, nextSeq = 0n, planId = 0n;
  let published = false, delay = 0, underruns = 0;
  let edge: { pts: number; arrival: number } | null = null;
  let lastBreak: ReadError | undefined, pending: ReadError | undefined, plan: Plan | undefined;
  const rows: { seq: string; start: number; end: number }[] = [];

  function rotate(reason: ReadError) {
    if (generation > 0n && target.reader !== null) pending = reason;
    lastBreak = reason;
    generation++;
    rows.length = 0;
    edge = null;
  }
  function checkSilence(time: number) {
    if (edge && time - edge.arrival >= 3000) rotate("signal_lost");
  }
  function sourceEvent(event: "publish" | "disconnect" | "seal") {
    if (event === "publish") {
      if (!published) rotate("publisher_changed");
      published = true;
    } else if (event === "disconnect") {
      if (published) rotate("signal_lost");
      published = false;
    } else {
      if (!published) throw new Error("No simulated publisher");
      const time = now();
      checkSilence(time);
      const start = edge?.pts ?? 0;
      edge = { pts: start + 1000, arrival: time };
      rows.push({ seq: String(nextSeq++), start, end: edge.pts });
      if (rows.length > 60) rows.shift();
    }
  }

  function snapshot(node_ms: number): Reply {
    plan = undefined;
    const completed_start_ms = rows[rows.length - 1]?.start ?? null;
    let state: State;
    if (pending) {
      state = { kind: "discontinuity", reason: pending };
      pending = undefined;
    } else if (!edge || completed_start_ms === null) {
      state = { kind: "waiting_for_source" };
    } else {
      const row = [...rows].reverse().find(r => r.start <= completed_start_ms - delay);
      if (!row) {
        state = { kind: "warming", buffered_ms: completed_start_ms - rows[0].start, required_ms: delay };
      } else {
        const fence = { source_id: "33".repeat(16), ring_generation: String(generation),
          publisher_epoch: String(generation), codec_epoch: "0" };
        const axis = { station_id: target.station_id, session_id: target.session_id, fence };
        plan = { plan_id: String(++planId), range: { axis, start_ms: row.start, end_ms: row.end },
          first_seq: row.seq, target_seq: row.seq, last_seq: row.seq, planned_target_ms: row.start,
          expires_node_ms: node_ms + 1000, ...fixtureInit, stage: null };
        state = { kind: "ready", plan };
      }
    }
    return { kind: "snapshot", target, mode: "probe", configured_delay_ms: delay,
      buffer_sufficient: isBufferSufficient(60, delay), completed_start_ms, edge_pts_ms: edge?.pts ?? null,
      edge_arrival_ms: edge?.arrival ?? null, node_ms, state, consecutive_underruns: underruns };
  }

  function apply(request: Request): Reply {
    if (request.op === "describe") return { kind: "described", target };
    if (request.op === "clock") return { kind: "clocked", node_ms: now() };
    if (!sameTarget(request.target, target) || (request.op !== "start" && target.reader === null)) {
      return { kind: "rejected", reason: "stale_view" };
    }
    const time = now();
    switch (request.op) {
      case "look_back": case "replay_bounds": case "replay_window": case "return_live": case "cancel_switch": case "frames":
      case "play": case "feedback": return { kind: "rejected", reason: "invalid_mode" };
      case "start":
        if (request.mode !== "probe") return { kind: "rejected", reason: "invalid_mode" };
        if (request.delay_ms < 1 || request.delay_ms > 60_000) return { kind: "rejected", reason: "invalid_delay" };
        checkSilence(time);
        target = { ...target, reader: `${"11".repeat(16)}-${++serial}`, revision: String(++revision) };
        delay = request.delay_ms;
        planId = 0n;
        underruns = 0;
        pending = undefined;
        return snapshot(time);
      case "query":
        checkSilence(time);
        return snapshot(time);
      case "read": {
        if (!plan || request.plan_id !== plan.plan_id) return { kind: "rejected", reason: "stale_plan" };
        const { plan_id, target_seq: seq, range, expires_node_ms } = plan;
        plan = undefined;
        checkSilence(time);
        const reason = time >= expires_node_ms ? "expired" : range.axis.fence.ring_generation !== String(generation)
          ? lastBreak : !rows.some(r => r.seq === seq) ? "evicted" : undefined;
        if (reason) {
          underruns = Math.min(0xffff_ffff, underruns + 1);
          return { kind: "read_failed", target, plan_id, reason };
        }
        underruns = 0;
        return { kind: "read_ok", target, plan_id, seq };
      }
      case "stop":
        target = { ...target, reader: null, revision: String(++revision) };
        plan = undefined;
        return { kind: "stopped", target };
    }
  }
  return {
    sourceEvent,
    // Keep the host's target and outstanding plan private, just like an IPC crossing.
    async step(request: Request) { return parseReply(structuredClone(apply(parseRequest(request)))); },
  } satisfies DelayPort & { sourceEvent: typeof sourceEvent };
}

// Legacy creator adapters and the explicit Diving Forge presentation fixture.

export interface DelaySnapshot {
  target: DelayTargetInfo;
  newestIngestPtsMs: number | null;
  // A target GOP is not evidence that a frame has actually been displayed.
  playback: {
    replay: ReplayState;
    displayedPtsMs: number;
    correction: DelayDriftTelemetry | null;
    atBufferEdge: boolean;
  } | null;
}

export interface DelayLoopSource {
  start(delayMs: number): Promise<DelayTargetInfo>;
  stop(): Promise<void>;
  query(fetchFailed?: boolean): Promise<DelayTargetInfo | null>;
  getTargetSeq(delayMs: number): Promise<DelayTargetInfo>;
  getSnapshot(): Promise<DelaySnapshot | null>;
  dispatch?(action: ReplayAction): void;
  injectDiscontinuity?(): void;
  injectDriftMs?(ms: number): void;
  clearBuffer?(): void;
  setBufferCapacitySeconds?(seconds: number): void;
}

async function invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (!hasDelayHost()) throw new Error("Delay Loop IPC requires the desktop app.");
  const core = await import("../logger");
  return core.invoke<T>(command, args);
}

// This command pair exists only in the bundled pilot, not the creator or simulator.
export async function pilotFullscreen(action: "read" | "toggle"): Promise<boolean | undefined> {
  try {
    const state = await invoke<boolean>(action === "toggle" ? "toggle_pilot_fullscreen" : "pilot_window_fullscreen");
    return typeof state === "boolean" ? state : undefined;
  } catch { return undefined; }
}

export const delayLoopIpcLive: DelayLoopSource = {
  start: delayMs => invoke("delay_session_start", { delayMs }),
  stop: () => invoke("delay_session_stop"),
  query: fetchFailed => invoke("delay_session_query", { fetchFailed: fetchFailed ?? null }),
  getTargetSeq: delayMs => invoke("get_delay_target_seq", { delayMs }),
  async getSnapshot() {
    const target = await delayLoopIpcLive.query();
    if (!target) return null;
    const stats = await invoke<{ latest_gop_pts_ms: number }>("get_stream_stats");
    return { target, newestIngestPtsMs: stats.latest_gop_pts_ms || null, playback: null };
  },
};

interface SimulationOptions {
  now?: () => number;
  gopMs?: number;
  bufferCapacitySeconds?: number;
  prewarmSeconds?: number;
  cold?: boolean;
}

/** Pull-driven: no background timer, and a fake monotonic clock works exactly like the browser clock. */
export function makeDelayLoopSimSource(opts: SimulationOptions = {}) {
  const now = opts.now ?? (() => performance.now());
  const cadence = opts.gopMs ?? 1000;
  if (!Number.isSafeInteger(cadence) || cadence <= 0) throw new RangeError("Invalid GOP cadence");
  function checkedCapacity(seconds: number) {
    if (!Number.isFinite(seconds) || seconds <= 0) throw new RangeError("Invalid buffer size");
    return seconds;
  }
  let capacity = checkedCapacity(opts.bufferCapacitySeconds ?? 90);
  const capacityGops = () => Math.min(10_000, Math.floor(capacity * 1000 / cadence) + 1);
  const ring: GopEntry[] = [];
  let seq = 0, epochStart = 0;
  let pts = opts.cold ? 0 : Math.max(0, opts.prewarmSeconds ?? 60) * 1000;
  if (!Number.isFinite(pts) || pts > Number.MAX_SAFE_INTEGER) throw new RangeError("Invalid prewarm time");
  let nextPts = 0, lastTick = now(), limitedUntil = 0;
  let active = false, replay = initialReplayState(0);
  const oldestPts = () => Math.max(epochStart, ring[0].pts_ms);
  let drift = 0, hardRelockUntil = 0;
  let lastDisplayedPtsMs: number | undefined;

  function appendDue() {
    // Bound both memory and work even after an overnight suspended tab.
    const skip = Math.max(0, Math.floor((pts - nextPts) / cadence) + 1 - capacityGops());
    nextPts += skip * cadence;
    seq += skip;
    while (nextPts <= pts) {
      ring.push({ seq: seq++, pts_ms: nextPts, duration_ms: cadence });
      nextPts += cadence;
    }
    if (ring.length > capacityGops()) ring.splice(0, ring.length - capacityGops());
  }

  function tick() {
    const time = now();
    const elapsed = Math.max(0, time - lastTick);
    lastTick = time;
    pts += elapsed;
    appendDue();
    if (!active) return;
    replay = advanceReplay(replay, elapsed);
    if (Math.abs(drift) > 2000) {
      if (time >= hardRelockUntil) drift = 0;
    } else {
      // Integrate in small time steps so a throttled browser cannot overshoot through zero.
      for (let left = elapsed; left > 0 && Math.abs(drift) > 150; left -= 50) {
        drift -= (computeDriftCorrection(drift).rate - 1) * Math.min(left, 50);
      }
    }
  }

  function target(delayMs: number): DelayTargetInfo {
    const { target_seq, actual_delay_ms, state } = walkBackToDelay(ring, delayMs);
    return { target_seq, actual_delay_ms, configured_delay_ms: delayMs, phase: state,
      buffer_sufficient: isBufferSufficient(capacity, delayMs) };
  }

  function resetPlayback(delayMs: number) {
    replay = applyReplayAction(replay, { type: "set_delay", delayMs });
    drift = limitedUntil = 0;
    lastDisplayedPtsMs = undefined;
  }

  function beginEpoch(discontinuity: boolean) {
    tick();
    if (discontinuity) pts += Math.max(4000, 4 * cadence) + 1;
    else ring.length = 0;
    epochStart = nextPts = pts;
    appendDue();
    resetPlayback(replay.delayMs);
  }

  return {
    async start(delayMs: number) {
      tick();
      active = true;
      resetPlayback(delayMs);
      return target(delayMs);
    },
    async stop() { active = false; },
    async query() { tick(); return active ? target(replay.delayMs) : null; },
    async getTargetSeq(delayMs: number) { tick(); return target(delayMs); },
    async getSnapshot(): Promise<DelaySnapshot | null> {
      tick();
      if (!active) return null;
      const info = target(replay.delayMs);
      const snapshot: DelaySnapshot = { target: info, newestIngestPtsMs: pts, playback: null };
      if (info.phase !== "locked") return snapshot;
      // The target GOP rounds up. A decoded playhead can advance within that GOP.
      const desired = pts - replay.delayMs - replay.offsetMs - drift;
      // A frozen frame already on the canvas can outlive its GOP in the ring.
      const displayedPtsMs = isFrozen(replay) ? desired : Math.min(pts, Math.max(oldestPts(), desired));
      const correction = replay.transport === "delay_live"
        ? computeDriftCorrection(computeDriftMs(pts, displayedPtsMs, replay.delayMs)) : null;
      if (correction?.mode !== "hard_relock") lastDisplayedPtsMs = displayedPtsMs;
      snapshot.playback = { replay, displayedPtsMs, correction, atBufferEdge: desired < oldestPts() || lastTick < limitedUntil };
      return snapshot;
    },
    dispatch(action: ReplayAction) {
      tick();
      if (action.type === "mark_dive" || action.type === "toggle_kiosk") {
        replay = applyReplayAction(replay, action);
        return;
      }
      if (!active || target(replay.delayMs).phase !== "locked") return;
      // Ingest advances between paints, but Freeze and Step act on the last visible frame.
      // Consume the anchor so multiple steps before the next paint accumulate.
      const useFrame = action.type === "toggle_freeze" || action.type === "step_frame";
      const offset = useFrame && lastDisplayedPtsMs !== undefined
        ? pts - replay.delayMs - lastDisplayedPtsMs : replay.offsetMs + drift;
      lastDisplayedPtsMs = undefined;
      // Clamp the seek once: requesting 8s with only 3s left must not stall for 5s.
      const available = pts - oldestPts() - replay.delayMs;
      const offsetMs = Math.max(-replay.delayMs, Math.min(available, offset));
      replay = applyReplayAction({ ...replay, offsetMs }, action);
      drift = 0;
      limitedUntil = replay.offsetMs > available ? lastTick + 1500 : 0;
      if (limitedUntil) replay = { ...replay, offsetMs: available };
    },
    injectDiscontinuity() { beginEpoch(true); },
    injectDriftMs(ms: number) {
      if (replay.transport !== "delay_live") return;
      tick();
      drift = ms;
      hardRelockUntil = lastTick + 500;
    },
    clearBuffer() { beginEpoch(false); },
    setBufferCapacitySeconds(seconds: number) {
      const nextCapacity = checkedCapacity(seconds);
      tick(); // Evict elapsed history under the capacity that actually held it.
      capacity = nextCapacity;
      appendDue(); // Apply a smaller bound immediately, even without another tick.
    },
  } satisfies DelayLoopSource;
}
