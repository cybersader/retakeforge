import { libraryReasons, type LibraryReason } from "./save";
import { isHex, isU64, type Hex, type Ms, type U64 } from "./delayLoop";

export const clipProblems = ["missing", "damaged", "unreadable"] as const;
export type ClipProblem = typeof clipProblems[number];

export interface BrokenTakeDto {
  take_id: Hex;
  created_at_utc?: string;
  problem: ClipProblem;
}

export interface ReviewTakeDto {
  take_id: Hex;
  created_at_utc: string;
  duration_ms: Ms;
  bytes: U64;
  audio_origin: "real_paired" | "synthetic_silence";
  trim_start_ms: Ms;
  trim_end_ms: Ms;
  trimmed: boolean;
  trim_revision: U64;
  release_authorized: boolean;
  release_count: number;
}

export interface ExportPrepared {
  kind: "export_prepared";
  release_token: Hex;
  take_id: Hex;
  trim_revision: U64;
  trim_start_ms: Ms;
  trim_end_ms: Ms;
  duration_ms: Ms;
  original_duration_ms: Ms;
  trimmed: boolean;
  audio_origin: ReviewTakeDto["audio_origin"];
  suggested_filename: string;
  export_location: string;
}

export type ReviewRequest =
  | { op: "describe" }
  | { op: "list" }
  | { op: "open_media"; take_id: Hex }
  | { op: "close_media" }
  | { op: "set_trim"; take_id: Hex; expected_revision: U64; trim_start_ms: Ms; trim_end_ms: Ms }
  | { op: "reset_trim"; take_id: Hex; expected_revision: U64 }
  | { op: "prepare_export"; take_id: Hex; expected_revision: U64 }
  | { op: "confirm_export"; release_token: Hex; take_id: Hex; expected_revision: U64; consent_confirmed: boolean }
  | { op: "cancel_export" }
  | { op: "open_export_folder" };

const blocks = ["mirrored_display", "tv_only_screen", "playback_active"] as const;
const codes = [...blocks, "not_ready", "not_found", "invalid_range", "stale_revision", "busy", "disk_full", "storage_error", "denied",
  "consent_required", "stale_release", "export_unavailable", "export_uncertain"] as const;
export type ReviewCode = typeof codes[number];
/** Rust checks the display before it looks at the clip library. A library problem therefore still
 * confirms a private display, but a host without Replay ("not_pilot") confirms nothing.
 * A TV that is the only screen counts as well: the settings, updates and pairing have no other place. */
export function confirmsPrivateDisplay(reply: ReviewReply) {
  return reply.kind === "ready" || closedOnTv(reply) || (reply.kind === "disabled" && reply.reason !== "not_pilot");
}
/** Only the saved clips are closed, until someone allows them in the settings. */
export function closedOnTv(reply: ReviewReply) {
  return (reply.kind === "blocked" || reply.kind === "rejected") && reply.code === "tv_only_screen";
}
export function deniesPrivateDisplay(reply: ReviewReply) {
  return reply.kind === "disabled" ? reply.reason === "not_pilot" :
    (reply.kind === "blocked" || reply.kind === "rejected") &&
      (reply.code === "mirrored_display" || reply.code === "denied");
}
export type ReviewReply =
  | { kind: "disabled"; reason: LibraryReason; only_tv: boolean }
  | { kind: "blocked"; code: typeof blocks[number]; message: string; only_tv: boolean }
  | { kind: "ready"; saved_count: number; min_trim_ms: number; library_ready: boolean; only_tv: boolean }
  | { kind: "takes"; takes: ReviewTakeDto[]; broken?: BrokenTakeDto[] }
  | { kind: "media_grant"; take_id: Hex; media_token: Hex; bytes: U64; duration_ms: Ms }
  | { kind: "closed" }
  | { kind: "trimmed"; take: ReviewTakeDto }
  | ExportPrepared
  | { kind: "exported"; release_id: Hex; take: ReviewTakeDto; filename: string; exported_bytes: U64;
      exported_duration_ms: Ms; trim_start_ms: Ms; trim_end_ms: Ms; confirmed_at_utc: string }
  | { kind: "export_cancelled" }
  | { kind: "export_folder_opened" }
  | { kind: "rejected"; code: ReviewCode; message: string };

type Check = (value: unknown) => boolean;
function exact<T>(fields: Record<keyof T, Check>) {
  const keys = Object.keys(fields) as (keyof T)[];
  return (v: unknown): v is T => typeof v === "object" && v !== null && !Array.isArray(v) &&
    Object.keys(v).length === keys.length && keys.every(k =>
      Object.prototype.hasOwnProperty.call(v, k) && fields[k]((v as T)[k]));
}
const oneOf = (...values: readonly unknown[]): Check => v => values.includes(v);
const count: Check = v => typeof v === "number" && Number.isSafeInteger(v) && v >= 0;
const positive: Check = v => count(v) && v !== 0;
const bool: Check = v => typeof v === "boolean";
const text: Check = v => typeof v === "string";
const bytes: Check = v => isU64(v) && v !== "0";

type Op<K extends ReviewRequest["op"]> = Extract<ReviewRequest, { op: K }>;
const requests = [
  exact<Op<"describe">>({ op: oneOf("describe") }),
  exact<Op<"list">>({ op: oneOf("list") }),
  exact<Op<"open_media">>({ op: oneOf("open_media"), take_id: isHex }),
  exact<Op<"close_media">>({ op: oneOf("close_media") }),
  exact<Op<"reset_trim">>({ op: oneOf("reset_trim"), take_id: isHex, expected_revision: isU64 }),
  exact<Op<"prepare_export">>({ op: oneOf("prepare_export"), take_id: isHex, expected_revision: isU64 }),
  exact<Op<"confirm_export">>({ op: oneOf("confirm_export"), release_token: isHex, take_id: isHex,
    expected_revision: isU64, consent_confirmed: bool }),
  exact<Op<"cancel_export">>({ op: oneOf("cancel_export") }),
  exact<Op<"open_export_folder">>({ op: oneOf("open_export_folder") }),
];
const setTrim = exact<Op<"set_trim">>({ op: oneOf("set_trim"), take_id: isHex, expected_revision: isU64,
  trim_start_ms: count, trim_end_ms: count });

export function parseReviewRequest(v: unknown): ReviewRequest {
  for (const check of requests) if (check(v)) return v;
  if (setTrim(v) && v.trim_start_ms < v.trim_end_ms) return v;
  throw new Error("Invalid review_step request");
}

const clipFields = { take_id: isHex, duration_ms: positive, audio_origin: oneOf("real_paired", "synthetic_silence"),
  trim_start_ms: count, trim_end_ms: count, trimmed: bool, trim_revision: isU64 };
const u32: Check = n => typeof n === "number" && Number.isInteger(n) && n >= 0 && n <= 0xffff_ffff;
const takeShape = exact<ReviewTakeDto>({ ...clipFields, created_at_utc: text, bytes, release_authorized: bool, release_count: u32 });
const take: Check = v => takeShape(v) && v.trim_start_ms < v.trim_end_ms && v.trim_end_ms <= v.duration_ms &&
  v.release_authorized === (v.release_count > 0);
type Variant<K extends ReviewReply["kind"]> = Extract<ReviewReply, { kind: K }>;
const prepared = exact<ExportPrepared>({ ...clipFields, kind: oneOf("export_prepared"), release_token: isHex,
  original_duration_ms: positive, suggested_filename: text, export_location: text });
const exported = exact<Variant<"exported">>({ kind: oneOf("exported"), release_id: isHex, take, filename: text,
  exported_bytes: bytes, exported_duration_ms: positive, trim_start_ms: count, trim_end_ms: count, confirmed_at_utc: text });
const brokenShapeWithTime = exact<Required<BrokenTakeDto>>({ take_id: isHex, created_at_utc: text, problem: oneOf(...clipProblems) });
const brokenShapeNoTime = exact<Omit<BrokenTakeDto, "created_at_utc">>({ take_id: isHex, problem: oneOf(...clipProblems) });
const brokenTake: Check = v => brokenShapeWithTime(v) || brokenShapeNoTime(v);
const replies = [
  exact<Variant<"disabled">>({ kind: oneOf("disabled"), reason: oneOf(...libraryReasons), only_tv: bool }),
  exact<Variant<"blocked">>({ kind: oneOf("blocked"), code: oneOf(...blocks), message: text, only_tv: bool }),
  exact<Variant<"ready">>({ kind: oneOf("ready"), saved_count: count, min_trim_ms: positive, library_ready: bool, only_tv: bool }),
  exact<{ kind: "takes"; takes: ReviewTakeDto[] }>({ kind: oneOf("takes"), takes: v => Array.isArray(v) && v.every(take) }),
  exact<{ kind: "takes"; takes: ReviewTakeDto[]; broken: BrokenTakeDto[] }>({
    kind: oneOf("takes"),
    takes: v => Array.isArray(v) && v.every(take),
    broken: v => Array.isArray(v) && v.every(brokenTake),
  }),
  exact<Variant<"media_grant">>({ kind: oneOf("media_grant"), take_id: isHex, media_token: isHex, bytes, duration_ms: positive }),
  exact<Variant<"closed">>({ kind: oneOf("closed") }),
  exact<Variant<"trimmed">>({ kind: oneOf("trimmed"), take }),
  exact<Variant<"export_cancelled">>({ kind: oneOf("export_cancelled") }),
  exact<Variant<"export_folder_opened">>({ kind: oneOf("export_folder_opened") }),
  exact<Variant<"rejected">>({ kind: oneOf("rejected"), code: oneOf(...codes), message: text }),
];

export function parseReviewReply(v: unknown): ReviewReply {
  for (const check of replies) if (check(v)) return v;
  if (prepared(v) && v.trim_end_ms <= v.original_duration_ms && v.duration_ms === v.trim_end_ms - v.trim_start_ms &&
      v.trimmed === (v.duration_ms < v.original_duration_ms)) return v;
  if (exported(v) && v.take.release_authorized && v.exported_duration_ms === v.trim_end_ms - v.trim_start_ms &&
      v.trim_start_ms === v.take.trim_start_ms && v.trim_end_ms === v.take.trim_end_ms) return v;
  throw new Error("Invalid review_step reply");
}
