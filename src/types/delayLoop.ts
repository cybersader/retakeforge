// delay_step v1. Identities and counters never pass through a JS Number.
export type U64 = string;
export type Hex = string;
export type Digest = string;
export type PlayheadId = string;
export type Ms = number;
export type Count = number;
export type Anchor = "buffered" | "held";
export const MIN_PLAY_MS = 4_000;
/** The longest delay. The buffer needs the rest of its 60 seconds for Look-Back. */
export const MAX_PLAY_MS = 45_000;
/** A delay as people read it, the same on the button, the badge and the phone. */
export const wholeSeconds = (ms: number) => Math.max(1, Math.round(ms / 1000));
export type Mode = "probe" | "stage";
export interface ContinuityFence {
  source_id: Hex; ring_generation: U64; publisher_epoch: U64; codec_epoch: U64;
}
export interface StreamAxis { station_id: string; session_id: Hex; fence: ContinuityFence }
export interface StreamRange { axis: StreamAxis; start_ms: Ms; end_ms: Ms }
export interface Target {
  station_id: "local-program"; session_id: Hex; binding_epoch: U64; reader: PlayheadId | null; revision: U64;
}
export interface StageRow {
  seq: U64; n: Count; v_start_ms: Ms; v_end_ms: Ms; a_start_ms: Ms; a_end_ms: Ms; video_pts_ms: Ms[];
}
export interface StagePlan { origin_ms: Ms; video_codec: string; audio_codec: string; rows: StageRow[] }
export interface Plan {
  plan_id: U64; range: StreamRange; first_seq: U64; target_seq: U64; last_seq: U64;
  planned_target_ms: Ms; expires_node_ms: Ms; avc_sha256: Digest; aac_sha256: Digest;
  pair_sha256: Digest; stage: StagePlan | null;
}
const readErrors = ["source_changed", "cleared", "publisher_changed", "signal_lost", "gap", "codec_changed",
  "missing_init", "invalid_media", "limit", "evicted", "expired", "fetch_failed", "unavailable"] as const;
const rejects = ["denied", "stale_view", "stale_plan", "invalid_delay", "invalid_mode", "busy", "unavailable"] as const;
export type ReadError = typeof readErrors[number];
export type Reject = typeof rejects[number];
export type State =
  | { kind: "waiting_for_source" }
  | { kind: "warming"; buffered_ms: Ms; required_ms: Ms }
  | { kind: "ready"; plan: Plan }
  | { kind: "discontinuity"; reason: ReadError };
export interface Presented {
  plan_id: U64; seq: U64; sample_ms: Ms; ordinal: U64; submitted_node_ms: Ms;
}
export interface TraceEvent {
  kind: "fetched" | "appended" | "removed" | "failed"; at_node_ms: Ms; plan_id: U64; seq: U64;
  track: "v" | "a"; bytes: Count; duration_ms: Ms;
}
export interface SeqRef { seq: U64 }
export interface HistoryKey extends SeqRef { start_ms: Ms; end_ms: Ms }
export interface Bounds { axis: StreamAxis; wall_ms: Ms; oldest_ms: Ms; safe_end_ms: Ms; keys: HistoryKey[] }
/** A moment that was held before. `play` says that it already played, with the given delay. */
export interface Moment { axis: StreamAxis; seq: U64; play: boolean }
export type Request =
  | { op: "replay_bounds"; target: Target }
  | { op: "look_back"; target: Target; switch_id: Hex; axis: StreamAxis; cursor_ms: Ms }
  | { op: "replay_window"; target: Target; cursor_ms: Ms; visible_ms: Ms | null; seek: boolean }
  | { op: "return_live"; target: Target; switch_id: Hex }
  | { op: "cancel_switch"; target: Target; switch_id: Hex }
  | { op: "frames"; target: Target; basis_plan_id: U64 | null; generation: U64; visible: SeqRef[] }
  | { op: "clock" }
  | { op: "feedback"; target: Target; presented: Presented | null; events: TraceEvent[] }
  | { op: "describe" }
  | { op: "start"; target: Target; mode: Mode; delay_ms: Ms; anchor?: Anchor; from?: Moment }
  | { op: "play"; target: Target }
  | { op: "query"; target: Target }
  | { op: "read"; target: Target; plan_id: U64 }
  | { op: "stop"; target: Target };
export type Reply =
  | { kind: "replay_bounds"; target: Target; node_ms: Ms; bounds: Bounds }
  | { kind: "replay_window"; target: Target; node_ms: Ms; configured_delay_ms: Ms; cursor_ms: Ms;
      bounds: Bounds; plan: (Plan & { stage: StagePlan }) | null }
  | { kind: "replay_lost"; target: Target; reason: ReadError }
  | { kind: "frames_set"; target: Target; generation: U64 }
  | { kind: "clocked"; node_ms: Ms }
  | { kind: "accepted"; target: Target; node_ms: Ms; drift_ms: number | null }
  | { kind: "disabled" }
  | { kind: "described"; target: Target }
  | { kind: "snapshot"; target: Target; anchor_seq?: U64 | null; anchor_axis?: StreamAxis; mode: Mode; configured_delay_ms: Ms; buffer_sufficient: boolean;
      completed_start_ms: Ms | null; edge_pts_ms: Ms | null; edge_arrival_ms: Ms | null; node_ms: Ms;
      state: State; consecutive_underruns: Count }
  | { kind: "read_ok"; target: Target; plan_id: U64; seq: U64 }
  | { kind: "read_failed"; target: Target; plan_id: U64; reason: ReadError }
  | { kind: "stopped"; target: Target }
  | { kind: "rejected"; reason: Reject };

export function isU64(v: unknown): v is U64 {
  return typeof v === "string" && /^(0|[1-9][0-9]{0,19})$/.test(v) &&
    (v.length < 20 || v <= "18446744073709551615");
}
export function isHex(v: unknown): v is Hex {
  return typeof v === "string" && /^[0-9a-f]{32}$/.test(v) && v !== "0".repeat(32);
}
export function isDigest(v: unknown): v is Digest {
  return typeof v === "string" && /^[0-9a-f]{64}$/.test(v);
}
export function isPlayheadId(v: unknown): v is PlayheadId {
  return typeof v === "string" && v[32] === "-" && isHex(v.slice(0, 32)) && isU64(v.slice(33));
}

// Enumerate exact keys at every level, including required nulls. In particular
// an old plan alongside a waiting/discontinuity tag must not survive parsing.
type Check = (v: unknown) => boolean;
function shape<T>(fields: Record<keyof T, Check>, ...optional: (keyof T)[]) {
  const keys = Object.keys(fields) as (keyof T)[];
  return (v: unknown): v is T => typeof v === "object" && v !== null && !Array.isArray(v) &&
    Object.keys(v).length === keys.length - optional.filter(k => !Object.prototype.hasOwnProperty.call(v, k)).length &&
    keys.every(k => Object.prototype.hasOwnProperty.call(v, k) ? fields[k]((v as T)[k]) : optional.includes(k));
}
const oneOf = (...values: readonly unknown[]): Check => v => values.includes(v);
const nullable = (check: Check): Check => v => v === null || check(v);
const ms = (v: unknown): v is Ms => typeof v === "number" && Number.isSafeInteger(v) && v >= 0;
const target = shape<Target>({ station_id: oneOf("local-program"), session_id: isHex, binding_epoch: isU64,
  reader: nullable(isPlayheadId), revision: isU64 });
const active: Check = v => target(v) && v.reader !== null;
const axis = shape<StreamAxis>({ station_id: oneOf("local-program"), session_id: isHex,
    fence: shape<ContinuityFence>({ source_id: isHex, ring_generation: isU64, publisher_epoch: isU64, codec_epoch: isU64 }) });
const range = shape<StreamRange>({
  axis, start_ms: ms, end_ms: ms,
});
const count: Check = v => ms(v) && v <= 0xffff_ffff;
const list = (check: Check, max = Infinity): Check => v => Array.isArray(v) && v.length <= max &&
  Object.keys(v).length === v.length && v.every(check);
const presented = shape<Presented>({ plan_id: isU64, seq: isU64, sample_ms: ms, ordinal: isU64, submitted_node_ms: ms });
const event = shape<TraceEvent>({ kind: oneOf("fetched", "appended", "removed", "failed"), at_node_ms: ms,
  plan_id: isU64, seq: isU64, track: oneOf("v", "a"), bytes: count, duration_ms: ms });
const stageRow = shape<StageRow>({ seq: isU64, n: count, v_start_ms: ms, v_end_ms: ms,
  a_start_ms: ms, a_end_ms: ms, video_pts_ms: list(ms) });
const stagePlan = shape<StagePlan>({ origin_ms: ms, video_codec: v => typeof v === "string",
  audio_codec: v => typeof v === "string", rows: list(stageRow) });
const plan = shape<Plan>({ plan_id: isU64, range, first_seq: isU64, target_seq: isU64, last_seq: isU64,
  planned_target_ms: ms, expires_node_ms: ms, avc_sha256: isDigest, aac_sha256: isDigest,
  pair_sha256: isDigest, stage: nullable(stagePlan) });
const stateChecks = [
  shape<Extract<State, { kind: "waiting_for_source" }>>({ kind: oneOf("waiting_for_source") }),
  shape<Extract<State, { kind: "warming" }>>({ kind: oneOf("warming"), buffered_ms: ms, required_ms: ms }),
  shape<Extract<State, { kind: "ready" }>>({ kind: oneOf("ready"), plan }),
  shape<Extract<State, { kind: "discontinuity" }>>({ kind: oneOf("discontinuity"), reason: oneOf(...readErrors) }),
];
type Variant<K extends Reply["kind"]> = Extract<Reply, { kind: K }>;
const snapshot = shape<Variant<"snapshot">>({ kind: oneOf("snapshot"), target: active, mode: oneOf("probe", "stage"),
  configured_delay_ms: v => ms(v) && v >= 1 && v <= 60_000, buffer_sufficient: oneOf(true, false),
  completed_start_ms: nullable(ms), edge_pts_ms: nullable(ms), edge_arrival_ms: nullable(ms), node_ms: ms,
  state: v => stateChecks.some(check => check(v)), consecutive_underruns: count, anchor_seq: nullable(isU64), anchor_axis: axis }, "anchor_seq", "anchor_axis");
const historyKey = shape<HistoryKey>({ seq: isU64, start_ms: ms, end_ms: ms });
const boundsShape = shape<Bounds>({ axis, wall_ms: ms, oldest_ms: ms, safe_end_ms: ms, keys: list(historyKey, 90) });
const bounds: Check = v => boundsShape(v) && v.oldest_ms <= v.safe_end_ms && v.safe_end_ms <= v.wall_ms;
export function sameAxis(a: StreamAxis, b: StreamAxis) {
  return a.station_id === b.station_id && a.session_id === b.session_id && a.fence.source_id === b.fence.source_id &&
    a.fence.ring_generation === b.fence.ring_generation && a.fence.publisher_epoch === b.fence.publisher_epoch &&
    a.fence.codec_epoch === b.fence.codec_epoch;
}
const replayWindow = shape<Variant<"replay_window">>({ kind: oneOf("replay_window"), target: active, node_ms: ms,
  configured_delay_ms: v => ms(v) && v >= 1 && v <= 60000, cursor_ms: ms, bounds,
  plan: nullable(v => plan(v) && v.stage !== null) });
const replayBounds = shape<Variant<"replay_bounds">>({ kind: oneOf("replay_bounds"), target: active, node_ms: ms, bounds });
const replyChecks = [
  shape<Variant<"replay_lost">>({ kind: oneOf("replay_lost"), target: active, reason: oneOf(...readErrors) }),
  shape<Variant<"frames_set">>({ kind: oneOf("frames_set"), target: active, generation: isU64 }),
  shape<Variant<"clocked">>({ kind: oneOf("clocked"), node_ms: ms }),
  shape<Variant<"accepted">>({ kind: oneOf("accepted"), target: active, node_ms: ms, drift_ms: nullable(Number.isFinite) }),
  shape<Variant<"disabled">>({ kind: oneOf("disabled") }),
  shape<Variant<"described">>({ kind: oneOf("described"), target }),
  shape<Variant<"read_ok">>({ kind: oneOf("read_ok"), target: active, plan_id: isU64, seq: isU64 }),
  shape<Variant<"read_failed">>({ kind: oneOf("read_failed"), target: active, plan_id: isU64, reason: oneOf(...readErrors) }),
  shape<Variant<"stopped">>({ kind: oneOf("stopped"), target: v => target(v) && v.reader === null }),
  shape<Variant<"rejected">>({ kind: oneOf("rejected"), reason: oneOf(...rejects) }),
];
export function parseReply(v: unknown): Reply {
  for (const check of replyChecks) if (check(v)) return v;
  if ((replayWindow(v) || replayBounds(v)) && v.bounds.axis.session_id === v.target.session_id) {
    if (v.kind === "replay_bounds" || v.plan === null) return v;
    const p = v.plan, rows = p.stage.rows;
    if (sameAxis(p.range.axis, v.bounds.axis) && p.range.start_ms < p.range.end_ms &&
      p.range.end_ms <= v.bounds.wall_ms && rows.length && rows[0].seq === p.first_seq &&
      rows[rows.length - 1].seq === p.last_seq && rows.some(r => r.seq === p.target_seq &&
        r.v_start_ms <= p.planned_target_ms && p.planned_target_ms < r.v_end_ms)) return v;
  }
  if (snapshot(v)) {
    if (v.state.kind !== "ready") return v;
    const p = v.state.plan;
    const rows = p.stage?.rows;
    const scoped = v.mode === "probe" ? p.stage === null && p.first_seq === p.target_seq &&
      p.last_seq === p.target_seq && p.planned_target_ms === p.range.start_ms :
      rows && rows.length > 0 && rows[0].seq === p.first_seq && rows[rows.length - 1].seq === p.last_seq &&
      rows.some(row => row.seq === p.target_seq && row.v_start_ms <= p.planned_target_ms && p.planned_target_ms < row.v_end_ms);
    if (scoped && p.range.axis.session_id === v.target.session_id && p.range.start_ms < p.range.end_ms &&
      v.completed_start_ms !== null && v.edge_pts_ms !== null && v.edge_arrival_ms !== null) return v;
  }
  throw new TypeError("Invalid delay_step reply");
}

type Op<K extends Request["op"]> = Extract<Request, { op: K }>;
const frames = shape<Op<"frames">>({ op: oneOf("frames"), target: active, basis_plan_id: nullable(isU64),
  generation: isU64, visible: list(shape<SeqRef>({ seq: isU64 }), 12) });
const requestChecks = [
  shape<Op<"replay_bounds">>({ op: oneOf("replay_bounds"), target: active }),
  shape<Op<"look_back">>({ op: oneOf("look_back"), target: active, switch_id: isHex, axis, cursor_ms: ms }),
  shape<Op<"replay_window">>({ op: oneOf("replay_window"), target: active, cursor_ms: ms,
    visible_ms: nullable(ms), seek: oneOf(true, false) }),
  shape<Op<"return_live">>({ op: oneOf("return_live"), target: active, switch_id: isHex }),
  shape<Op<"cancel_switch">>({ op: oneOf("cancel_switch"), target: active, switch_id: isHex }),
  shape<Extract<Request, { op: "clock" }>>({ op: oneOf("clock") }),
  shape<Extract<Request, { op: "feedback" }>>({ op: oneOf("feedback"), target: active,
    presented: nullable(presented), events: list(event, 64) }),
  shape<Extract<Request, { op: "describe" }>>({ op: oneOf("describe") }),
  shape<Extract<Request, { op: "start" }>>({ op: oneOf("start"), target, mode: oneOf("probe", "stage"), delay_ms: ms,
    anchor: oneOf("held", "buffered"), from: shape<Moment>({ axis, seq: isU64, play: oneOf(true, false) }) }, "anchor", "from"),
  shape<Op<"play">>({ op: oneOf("play"), target: active }),
  shape<Extract<Request, { op: "query" }>>({ op: oneOf("query"), target }),
  shape<Extract<Request, { op: "read" }>>({ op: oneOf("read"), target, plan_id: isU64 }),
  shape<Extract<Request, { op: "stop" }>>({ op: oneOf("stop"), target }),
];
export function parseRequest(v: unknown): Request {
  if (frames(v) && (v.visible.length === 0) === (v.basis_plan_id === null) &&
    new Set(v.visible.map(row => row.seq)).size === v.visible.length) return v;
  for (const check of requestChecks) if (check(v)) return v;
  throw new TypeError("Invalid delay_step request");
}

// Legacy creator commands serialize DelayTargetInfo without rename_all (delay.rs).
export type DelayPhase = "warming_up" | "locked" | "resyncing";
export interface DelayTargetInfo {
  target_seq: number;
  actual_delay_ms: number;
  configured_delay_ms: number;
  phase: DelayPhase;
  buffer_sufficient: boolean;
}

export interface GopEntry {
  seq: number;
  pts_ms: number;
  duration_ms: number;
}

export type DriftCorrectionMode = "hold" | "soft_nudge" | "hard_relock";
export interface DelayDriftTelemetry {
  driftMs: number;
  mode: DriftCorrectionMode;
  rate: number;
}

export type CameraIngestKind = "obs_rtmp" | "uvc_usb" | "hdmi_capture" | "rtsp_ip" | "phone_webrtc";
export type DivingNetworkBackend = "local_lan" | "iroh" | "tailscale";
export type DivingMediaBackend = "ffmpeg_cli" | "ffmpeg_libav" | "artcraft_rust";
export type RemoteDeviceKind = "keyboard" | "flirc_tivo" | "usb_foot_pedal" | "web_remote";
export interface DivingApplianceConfig {
  camera: CameraIngestKind;
  network: DivingNetworkBackend;
  media: DivingMediaBackend;
  remote: RemoteDeviceKind;
  muted: boolean;
}

export interface DiveMarker {
  id: number;
  displayedPtsMs: number;
}

export type ReplayTransportState = "delay_live" | "instant_replay" | "frozen" | "slow_motion" | "frame_step";
export type ReplayRate = 0.25 | 0.5 | 1;
export interface ReplayState {
  delayMs: number;
  transport: ReplayTransportState;
  // Additional lag behind the target. A manual hold grows this as ingest advances.
  offsetMs: number;
  rate: ReplayRate;
  kiosk: boolean;
  markers: readonly DiveMarker[];
}

export type ReplayAction =
  | { type: "set_delay"; delayMs: number }
  | { type: "instant_replay"; backMs?: number }
  | { type: "toggle_freeze" }
  | { type: "set_playback_rate"; rate: ReplayRate }
  | { type: "step_frame"; direction: -1 | 1 }
  | { type: "resume_delay_loop" }
  | { type: "mark_dive"; displayedPtsMs: number }
  | { type: "toggle_kiosk" };
