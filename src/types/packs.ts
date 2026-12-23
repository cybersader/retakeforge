import { isHex, isU64, type Hex, type U64 } from "./delayLoop";

export interface PackInfoDto {
  pack_id: string;
  name: string;
  summary: string;
  enabled: boolean;
}
export interface PackAnnotationDto {
  pack_id: string;
  take_id: string;
  revision: U64;
  updated_at_utc: string;
  data: Record<string, unknown>;
}

export type SummaryFormat = "json" | "csv";
export type PackRequest =
  | { op: "describe" }
  | { op: "set_enabled"; pack_id: string; enabled: boolean }
  | { op: "list_annotations"; pack_id: string }
  | { op: "set_annotation"; pack_id: string; take_id: string; expected_revision: U64; payload: Record<string, unknown> }
  | { op: "clear_annotation"; pack_id: string; take_id: string; expected_revision: U64 }
  | { op: "prepare_summary_export"; pack_id: string; format: SummaryFormat }
  | { op: "confirm_summary_export"; pack_id: string; export_token: Hex; consent_confirmed: boolean }
  | { op: "cancel_summary_export"; pack_id: string };

const reasons = ["not_pilot", "library_unconfigured", "library_invalid"] as const;
const blocks = ["mirrored_display", "playback_active"] as const;
const codes = [...blocks, "not_ready", "unknown_pack", "pack_disabled", "not_found", "invalid_payload",
  "stale_revision", "busy", "storage_error", "denied", "consent_required", "stale_export", "export_unavailable", "nothing_to_export"] as const;
export type PackCode = typeof codes[number];
export type PackReply =
  | { kind: "disabled"; reason: typeof reasons[number] }
  | { kind: "blocked"; code: typeof blocks[number]; message: string }
  | { kind: "packs"; packs: PackInfoDto[]; library_ready: boolean }
  | { kind: "pack_updated"; pack: PackInfoDto }
  | { kind: "annotations"; pack_id: string; annotations: PackAnnotationDto[] }
  | { kind: "annotation_saved"; annotation: PackAnnotationDto }
  | { kind: "annotation_cleared"; pack_id: string; take_id: string }
  | { kind: "summary_export_prepared"; pack_id: string; export_token: Hex; format: SummaryFormat; clip_count: number;
      suggested_filename: string; export_location: string }
  | { kind: "summary_exported"; pack_id: string; export_id: Hex; format: SummaryFormat; filename: string;
      clip_count: number; exported_bytes: U64 }
  | { kind: "summary_export_cancelled"; pack_id: string }
  | { kind: "rejected"; code: PackCode; message: string };

type Check = (value: unknown) => boolean;
function record(v: unknown): v is Record<string, unknown> {
  return !!v && typeof v === "object" && (Object.getPrototypeOf(v) === Object.prototype || Object.getPrototypeOf(v) === null);
}
function exact<T>(fields: Record<keyof T, Check>) {
  const keys = Object.keys(fields) as (keyof T)[];
  return (v: unknown): v is T => record(v) && Object.keys(v).length === keys.length &&
    keys.every(k => Object.prototype.hasOwnProperty.call(v, k) && fields[k]((v as T)[k]));
}
const oneOf = (...values: readonly string[]): Check => v => typeof v === "string" && values.includes(v);
const text: Check = v => typeof v === "string";
const bool: Check = v => typeof v === "boolean";
const list = (check: Check): Check => v => Array.isArray(v) && v.every(check);
const info = exact<PackInfoDto>({ pack_id: text, name: text, summary: text, enabled: bool });
const annotation = exact<PackAnnotationDto>({ pack_id: text, take_id: isHex, revision: isU64, updated_at_utc: text, data: record });
const format = oneOf("json", "csv");
const u32: Check = v => typeof v === "number" && Number.isInteger(v) && v >= 0 && v <= 0xffffffff;
const target = { pack_id: text, take_id: isHex, expected_revision: isU64 };
type Op<K extends PackRequest["op"]> = Extract<PackRequest, { op: K }>;
const requests = [
  exact<Op<"prepare_summary_export">>({ op: oneOf("prepare_summary_export"), pack_id: text, format }),
  exact<Op<"confirm_summary_export">>({ op: oneOf("confirm_summary_export"), pack_id: text, export_token: isHex, consent_confirmed: bool }),
  exact<Op<"cancel_summary_export">>({ op: oneOf("cancel_summary_export"), pack_id: text }),
  exact<Op<"describe">>({ op: oneOf("describe") }),
  exact<Op<"set_enabled">>({ op: oneOf("set_enabled"), pack_id: text, enabled: bool }),
  exact<Op<"list_annotations">>({ op: oneOf("list_annotations"), pack_id: text }),
  exact<Op<"set_annotation">>({ op: oneOf("set_annotation"), ...target, payload: record }),
  exact<Op<"clear_annotation">>({ op: oneOf("clear_annotation"), ...target }),
];
type Variant<K extends PackReply["kind"]> = Extract<PackReply, { kind: K }>;
const replies = [
  exact<Variant<"disabled">>({ kind: oneOf("disabled"), reason: oneOf(...reasons) }),
  exact<Variant<"blocked">>({ kind: oneOf("blocked"), code: oneOf(...blocks), message: text }),
  exact<Variant<"packs">>({ kind: oneOf("packs"), packs: list(info), library_ready: bool }),
  exact<Variant<"pack_updated">>({ kind: oneOf("pack_updated"), pack: info }),
  exact<Variant<"annotations">>({ kind: oneOf("annotations"), pack_id: text, annotations: list(annotation) }),
  exact<Variant<"annotation_saved">>({ kind: oneOf("annotation_saved"), annotation }),
  exact<Variant<"annotation_cleared">>({ kind: oneOf("annotation_cleared"), pack_id: text, take_id: isHex }),
  exact<Variant<"summary_export_prepared">>({ kind: oneOf("summary_export_prepared"), pack_id: text, export_token: isHex,
    format, clip_count: u32, suggested_filename: text, export_location: text }),
  exact<Variant<"summary_exported">>({ kind: oneOf("summary_exported"), pack_id: text, export_id: isHex,
    format, filename: text, clip_count: u32, exported_bytes: isU64 }),
  exact<Variant<"summary_export_cancelled">>({ kind: oneOf("summary_export_cancelled"), pack_id: text }),
  exact<Variant<"rejected">>({ kind: oneOf("rejected"), code: oneOf(...codes), message: text }),
];
export function parsePackRequest(v: unknown): PackRequest {
  for (const check of requests) if (check(v)) return v;
  throw new Error("Invalid pack_step request");
}
export function parsePackReply(v: unknown): PackReply {
  for (const check of replies) if (check(v)) return v;
  throw new Error("Invalid pack_step reply");
}
