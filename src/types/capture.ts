import { isU64, type U64 } from "./delayLoop";

// capture_step v2 uses the same decimal identities as delay_step, not JS numbers.
export type { U64 };
const sources = ["direct"] as const;
const obsStates = ["none", "arriving", "port_busy"] as const;
const ffmpegStates = ["ready", "missing", "too_old"] as const;
const systems = ["debian", "fedora", "arch", "linux", "windows", "macos"] as const;
export type ObsVideo = typeof obsStates[number];
export type FfmpegState = typeof ffmpegStates[number];
export type CaptureSystem = typeof systems[number];
const audioModes = ["silent_synthetic", "real_paired"] as const;
const states = ["idle", "opening", "warming", "streaming", "lost", "stopped"] as const;
const reasons = ["denied", "stale_catalog", "stale_run", "device_unavailable", "unsupported_mode",
  "unsupported_platform", "busy", "unavailable"] as const;

const probeStates = ["idle", "running", "passed", "fallback", "failed", "cancelled"] as const;
const verdicts = ["pass", "fallback", "fail"] as const;
const outcomes = ["passed", "failed", "skipped"] as const;
const issues = ["frame_rate_drop", "gop_too_short", "gop_too_long", "stream_interrupted",
  "incompatible_stream", "encoder_unavailable", "hdmi_not_mirrored"] as const;
export type ProbeState = typeof probeStates[number];
export type ProbeVerdict = typeof verdicts[number];
export type ProbeAttemptOutcome = typeof outcomes[number];
export type ProbeIssue = typeof issues[number];
export interface ProbeAttemptDto {
  encoder: string; outcome: ProbeAttemptOutcome; reason: string | null;
}
export interface ProbeReply {
  kind: "probe"; probe_id: U64 | null; state: ProbeState;
  device_name: string | null; mode_label: string | null; target_secs: number; elapsed_secs: number;
  verdict: ProbeVerdict | null; selected_encoder: string | null; fallback_used: boolean;
  measured_fps_x100: number | null; min_gop_ms: number | null; max_gop_ms: number | null;
  sealed_gops: number; dropped_or_gap_events: number; hdmi_mirror_ready: boolean | null;
  attempts: ProbeAttemptDto[]; issues: ProbeIssue[]; summary: string | null; report_json: string | null;
}

export interface CaptureModeDto {
  mode_id: string; label: string; width: number; height: number; fps_num: number; fps_den: number;
  pixel_format: string; copy_eligible: boolean; supported: boolean; unsupported_reason: string | null;
}
export interface CaptureDeviceDto {
  device_id: string; name: string; subtitle: string; modes: CaptureModeDto[];
}
export type CaptureRequest =
  | { op: "list" }
  /** Cheap enough to ask every second. Opens no camera. */
  | { op: "look" }
  | { op: "start"; catalog_epoch: U64; device_id: string; mode_id: string;
      audio_mode: typeof audioModes[number]; source_kind?: typeof sources[number]; deinterlace?: boolean }
  | { op: "status" }
  | { op: "stop"; run_id: U64 }
  | { op: "probe_start"; catalog_epoch: U64; device_id: string; mode_id: string; duration_secs: number; deinterlace?: boolean }
  | { op: "probe_status" }
  | { op: "probe_cancel"; probe_id: U64 };
export type CaptureReply =
  | ProbeReply
  | { kind: "disabled" }
  | { kind: "devices"; catalog_epoch: U64; devices: CaptureDeviceDto[]; ffmpeg: FfmpegState; system: CaptureSystem; deinterlace_available: boolean }
  /** `cameras` changes when one is plugged in or pulled out. Null where nobody can tell cheaply. */
  | { kind: "seen"; obs: ObsVideo; cameras: U64 | null }
  | { kind: "status"; run_id: U64 | null; state: typeof states[number]; source_kind: typeof sources[number] | null;
      device_name: string | null; mode_label: string | null; audio_provenance: "none" | typeof audioModes[number];
      encoder: string | null; detail: string | null }
  | { kind: "rejected"; reason: typeof reasons[number]; detail: string | null };

// Exactly the named fields (including explicit nulls). Positional tuples are never objects here.
type Check = (v: unknown) => boolean;
function shape<T>(fields: Record<keyof T, Check>) {
  const keys = Object.keys(fields) as (keyof T)[];
  return (v: unknown): v is T => typeof v === "object" && v !== null && !Array.isArray(v) &&
    Object.keys(v).length === keys.length && keys.every(key =>
      Object.prototype.hasOwnProperty.call(v, key) && fields[key]((v as T)[key]));
}
const oneOf = (...values: unknown[]): Check => v => values.includes(v);
const text: Check = v => typeof v === "string";
const bool: Check = v => typeof v === "boolean";
const nullable = (check: Check): Check => v => v === null || check(v);
const positive: Check = v => typeof v === "number" && Number.isInteger(v) && v > 0 && v <= 0xffff_ffff;
const list = (check: Check): Check => v => Array.isArray(v) && Object.keys(v).length === v.length && v.every(check);
const mode = shape<CaptureModeDto>({ mode_id: text, label: text, width: positive, height: positive,
  fps_num: positive, fps_den: positive, pixel_format: text, copy_eligible: bool, supported: bool,
  unsupported_reason: nullable(text) });
const device = shape<CaptureDeviceDto>({ device_id: text, name: text, subtitle: text, modes: list(mode) });

type Start = Extract<CaptureRequest, { op: "start" }>;
const startFields = { op: oneOf("start"), catalog_epoch: isU64, device_id: text, mode_id: text,
  audio_mode: oneOf(...audioModes) };
const count = (v: unknown): v is number => typeof v === "number" && Number.isInteger(v) && v >= 0 && v <= 0xffff_ffff;
const seconds = (v: unknown): v is number => count(v) && v <= 60;
const attempt = shape<ProbeAttemptDto>({ encoder: text, outcome: oneOf(...outcomes), reason: nullable(text) });
const probeStartFields = { op: oneOf("probe_start"), catalog_epoch: isU64,
  device_id: text, mode_id: text, duration_secs: (v: unknown) => seconds(v) && v >= 5 };
const requests = [
  shape<Extract<CaptureRequest, { op: "list" | "look" | "status" | "probe_status" }>>({ op: oneOf("list", "look", "status", "probe_status") }),
  shape<Omit<Extract<CaptureRequest, { op: "probe_start" }>, "deinterlace">>(probeStartFields),
  shape<Extract<CaptureRequest, { op: "probe_start" }>>({ ...probeStartFields, deinterlace: bool }),
  shape<Extract<CaptureRequest, { op: "probe_cancel" }>>({ op: oneOf("probe_cancel"), probe_id: isU64 }),
  shape<Omit<Start, "source_kind" | "deinterlace">>(startFields),
  shape<Omit<Start, "deinterlace">>({ ...startFields, source_kind: oneOf(...sources) }),
  shape<Omit<Start, "source_kind">>({ ...startFields, deinterlace: bool }),
  shape<Start>({ ...startFields, source_kind: oneOf(...sources), deinterlace: bool }),
  shape<Extract<CaptureRequest, { op: "stop" }>>({ op: oneOf("stop"), run_id: isU64 }),
];
type Variant<K extends CaptureReply["kind"]> = Extract<CaptureReply, { kind: K }>;
const replies = [
  shape<ProbeReply>({ kind: oneOf("probe"), probe_id: nullable(isU64), state: oneOf(...probeStates),
    device_name: nullable(text), mode_label: nullable(text), target_secs: seconds, elapsed_secs: seconds,
    verdict: nullable(oneOf(...verdicts)), selected_encoder: nullable(text), fallback_used: bool,
    measured_fps_x100: nullable(count), min_gop_ms: nullable(count), max_gop_ms: nullable(count),
    sealed_gops: count, dropped_or_gap_events: count, hdmi_mirror_ready: nullable(bool),
    attempts: list(attempt), issues: list(oneOf(...issues)), summary: nullable(text), report_json: nullable(text) }),
  shape<Variant<"disabled">>({ kind: oneOf("disabled") }),
  shape<Variant<"devices">>({ kind: oneOf("devices"), catalog_epoch: isU64, devices: list(device), ffmpeg: oneOf(...ffmpegStates), system: oneOf(...systems), deinterlace_available: bool }),
  shape<Variant<"seen">>({ kind: oneOf("seen"), obs: oneOf(...obsStates), cameras: nullable(isU64) }),
  shape<Variant<"status">>({ kind: oneOf("status"), run_id: nullable(isU64), state: oneOf(...states),
    source_kind: nullable(oneOf(...sources)), device_name: nullable(text), mode_label: nullable(text),
    audio_provenance: oneOf("none", ...audioModes), encoder: nullable(text), detail: nullable(text) }),
  shape<Variant<"rejected">>({ kind: oneOf("rejected"), reason: oneOf(...reasons), detail: nullable(text) }),
];
export function parseCaptureRequest(v: unknown): CaptureRequest {
  for (const check of requests) if (check(v)) return v;
  throw new TypeError("Invalid capture_step request");
}
export function parseCaptureReply(v: unknown): CaptureReply {
  for (const check of replies) if (check(v) && (v.kind !== "probe" || v.elapsed_secs <= v.target_secs)) return v;
  throw new TypeError("Invalid capture_step reply");
}
