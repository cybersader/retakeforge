import type { DelayPort } from "../ipc/delayLoop";
import type { DelayDriftTelemetry, DelayPhase, GopEntry, ReplayAction, ReplayState, Reply, Target } from "../types/delayLoop";

function sameBinding(a: Target, b: Target) {
  return a.station_id === b.station_id && a.session_id === b.session_id && a.binding_epoch === b.binding_epoch;
}
export function sameTarget(a: Target, b: Target) {
  return sameBinding(a, b) && a.reader === b.reader && a.revision === b.revision;
}

// Only an explicit disabled reply releases desktop boot to the creator path.
export async function desktopDelayBoot(port: DelayPort) {
  try {
    const reply = await port.step({ op: "describe" });
    if (reply.kind === "disabled" || reply.kind === "described") return reply;
  } catch {
    // No URL, local preference or fixture may override an uncertain desktop boot.
  }
  return { kind: "shielded" } as const;
}

export type ProbeReading = {
  snapshot: Extract<Reply, { kind: "snapshot" }>;
  read: Extract<Reply, { kind: "read_ok" | "read_failed" }> | null;
};

// The snapshot precedes the one-shot read. Reflect only its confirmed outcome.
export function probeUnderruns({ snapshot, read }: ProbeReading) {
  if (read?.kind === "read_ok") return 0;
  if (read?.kind === "read_failed") return Math.min(0xffff_ffff, snapshot.consecutive_underruns + 1);
  return snapshot.consecutive_underruns;
}

/** One mount owns only the CAS result of its own start, never a poll or re-describe. */
export function createProbeController(port: DelayPort, expected: Target, delay_ms = 12_000) {
  let owned: Target | undefined;
  let starting: Promise<ProbeReading["snapshot"]> | undefined;
  let stopping: Promise<void> | undefined;
  let busy = false;

  async function start() {
    const reply = await port.step({ op: "start", target: expected, mode: "probe", delay_ms });
    if (reply.kind !== "snapshot" || !sameBinding(reply.target, expected) || reply.target.reader === null ||
      reply.target.reader === expected.reader || BigInt(reply.target.revision) !== BigInt(expected.revision) + 1n) {
      throw new Error("Probe start not confirmed");
    }
    owned = Object.freeze({ ...reply.target });
    return reply;
  }
  async function tick(): Promise<ProbeReading | null> {
    if (stopping || busy) return null;
    busy = true;
    try {
      const snapshot = owned ? await port.step({ op: "query", target: owned }) : await (starting ??= start());
      if (stopping) return null;
      if (!owned || snapshot.kind !== "snapshot" || !sameTarget(owned, snapshot.target) ||
        snapshot.mode !== "probe" || snapshot.configured_delay_ms !== delay_ms) throw new Error("Probe lost its target");
      if (snapshot.state.kind !== "ready") return { snapshot, read: null };
      const { plan_id, target_seq } = snapshot.state.plan;
      const read = await port.step({ op: "read", target: owned, plan_id });
      if (stopping) return null;
      if ((read.kind !== "read_ok" && read.kind !== "read_failed") || !sameTarget(owned, read.target) ||
        read.plan_id !== plan_id || (read.kind === "read_ok" && read.seq !== target_seq)) {
        throw new Error("Probe read not confirmed");
      }
      return { snapshot, read };
    } finally {
      busy = false;
    }
  }
  async function release() {
    // A late start may still acquire the hold. Don't wait for a pending read to revoke it.
    if (!owned && starting) await starting.catch(() => undefined);
    if (!owned) return;
    const reply = await port.step({ op: "stop", target: owned });
    if (reply.kind === "rejected" && reply.reason === "stale_view") return;
    if (reply.kind !== "stopped" || !sameBinding(owned, reply.target) || reply.target.reader !== null ||
      BigInt(reply.target.revision) !== BigInt(owned.revision) + 1n) throw new Error("Probe stop not confirmed");
  }
  return { tick, stop: () => stopping ??= release() };
}

export function probeTime(ms: number | null) {
  return ms === null ? "Unknown" : `${ms} ms`;
}

/** Like delay.rs, count the NEWER span at each step, rounding up, never crossing an epoch. */
export function walkBackToDelay(gops: readonly GopEntry[], targetDelayMs: number) {
  let actual_delay_ms = 0;
  const result = (target_seq: number, state: DelayPhase) => ({ target_seq, actual_delay_ms, state });
  if (!gops.length) return result(0, "warming_up");
  if (targetDelayMs === 0) return result(gops[gops.length - 1].seq, "locked");
  for (let i = gops.length - 1; i > 0; i--) {
    const newer = gops[i], older = gops[i - 1];
    const delta = newer.pts_ms - older.pts_ms;
    if (delta <= 0 || delta > Math.max(4000, 4 * newer.duration_ms)) return result(newer.seq, "resyncing");
    actual_delay_ms += newer.duration_ms;
    if (actual_delay_ms >= targetDelayMs) return result(older.seq, "locked");
  }
  return result(gops[0].seq, "warming_up");
}

export function computeDriftMs(newestIngestPtsMs: number, displayedPtsMs: number, configuredDelayMs: number) {
  return newestIngestPtsMs - displayedPtsMs - configuredDelayMs;
}

export function requiredBufferSecondsForDelay(delayMs: number) {
  return Math.ceil((delayMs + Math.max(10_000, Math.floor(delayMs / 5))) / 1000);
}

export function isBufferSufficient(configuredSecs: number, delayMs: number) {
  return configuredSecs >= requiredBufferSecondsForDelay(delayMs);
}

export function computeDriftCorrection(driftMs: number): DelayDriftTelemetry {
  const magnitude = Math.abs(driftMs);
  if (magnitude <= 150) return { driftMs, mode: "hold", rate: 1 };
  if (magnitude > 2000) return { driftMs, mode: "hard_relock", rate: 1 };
  return { driftMs, mode: "soft_nudge", rate: 1 + Math.max(-0.05, Math.min(0.05, driftMs / 10000)) };
}

export function evaluateBurnInDim(outageMs: number) {
  return outageMs >= 10 * 60_000;
}

export function initialReplayState(delayMs: number, kiosk = false): ReplayState {
  return { delayMs, kiosk, transport: "delay_live", offsetMs: 0, rate: 1, markers: [] };
}

export const frameMs = 1000 / 30;
export const isFrozen = (s: ReplayState) => s.transport === "frozen" || s.transport === "frame_step";

/** Display-only controls. No ingest pause, assignment, recording or project state lives here. */
export function applyReplayAction(s: ReplayState, action: ReplayAction): ReplayState {
  switch (action.type) {
    case "set_delay":
    case "resume_delay_loop":
      return { ...s, delayMs: action.type === "set_delay" ? action.delayMs : s.delayMs,
        transport: "delay_live", offsetMs: 0, rate: 1 };
    case "instant_replay":
      return { ...s, transport: "instant_replay", offsetMs: s.offsetMs + (action.backMs ?? 8000), rate: 1 };
    case "toggle_freeze":
      return isFrozen(s) ? applyReplayAction(s, { type: "set_playback_rate", rate: s.rate })
        : { ...s, transport: "frozen" };
    case "set_playback_rate":
      return { ...s, rate: action.rate, transport: action.rate !== 1 ? "slow_motion"
        : s.offsetMs === 0 ? "delay_live" : "instant_replay" };
    case "step_frame":
      return { ...s, transport: "frame_step", offsetMs: Math.max(-s.delayMs, s.offsetMs - action.direction * frameMs) };
    case "mark_dive":
      return { ...s, markers: [...s.markers, { id: s.markers.length + 1, displayedPtsMs: action.displayedPtsMs }] };
    case "toggle_kiosk":
      return { ...s, kiosk: !s.kiosk };
  }
}

/** Manual review is intentional lag, never an error to correct back to the delay target. */
export function advanceReplay(s: ReplayState, elapsedMs: number): ReplayState {
  const rate = isFrozen(s) ? 0 : s.rate;
  if (rate === 1) return s;
  return { ...s, offsetMs: s.offsetMs + elapsedMs * (1 - rate) };
}
