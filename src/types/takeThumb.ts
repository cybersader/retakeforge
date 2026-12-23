import { isHex, type Hex, type Ms } from "./delayLoop";

export const MAX_STRIP_TILES = 12;
export const MAX_GOPS = 90;

export const THUMB_SIZES = ["tile", "poster"] as const;
export type ThumbSize = typeof THUMB_SIZES[number];

export interface FrameSpanDto {
  gop: number;
  start_ms: Ms;
  end_ms: Ms;
}

export type ThumbRequest =
  | { op: "index"; take_id: Hex }
  | { op: "tile"; take_id: Hex; gop: number; size: ThumbSize }
  | { op: "close" };

const reasons = ["not_pilot", "library_unconfigured", "library_invalid"] as const;
const codes = [
  "mirrored_display",
  "playback_active",
  "not_ready",
  "not_found",
  "invalid_frame",
  "unsupported",
  "undecodable",
  "busy",
  "storage_error",
  "denied",
] as const;
export type ThumbCode = typeof codes[number];

export type ThumbReply =
  | { kind: "disabled"; reason: typeof reasons[number] }
  | { kind: "indexed"; take_id: Hex; duration_ms: Ms; frames: FrameSpanDto[]; strip: number[] }
  | {
      kind: "tile";
      take_id: Hex;
      gop: number;
      start_ms: Ms;
      end_ms: Ms;
      size: ThumbSize;
      width: number;
      height: number;
      jpeg_b64: string;
    }
  | { kind: "closed" }
  | { kind: "rejected"; code: ThumbCode; message: string };

export function sampleStrip(n: number, maxTiles = MAX_STRIP_TILES): number[] {
  if (!Number.isInteger(n) || n <= 0 || maxTiles <= 0) return [];
  const k = Math.min(n, maxTiles);
  const out: number[] = [];
  for (let j = 0; j < k; j++) {
    out.push(Math.floor(((2 * j + 1) * n) / (2 * k)));
  }
  return out;
}

export function pickPosterGop(
  frames: readonly FrameSpanDto[],
  trimStartMs: number,
  trimEndMs: number,
): number {
  if (!frames.length) return 0;
  const hit = frames.find(f => f.start_ms >= trimStartMs && f.start_ms < trimEndMs);
  return hit ? hit.gop : frames[0].gop;
}

type Check = (value: unknown) => boolean;
function record(v: unknown): v is Record<string, unknown> {
  return !!v && typeof v === "object" && !Array.isArray(v);
}
function exact<T>(fields: Record<keyof T, Check>) {
  const keys = Object.keys(fields) as (keyof T)[];
  return (v: unknown): v is T =>
    record(v) &&
    Object.keys(v).length === keys.length &&
    keys.every(k => Object.prototype.hasOwnProperty.call(v, k) && fields[k]((v as T)[k]));
}
const oneOf = (...values: readonly unknown[]): Check => v => values.includes(v);
const ms: Check = v => typeof v === "number" && Number.isSafeInteger(v) && v >= 0;
const gopCheck: Check = v => typeof v === "number" && Number.isInteger(v) && v >= 0 && v < MAX_GOPS;
const dimCheck: Check = v => typeof v === "number" && Number.isInteger(v) && v > 0 && v <= 1024;
const text: Check = v => typeof v === "string";
const list = (check: Check): Check => v => Array.isArray(v) && v.every(check);

const frameSpanShape = exact<FrameSpanDto>({
  gop: gopCheck,
  start_ms: ms,
  end_ms: ms,
});

type Op<K extends ThumbRequest["op"]> = Extract<ThumbRequest, { op: K }>;
const requests = [
  exact<Op<"index">>({ op: oneOf("index"), take_id: isHex }),
  exact<Op<"tile">>({
    op: oneOf("tile"),
    take_id: isHex,
    gop: gopCheck,
    size: oneOf(...THUMB_SIZES),
  }),
  exact<Op<"close">>({ op: oneOf("close") }),
];

type Variant<K extends ThumbReply["kind"]> = Extract<ThumbReply, { kind: K }>;
const replies = [
  exact<Variant<"disabled">>({ kind: oneOf("disabled"), reason: oneOf(...reasons) }),
  exact<Variant<"indexed">>({
    kind: oneOf("indexed"),
    take_id: isHex,
    duration_ms: ms,
    frames: v => list(frameSpanShape)(v) && (v as FrameSpanDto[]).length <= MAX_GOPS,
    strip: v => {
      if (!list(gopCheck)(v)) return false;
      const arr = v as number[];
      if (arr.length > MAX_STRIP_TILES) return false;
      for (let i = 1; i < arr.length; i++) if (arr[i] <= arr[i - 1]) return false;
      return true;
    },
  }),
  exact<Variant<"tile">>({
    kind: oneOf("tile"),
    take_id: isHex,
    gop: gopCheck,
    start_ms: ms,
    end_ms: ms,
    size: oneOf(...THUMB_SIZES),
    width: dimCheck,
    height: dimCheck,
    jpeg_b64: v => typeof v === "string" && v.length > 0,
  }),
  exact<Variant<"closed">>({ kind: oneOf("closed") }),
  exact<Variant<"rejected">>({
    kind: oneOf("rejected"),
    code: oneOf(...codes),
    message: text,
  }),
];

export function parseThumbRequest(v: unknown): ThumbRequest {
  for (const check of requests) if (check(v)) return v;
  throw new Error("Invalid review_thumb_step request");
}

export function parseThumbReply(v: unknown): ThumbReply {
  for (const check of replies) if (check(v)) return v;
  throw new Error("Invalid review_thumb_step reply");
}
