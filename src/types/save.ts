import { isDigest, isU64, type Digest, type Hex, type Ms, type U64 } from "./delayLoop";

export type SaveRange = {
  station_id: "local-program"; session_id: Hex; source_id: Hex; start_ms: Ms; end_ms: Ms;
  source_mode: "live_delay" | "look_back"; revision: U64; plan_id: Hex;
};
/** `run` is set for a Save from a phone, see `streamRun`. The station then refuses it on any other run. */
export type SaveIntent = Readonly<SaveRange & { op: "save"; operation_id: Digest; nonce: Hex; run?: string }>;
/** `ContinuityFence::run` in Rust. */
export const isStreamRun = (v: unknown) => typeof v === "string" && v.split(":").length === 3 && v.split(":").every(isU64);
export type SaveRequest = { op: "describe" } | SaveIntent | { op: "status"; operation_id: Digest };
/** Why the clip library is unavailable. Save, review, thumbnails, notes and packs share this list. */
export const libraryReasons = ["not_pilot", "library_unconfigured", "library_invalid", "library_temporary",
  "library_linked", "library_synced", "library_in_use", "platform_unsupported"] as const;
export type LibraryReason = typeof libraryReasons[number];
export type LibraryProblem = Exclude<LibraryReason, "not_pilot">;
const codes = ["expired", "not_ready", "busy", "invalid_range", "stale_session", "disk_full", "storage_error",
  "audio_unsupported", "timing_unsupported"] as const;
export type SaveReply =
  | { kind: "disabled"; reason: LibraryReason }
  | { kind: "ready"; default_duration_ms: 6000; max_duration_ms: 12000; max_concurrent: 2;
      active_saves: number; library_ready: boolean }
  | { kind: "saved"; operation_id: Digest; take_id: Hex; object_sha256: Digest; requested_start_ms: Ms;
      requested_end_ms: Ms; actual_start_ms: Ms; actual_end_ms: Ms; duration_ms: Ms; bytes: U64;
      audio_origin: "real_paired" | "synthetic_silence"; reused: boolean }
  | { kind: "in_progress"; operation_id: Digest }
  | { kind: "not_found"; operation_id: Digest }
  | { kind: "rejected"; code: typeof codes[number]; message: string; earliest_ms: Ms | null; wall_ms: Ms | null };

type Check = (v: unknown) => boolean;
function exact<T>(fields: Record<keyof T, Check>) {
  const keys = Object.keys(fields) as (keyof T)[];
  return (v: unknown): v is T => typeof v === "object" && v !== null && !Array.isArray(v) &&
    Object.keys(v).length === keys.length && keys.every(k =>
      Object.prototype.hasOwnProperty.call(v, k) && fields[k]((v as T)[k]));
}
const oneOf = (...values: readonly unknown[]): Check => v => values.includes(v);
const id: Check = v => typeof v === "string" && /^[0-9a-f]{32}$/.test(v);
const nonzeroId: Check = v => id(v) && v !== "0".repeat(32);
const count: Check = v => typeof v === "number" && Number.isSafeInteger(v) && v >= 0;
const nullableMs: Check = v => v === null || count(v);
const bool: Check = v => typeof v === "boolean";
const describe = exact<Extract<SaveRequest, { op: "describe" }>>({ op: oneOf("describe") });
const status = exact<Extract<SaveRequest, { op: "status" }>>({ op: oneOf("status"), operation_id: isDigest });
const saveFields: Record<Exclude<keyof SaveIntent, "run">, Check> = { op: oneOf("save"), operation_id: isDigest, nonce: id, station_id: oneOf("local-program"),
  session_id: nonzeroId, source_id: nonzeroId, start_ms: count, end_ms: count, source_mode: oneOf("live_delay", "look_back"),
  revision: isU64, plan_id: nonzeroId };
const plainSave = exact<SaveIntent>(saveFields as Record<keyof SaveIntent, Check>), phoneSave = exact<SaveIntent>({ ...saveFields, run: isStreamRun });
const save = (v: unknown): v is SaveIntent => plainSave(v) || phoneSave(v);

export function parseSaveRequest(v: unknown): SaveRequest {
  if (describe(v) || status(v) || (save(v) && v.end_ms - v.start_ms >= 1000 && v.end_ms - v.start_ms <= 12000)) return v;
  throw new Error("Invalid save_step request");
}

type Variant<K extends SaveReply["kind"]> = Extract<SaveReply, { kind: K }>;
const replies = [
  exact<Variant<"disabled">>({ kind: oneOf("disabled"), reason: oneOf(...libraryReasons) }),
  exact<Variant<"ready">>({ kind: oneOf("ready"), default_duration_ms: oneOf(6000), max_duration_ms: oneOf(12000),
    max_concurrent: oneOf(2), active_saves: count, library_ready: bool }),
  exact<Variant<"in_progress">>({ kind: oneOf("in_progress"), operation_id: isDigest }),
  exact<Variant<"not_found">>({ kind: oneOf("not_found"), operation_id: isDigest }),
  exact<Variant<"rejected">>({ kind: oneOf("rejected"), code: oneOf(...codes), message: v => typeof v === "string",
    earliest_ms: nullableMs, wall_ms: nullableMs }),
];
const saved = exact<Variant<"saved">>({ kind: oneOf("saved"), operation_id: isDigest, take_id: id, object_sha256: isDigest,
  requested_start_ms: count, requested_end_ms: count, actual_start_ms: count, actual_end_ms: count, duration_ms: count,
  bytes: isU64, audio_origin: oneOf("real_paired", "synthetic_silence"), reused: bool });

export function parseSaveReply(v: unknown): SaveReply {
  for (const check of replies) if (check(v)) return v;
  if (saved(v) && BigInt(v.bytes) > 0n && v.requested_start_ms < v.requested_end_ms &&
    v.actual_start_ms <= v.requested_start_ms && v.actual_end_ms >= v.requested_end_ms &&
    v.duration_ms === v.actual_end_ms - v.actual_start_ms) return v;
  throw new Error("Invalid save_step reply");
}
