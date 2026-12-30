import { libraryReasons, type LibraryReason } from "./save";
import { isHex, isU64, type Hex, type Ms, type U64 } from "./delayLoop";

export const MAX_TITLE_SCALARS = 120;
export const MAX_NOTE_SCALARS = 2000;
export const MAX_TAGS = 16;
export const MAX_TAG_SCALARS = 32;
export const MAX_MARKERS = 32;
export const MAX_MARKER_LABEL_SCALARS = 80;

export const KEEP_STATUSES = ["unreviewed", "good", "alternative", "discarded"] as const;
export type KeepStatus = typeof KEEP_STATUSES[number];

export const MARKER_KINDS = ["highlight", "chapter", "retry", "note"] as const;
export type MarkerKind = typeof MARKER_KINDS[number];

export interface MarkerDto {
  kind: MarkerKind;
  at_ms: Ms;
  label: string;
}

export interface MetaBody {
  keep_status: KeepStatus;
  title: string;
  note: string;
  tags: string[];
  markers: MarkerDto[];
}

export interface TakeMetaDto {
  take_id: Hex;
  meta_revision: U64;
  updated_at_utc: string;
  body: MetaBody;
}

export type MetaRequest =
  | { op: "list_meta" }
  | { op: "get_meta"; take_id: Hex }
  | { op: "set_meta"; take_id: Hex; expected_revision: U64; body: MetaBody }
  | { op: "replace_damaged_meta"; take_id: Hex; body: MetaBody };

const codes = [
  "mirrored_display",
  "tv_only_screen",
  "playback_active",
  "not_ready",
  "not_found",
  "invalid_meta",
  "stale_revision",
  "busy",
  "disk_full",
  "storage_error",
  "denied",
] as const;
export type MetaCode = typeof codes[number];

export type MetaReply =
  | { kind: "disabled"; reason: LibraryReason }
  | { kind: "meta_list"; metas: TakeMetaDto[]; unreadable: Hex[] }
  | { kind: "meta"; take_id: Hex; meta: TakeMetaDto | null }
  | { kind: "meta_saved"; meta: TakeMetaDto }
  | { kind: "rejected"; code: MetaCode; message: string };

export function emptyMetaBody(): MetaBody {
  return {
    keep_status: "unreviewed",
    title: "",
    note: "",
    tags: [],
    markers: [],
  };
}

function hasLoneSurrogate(text: string): boolean {
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    if (code >= 0xd800 && code <= 0xdbff) {
      const next = text.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) i++;
      else return true;
    } else if (code >= 0xdc00 && code <= 0xdfff) {
      return true;
    }
  }
  return false;
}

function normalizeText(raw: string, maxScalars: number, multiline: boolean): string | null {
  if (typeof raw !== "string" || hasLoneSurrogate(raw)) return null;
  const text = multiline ? raw.replace(/\r\n/g, "\n") : raw;
  const trimmed = text.replace(/^[\s\u0085\uFEFF]+|[\s\u0085\uFEFF]+$/g, "");
  const forbidden = multiline
    ? /[\p{Cc}\p{Cs}]/u.test(trimmed.replace(/\n/g, ""))
    : /[\p{Cc}\p{Cs}\u2028\u2029]/u.test(trimmed);
  if (forbidden) return null;
  if ([...trimmed].length > maxScalars) return null;
  return trimmed;
}

const kindOrder = (kind: MarkerKind) => MARKER_KINDS.indexOf(kind);

export function normalizeMetaBody(body: MetaBody, durationMs: number): MetaBody | null {
  if (!KEEP_STATUSES.includes(body.keep_status)) return null;
  const title = normalizeText(body.title, MAX_TITLE_SCALARS, false);
  const note = normalizeText(body.note, MAX_NOTE_SCALARS, true);
  if (title === null || note === null) return null;

  if (!Array.isArray(body.tags) || body.tags.length > MAX_TAGS) return null;
  const tags: string[] = [];
  const seenTags = new Set<string>();
  for (const rawTag of body.tags) {
    const tag = normalizeText(rawTag, MAX_TAG_SCALARS, false);
    if (!tag) return null;
    const folded = tag.toLowerCase();
    if (seenTags.has(folded)) return null;
    seenTags.add(folded);
    tags.push(tag);
  }

  if (!Array.isArray(body.markers) || body.markers.length > MAX_MARKERS) return null;
  const markers: MarkerDto[] = [];
  for (const m of body.markers) {
    if (!MARKER_KINDS.includes(m.kind)) return null;
    if (!Number.isSafeInteger(m.at_ms) || m.at_ms < 0 || m.at_ms > durationMs) return null;
    const label = normalizeText(m.label, MAX_MARKER_LABEL_SCALARS, false);
    if (label === null || (m.kind === "note" && !label)) return null;
    markers.push({ kind: m.kind, at_ms: m.at_ms, label });
  }
  markers.sort((a, b) => a.at_ms - b.at_ms || kindOrder(a.kind) - kindOrder(b.kind));
  for (let i = 1; i < markers.length; i++) {
    if (markers[i].at_ms === markers[i - 1].at_ms && markers[i].kind === markers[i - 1].kind) {
      return null;
    }
  }

  return { keep_status: body.keep_status, title, note, tags, markers };
}

export function metaBodiesEqual(a: MetaBody, b: MetaBody): boolean {
  if (a.keep_status !== b.keep_status || a.title !== b.title || a.note !== b.note) return false;
  if (a.tags.length !== b.tags.length || a.markers.length !== b.markers.length) return false;
  for (let i = 0; i < a.tags.length; i++) if (a.tags[i] !== b.tags[i]) return false;
  for (let i = 0; i < a.markers.length; i++) {
    const x = a.markers[i];
    const y = b.markers[i];
    if (x.kind !== y.kind || x.at_ms !== y.at_ms || x.label !== y.label) return false;
  }
  return true;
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
const text: Check = v => typeof v === "string";
const list = (check: Check): Check => v => Array.isArray(v) && v.every(check);

const markerShape = exact<MarkerDto>({
  kind: oneOf(...MARKER_KINDS),
  at_ms: ms,
  label: text,
});
const bodyShape = exact<MetaBody>({
  keep_status: oneOf(...KEEP_STATUSES),
  title: text,
  note: text,
  tags: list(text),
  markers: list(markerShape),
});
const dtoShape = exact<TakeMetaDto>({
  take_id: isHex,
  meta_revision: v => isU64(v) && v !== "0",
  updated_at_utc: text,
  body: bodyShape,
});
const canonicalDto: Check = v => {
  if (!dtoShape(v)) return false;
  const normalized = normalizeMetaBody(v.body, Number.MAX_SAFE_INTEGER);
  return !!normalized && metaBodiesEqual(normalized, v.body);
};

type Op<K extends MetaRequest["op"]> = Extract<MetaRequest, { op: K }>;
const requests = [
  exact<Op<"list_meta">>({ op: oneOf("list_meta") }),
  exact<Op<"get_meta">>({ op: oneOf("get_meta"), take_id: isHex }),
  exact<Op<"set_meta">>({
    op: oneOf("set_meta"),
    take_id: isHex,
    expected_revision: isU64,
    body: bodyShape,
  }),
  exact<Op<"replace_damaged_meta">>({
    op: oneOf("replace_damaged_meta"),
    take_id: isHex,
    body: bodyShape,
  }),
];

type Variant<K extends MetaReply["kind"]> = Extract<MetaReply, { kind: K }>;
const replies = [
  exact<Variant<"disabled">>({ kind: oneOf("disabled"), reason: oneOf(...libraryReasons) }),
  exact<Variant<"meta_list">>({
    kind: oneOf("meta_list"),
    metas: list(canonicalDto),
    unreadable: list(isHex),
  }),
  exact<Variant<"meta">>({
    kind: oneOf("meta"),
    take_id: isHex,
    meta: v => v === null || canonicalDto(v),
  }),
  exact<Variant<"meta_saved">>({
    kind: oneOf("meta_saved"),
    meta: canonicalDto,
  }),
  exact<Variant<"rejected">>({
    kind: oneOf("rejected"),
    code: oneOf(...codes),
    message: text,
  }),
];

export function parseMetaRequest(v: unknown): MetaRequest {
  for (const check of requests) if (check(v)) return v;
  throw new Error("Invalid meta_step request");
}

export function parseMetaReply(v: unknown): MetaReply {
  for (const check of replies) if (check(v)) return v;
  throw new Error("Invalid meta_step reply");
}
