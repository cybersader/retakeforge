import { invoke } from "@tauri-apps/api/core";
import type { PackPort } from "../ipc/packs";
import type { ReviewPort } from "../ipc/review";
import type { MetaPort } from "../ipc/takeMeta";
import type { ThumbPort } from "../ipc/takeThumb";
import type { TakeGroup } from "../packs/registry";
import type { ProjectApi } from "../state/projectStore";
import { isHex, isU64, type Hex } from "../types/delayLoop";
import { parsePackReply, parsePackRequest, type PackReply, type PackRequest } from "../types/packs";
import type { Marker, MarkerType, Project, Segment, Take, TakeState } from "../types/primitives";
import {
  parseReviewReply,
  parseReviewRequest,
  type ReviewReply,
  type ReviewRequest,
  type ReviewTakeDto,
} from "../types/review";
import {
  MARKER_KINDS,
  MAX_MARKER_LABEL_SCALARS,
  MAX_MARKERS,
  MAX_NOTE_SCALARS,
  MAX_TAG_SCALARS,
  MAX_TAGS,
  MAX_TITLE_SCALARS,
  normalizeMetaBody,
  parseMetaReply,
  parseMetaRequest,
  type KeepStatus,
  type MarkerDto,
  type MarkerKind,
  type MetaBody,
  type MetaReply,
  type MetaRequest,
  type TakeMetaDto,
} from "../types/takeMeta";
import {
  MAX_GOPS,
  MAX_STRIP_TILES,
  parseThumbReply,
  parseThumbRequest,
  sampleStrip,
  type FrameSpanDto,
  type ThumbReply,
  type ThumbRequest,
  type ThumbSize,
} from "../types/takeThumb";
import { currentDataMode } from "./dataMode";
import { log } from "../logger";
import { createPollFailureTracker, sanitizeLogError } from "./failureMessages";
import { hasTauri } from "./globalKeymap";
import type { LibrarySource } from "./librarySource";
import { buildSimFrames, defaultRenderSimFrame, type SimFrameRenderer } from "./simThumbRenderer";
import { requestThumb, tauriThumb } from "./thumbScheduler";

const MIN_TRIM_MS = 500;
const TRIM_STORAGE_PREFIX = "rf-creator-library-trim:v1:";
const META_STORAGE_PREFIX = "rf-creator-library-meta:v1:";

export interface CreatorLibrarySourceOptions {
  liveMedia?: boolean;
  storage?: Storage | null;
  renderFrame?: SimFrameRenderer;
  getGopDurations?: (firstSeq: number, lastSeq: number) => Promise<Array<[number, number]>>;
  fetchThumb?: (seq: number, prio?: number) => Promise<string | null>;
  runLocalMetaWrite?: (fn: () => void) => void;
}

interface TakeEntry {
  hex: Hex;
  segment: Segment;
  take: Take;
  segmentLabel: string;
  takeIndex: number;
}

interface ListedSnapshot {
  duration_ms: number;
  bytes: string;
}

interface StoredTrimRecord {
  start: number;
  end: number;
  revision: string;
}

interface StoredMetaRecord {
  title: string;
  note: string;
  tags: string[];
  removedMarkerIds: number[];
  markerKinds?: Record<string, MarkerKind>;
  revision: string;
  updatedAtUtc: string;
}

interface LiveThumbIndex {
  duration_ms: number;
  frames: FrameSpanDto[];
  gopToSeq: Map<number, number>;
}

function defaultLiveMedia(): boolean {
  if (!hasTauri() || typeof location === "undefined") return false;
  return currentDataMode() === "live";
}

function fallbackHex(projectId: number, takeId: number): Hex {
  const p = Math.max(0, Math.trunc(projectId)).toString(16).padStart(14, "0").slice(-14);
  const t = Math.max(0, Math.trunc(takeId)).toString(16).padStart(16, "0").slice(-16);
  return `c0${p}${t}` as Hex;
}

function segmentTitle(seg: Segment): string {
  const trimmed = seg.label?.trim();
  return trimmed || `Segment ${seg.id}`;
}

function buildTakeEntries(project: Project): {
  entries: TakeEntry[];
  byHex: Map<Hex, TakeEntry>;
  hexByTakeId: Map<number, Hex>;
} {
  const ownerCounts = new Map<string, number>();
  for (const seg of project.segments) {
    for (const take of seg.takes) {
      if (take.takeOwnershipId && isHex(take.takeOwnershipId)) {
        ownerCounts.set(take.takeOwnershipId, (ownerCounts.get(take.takeOwnershipId) ?? 0) + 1);
      }
    }
  }

  const entries: TakeEntry[] = [];
  const byHex = new Map<Hex, TakeEntry>();
  const hexByTakeId = new Map<number, Hex>();
  const usedHex = new Set<string>();

  for (const seg of project.segments) {
    const segLabel = segmentTitle(seg);
    for (let i = 0; i < seg.takes.length; i++) {
      const take = seg.takes[i];
      let hex: Hex =
        take.takeOwnershipId && isHex(take.takeOwnershipId) && ownerCounts.get(take.takeOwnershipId) === 1
          ? take.takeOwnershipId
          : fallbackHex(project.id, take.id);
      if (usedHex.has(hex)) {
        hex = fallbackHex(project.id, take.id);
        let salt = 1;
        while (usedHex.has(hex)) {
          hex = fallbackHex(project.id + salt, take.id);
          salt++;
        }
      }
      usedHex.add(hex);
      const entry: TakeEntry = {
        hex,
        segment: seg,
        take,
        segmentLabel: segLabel,
        takeIndex: i,
      };
      entries.push(entry);
      byHex.set(hex, entry);
      hexByTakeId.set(take.id, hex);
    }
  }

  return { entries, byHex, hexByTakeId };
}

function computeBytes(durationMs: number): string {
  return String(Math.max(1024, Math.round(durationMs * 720)));
}

function takeStateToKeepStatus(state: TakeState): KeepStatus {
  switch (state) {
    case "active":
      return "good";
    case "alternative":
      return "alternative";
    case "discarded":
    case "superseded":
    case "abandoned":
      return "discarded";
  }
}

function sanitizeText(raw: string, maxScalars: number, multiline: boolean): string {
  const cleaned = multiline
    ? raw.replace(/\r\n/g, "\n").replace(/[^\S\n]*[\p{Cc}\p{Cs}]/gu, match => (match === "\n" ? "\n" : ""))
    : raw.replace(/[\p{Cc}\p{Cs}\u2028\u2029]/gu, " ");
  const trimmed = cleaned.replace(/^[\s\u0085\uFEFF]+|[\s\u0085\uFEFF]+$/g, "");
  const chars = [...trimmed];
  return chars.length <= maxScalars ? trimmed : chars.slice(0, maxScalars).join("");
}

function naturalMarkerKind(type: MarkerType, behaviorKind: string | undefined, label: string): MarkerKind {
  if (type === "chapter" || behaviorKind === "promote-to-chapter") return "chapter";
  if (type === "star") return "highlight";
  if (type === "retry-from" || behaviorKind === "retry-take") return "retry";
  return label ? "note" : "highlight";
}

function takeProjectSig(take: Take): string {
  return JSON.stringify([
    take.state,
    take.markers.map(m => [m.id, m.positionMs, m.type, m.label, m.behavior?.kind ?? ""]),
  ]);
}

function readJsonMap<T>(storage: Storage | null, key: string): Record<string, T> {
  if (!storage) return {};
  try {
    const raw = storage.getItem(key);
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
    return parsed as Record<string, T>;
  } catch {
    return {};
  }
}

const storageWriteFailures = createPollFailureTracker();

function writeJsonMap<T>(storage: Storage | null, key: string, map: Record<string, T>): void {
  if (!storage) return;
  try {
    storage.setItem(key, JSON.stringify(map));
    storageWriteFailures.recordSuccess();
  } catch (error) {
    const reason = sanitizeLogError(error);
    storageWriteFailures.recordFailure(reason, () => {
      log.warn("library", "Library edits not saved to local storage", {
        command: "storage.setItem",
        error: reason,
      });
    });
  }
}

function arrayBufferToBase64(buf: ArrayBuffer): string {
  const bytes = new Uint8Array(buf);
  let binary = "";
  const chunkSize = 0x8000;
  for (let i = 0; i < bytes.length; i += chunkSize) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunkSize));
  }
  return btoa(binary);
}

async function uriToRawBase64(uri: string): Promise<string | null> {
  if (!uri) return null;
  if (uri.startsWith("data:")) {
    const comma = uri.indexOf(",");
    const b64 = comma >= 0 ? uri.slice(comma + 1) : "";
    return b64 || null;
  }
  if (uri.startsWith("blob:")) {
    try {
      const response = await fetch(uri);
      if (!response.ok) return null;
      const buf = await response.arrayBuffer();
      return buf.byteLength > 0 ? arrayBufferToBase64(buf) : null;
    } catch {
      return null;
    }
  }
  return uri;
}

export function createCreatorLibrarySource(
  proj: ProjectApi,
  options: CreatorLibrarySourceOptions = {},
): LibrarySource {
  const liveMedia = options.liveMedia ?? defaultLiveMedia();
  const storage =
    options.storage !== undefined
      ? options.storage
      : typeof localStorage !== "undefined"
        ? localStorage
        : null;
  const renderFrame = options.renderFrame ?? defaultRenderSimFrame;
  const getGopDurations =
    options.getGopDurations ??
    ((firstSeq: number, lastSeq: number) =>
      invoke<Array<[number, number]>>("get_gop_durations", { firstSeq, lastSeq }));
  const fetchThumb =
    options.fetchThumb ?? ((seq: number, prio?: number) => requestThumb(seq, tauriThumb, prio));

  let tokenSeq = 1;
  const listedSnapshots = new Map<Hex, ListedSnapshot>();
  const seenProjectSig = new Map<Hex, string>();
  const liveThumbIndex = new Map<Hex, LiveThumbIndex>();

  const trimKey = () => `${TRIM_STORAGE_PREFIX}${proj.project.id}`;
  const metaKey = () => `${META_STORAGE_PREFIX}${proj.project.id}`;

  function nextTokenHex(): Hex {
    return `c1${(tokenSeq++).toString(16).padStart(30, "0")}` as Hex;
  }

  function loadTrimMap(): Record<string, StoredTrimRecord> {
    return readJsonMap<StoredTrimRecord>(storage, trimKey());
  }

  function saveTrimMap(map: Record<string, StoredTrimRecord>): void {
    writeJsonMap(storage, trimKey(), map);
  }

  function loadMetaMap(): Record<string, StoredMetaRecord> {
    return readJsonMap<StoredMetaRecord>(storage, metaKey());
  }

  function saveMetaMap(map: Record<string, StoredMetaRecord>): void {
    writeJsonMap(storage, metaKey(), map);
  }

  function eligibleEntries(): {
    entries: TakeEntry[];
    byHex: Map<Hex, TakeEntry>;
    hexByTakeId: Map<number, Hex>;
  } {
    const all = buildTakeEntries(proj.project);
    const eligible = all.entries.filter(e => Number.isFinite(e.take.durationMs) && e.take.durationMs > 0);
    const byHex = new Map<Hex, TakeEntry>();
    const hexByTakeId = new Map<number, Hex>();
    for (const e of eligible) {
      byHex.set(e.hex, e);
      hexByTakeId.set(e.take.id, e.hex);
    }
    return { entries: eligible, byHex, hexByTakeId };
  }

  function snapshotFor(entry: TakeEntry): ListedSnapshot {
    const existing = listedSnapshots.get(entry.hex);
    if (existing) return existing;
    const duration_ms = Math.max(1, Math.round(entry.take.durationMs));
    return { duration_ms, bytes: computeBytes(duration_ms) };
  }

  function readTrim(hex: Hex, durationMs: number, trimMap: Record<string, StoredTrimRecord>) {
    const rec = trimMap[hex];
    if (
      rec &&
      typeof rec.start === "number" &&
      typeof rec.end === "number" &&
      Number.isFinite(rec.start) &&
      Number.isFinite(rec.end) &&
      isU64(rec.revision)
    ) {
      const start = Math.max(0, Math.min(Math.round(rec.start), durationMs - 1));
      const end = Math.max(start + 1, Math.min(Math.round(rec.end), durationMs));
      return {
        trim_start_ms: start,
        trim_end_ms: end,
        trimmed: start > 0 || end < durationMs,
        trim_revision: rec.revision,
      };
    }
    return {
      trim_start_ms: 0,
      trim_end_ms: durationMs,
      trimmed: false,
      trim_revision: "0",
    };
  }

  function buildReviewTakeDto(
    entry: TakeEntry,
    snap: ListedSnapshot,
    trimMap: Record<string, StoredTrimRecord>,
  ): ReviewTakeDto {
    const trim = readTrim(entry.hex, snap.duration_ms, trimMap);
    return {
      take_id: entry.hex,
      created_at_utc: entry.take.recordedAt || proj.project.createdAt || new Date().toISOString(),
      duration_ms: snap.duration_ms,
      bytes: snap.bytes,
      audio_origin: "real_paired",
      trim_start_ms: trim.trim_start_ms,
      trim_end_ms: trim.trim_end_ms,
      trimmed: trim.trimmed,
      trim_revision: trim.trim_revision,
      release_authorized: false,
      release_count: 0,
    };
  }

  function syncExternalMetaRevision(
    entry: TakeEntry,
    metaMap: Record<string, StoredMetaRecord>,
  ): { record: StoredMetaRecord | undefined; dirty: boolean } {
    const sig = takeProjectSig(entry.take);
    const prevSig = seenProjectSig.get(entry.hex);
    seenProjectSig.set(entry.hex, sig);
    const existing = metaMap[entry.hex];
    if (prevSig !== undefined && prevSig !== sig) {
      const baseRev = existing && isU64(existing.revision) && existing.revision !== "0" ? BigInt(existing.revision) : 1n;
      const next: StoredMetaRecord = existing
        ? { ...existing, revision: (baseRev + 1n).toString(), updatedAtUtc: new Date().toISOString() }
        : {
            title: "",
            note: sanitizeText(entry.take.notes.map(n => n.body).join("\n"), MAX_NOTE_SCALARS, true),
            tags: sanitizeInitialTags(entry.take.tags),
            removedMarkerIds: [],
            revision: (baseRev + 1n).toString(),
            updatedAtUtc: new Date().toISOString(),
          };
      metaMap[entry.hex] = next;
      return { record: next, dirty: true };
    }
    return { record: existing, dirty: false };
  }

  function sanitizeInitialTags(rawTags: readonly string[]): string[] {
    const out: string[] = [];
    const seen = new Set<string>();
    for (const raw of rawTags) {
      if (out.length >= MAX_TAGS) break;
      const clean = sanitizeText(raw, MAX_TAG_SCALARS, false);
      if (!clean) continue;
      const folded = clean.toLowerCase();
      if (seen.has(folded)) continue;
      seen.add(folded);
      out.push(clean);
    }
    return out;
  }

  function projectMarkers(
    take: Take,
    durationMs: number,
    stored: StoredMetaRecord | undefined,
  ): { dtos: MarkerDto[]; visible: Array<{ marker: Marker; dto: MarkerDto }> } {
    const removed = new Set<number>(stored?.removedMarkerIds ?? []);
    const overrides = stored?.markerKinds ?? {};
    const pairs: Array<{ marker: Marker; dto: MarkerDto }> = [];
    const seenKeys = new Set<string>();

    for (const m of take.markers) {
      if (removed.has(m.id)) continue;
      const at_ms = Math.max(0, Math.min(durationMs, Math.round(m.positionMs)));
      const label = sanitizeText(m.label ?? "", MAX_MARKER_LABEL_SCALARS, false);
      let kind = naturalMarkerKind(m.type, m.behavior?.kind, label);
      const override = overrides[String(m.id)];
      if (
        kind !== "chapter" &&
        override &&
        MARKER_KINDS.includes(override) &&
        !(override === "note" && !label)
      ) {
        kind = override;
      }
      const dedupeKey = `${at_ms}:${kind}`;
      if (seenKeys.has(dedupeKey)) continue;
      seenKeys.add(dedupeKey);
      pairs.push({ marker: m, dto: { kind, at_ms, label } });
      if (pairs.length >= MAX_MARKERS) break;
    }

    pairs.sort(
      (a, b) =>
        a.dto.at_ms - b.dto.at_ms ||
        MARKER_KINDS.indexOf(a.dto.kind) - MARKER_KINDS.indexOf(b.dto.kind),
    );
    return { dtos: pairs.map(p => p.dto), visible: pairs };
  }

  function buildTakeMetaDto(entry: TakeEntry, stored: StoredMetaRecord | undefined): TakeMetaDto {
    const snap = snapshotFor(entry);
    const { dtos } = projectMarkers(entry.take, snap.duration_ms, stored);
    const rawBody: MetaBody = {
      keep_status: takeStateToKeepStatus(entry.take.state),
      title: stored ? sanitizeText(stored.title, MAX_TITLE_SCALARS, false) : "",
      note: stored
        ? sanitizeText(stored.note, MAX_NOTE_SCALARS, true)
        : sanitizeText(entry.take.notes.map(n => n.body).join("\n"), MAX_NOTE_SCALARS, true),
      tags: stored ? sanitizeInitialTags(stored.tags) : sanitizeInitialTags(entry.take.tags),
      markers: dtos,
    };
    const body =
      normalizeMetaBody(rawBody, snap.duration_ms) ?? {
        keep_status: rawBody.keep_status,
        title: "",
        note: "",
        tags: [],
        markers: [],
      };
    const revision =
      stored && isU64(stored.revision) && stored.revision !== "0" ? stored.revision : "1";
    return {
      take_id: entry.hex,
      meta_revision: revision,
      updated_at_utc: stored?.updatedAtUtc || entry.take.modifiedAt || entry.take.recordedAt || new Date().toISOString(),
      body,
    };
  }

  async function ensureLiveIndex(entry: TakeEntry): Promise<LiveThumbIndex | null> {
    const cached = liveThumbIndex.get(entry.hex);
    if (cached) return cached;
    const { firstGopIndex, lastGopIndex } = entry.take.bufferRange;
    if (
      !Number.isInteger(firstGopIndex) ||
      !Number.isInteger(lastGopIndex) ||
      lastGopIndex < firstGopIndex
    ) {
      return null;
    }
    let durs: Array<[number, number]>;
    try {
      durs = await getGopDurations(firstGopIndex, lastGopIndex);
    } catch {
      return null;
    }
    if (!Array.isArray(durs) || durs.length === 0) return null;

    let cursor = 0;
    const allSpans: Array<{ seq: number; start_ms: number; end_ms: number }> = [];
    for (const [seq, rawDur] of durs) {
      const dur = Math.max(1, Math.round(rawDur));
      allSpans.push({ seq, start_ms: cursor, end_ms: cursor + dur });
      cursor += dur;
    }
    const totalDuration = cursor;
    const frames: FrameSpanDto[] = [];
    const gopToSeq = new Map<number, number>();

    if (allSpans.length <= MAX_GOPS) {
      for (let i = 0; i < allSpans.length; i++) {
        frames.push({ gop: i, start_ms: allSpans[i].start_ms, end_ms: allSpans[i].end_ms });
        gopToSeq.set(i, allSpans[i].seq);
      }
    } else {
      for (let i = 0; i < MAX_GOPS; i++) {
        const srcIdx = Math.floor((i * allSpans.length) / MAX_GOPS);
        const nextSrcIdx = Math.floor(((i + 1) * allSpans.length) / MAX_GOPS);
        const lastIdx = Math.max(srcIdx, nextSrcIdx - 1);
        frames.push({
          gop: i,
          start_ms: allSpans[srcIdx].start_ms,
          end_ms: allSpans[lastIdx].end_ms,
        });
        gopToSeq.set(i, allSpans[srcIdx].seq);
      }
    }

    const built: LiveThumbIndex = { duration_ms: totalDuration, frames, gopToSeq };
    liveThumbIndex.set(entry.hex, built);
    return built;
  }

  const reviewPort: ReviewPort = {
    async step(rawRequest: ReviewRequest): Promise<ReviewReply> {
      const request = parseReviewRequest(rawRequest);
      let reply: ReviewReply;
      switch (request.op) {
        case "describe": {
          const { entries } = eligibleEntries();
          reply = {
            kind: "ready",
            saved_count: entries.length,
            min_trim_ms: MIN_TRIM_MS,
            library_ready: true,
            only_tv: false,
          };
          break;
        }
        case "list": {
          const { entries } = eligibleEntries();
          const trimMap = loadTrimMap();
          listedSnapshots.clear();
          const takes = entries.map(entry => {
            const duration_ms = Math.max(1, Math.round(entry.take.durationMs));
            const snap: ListedSnapshot = { duration_ms, bytes: computeBytes(duration_ms) };
            listedSnapshots.set(entry.hex, snap);
            return buildReviewTakeDto(entry, snap, trimMap);
          });
          reply = { kind: "takes", takes };
          break;
        }
        case "open_media": {
          const { byHex } = eligibleEntries();
          const entry = byHex.get(request.take_id);
          if (!entry) {
            reply = { kind: "rejected", code: "not_found", message: "This Take was not found." };
          } else {
            const snap = snapshotFor(entry);
            reply = {
              kind: "media_grant",
              take_id: entry.hex,
              media_token: nextTokenHex(),
              bytes: snap.bytes,
              duration_ms: snap.duration_ms,
            };
          }
          break;
        }
        case "close_media":
          reply = { kind: "closed" };
          break;
        case "set_trim": {
          const { byHex } = eligibleEntries();
          const entry = byHex.get(request.take_id);
          if (!entry) {
            reply = { kind: "rejected", code: "not_found", message: "This Take was not found." };
          } else {
            const snap = snapshotFor(entry);
            const trimMap = loadTrimMap();
            const current = readTrim(entry.hex, snap.duration_ms, trimMap);
            if (current.trim_revision !== request.expected_revision) {
              reply = {
                kind: "rejected",
                code: "stale_revision",
                message: "This trim has changed. Reload the Take and try again.",
              };
            } else {
              const start = Math.round(request.trim_start_ms);
              const end = Math.round(request.trim_end_ms);
              if (
                start < 0 ||
                end > snap.duration_ms ||
                start >= end ||
                end - start < MIN_TRIM_MS
              ) {
                reply = {
                  kind: "rejected",
                  code: "invalid_range",
                  message: "Keep at least 500 ms within the original Take.",
                };
              } else {
                const nextRev = (BigInt(current.trim_revision) + 1n).toString();
                trimMap[entry.hex] = { start, end, revision: nextRev };
                saveTrimMap(trimMap);
                reply = { kind: "trimmed", take: buildReviewTakeDto(entry, snap, trimMap) };
              }
            }
          }
          break;
        }
        case "reset_trim": {
          const { byHex } = eligibleEntries();
          const entry = byHex.get(request.take_id);
          if (!entry) {
            reply = { kind: "rejected", code: "not_found", message: "This Take was not found." };
          } else {
            const snap = snapshotFor(entry);
            const trimMap = loadTrimMap();
            const current = readTrim(entry.hex, snap.duration_ms, trimMap);
            if (current.trim_revision !== request.expected_revision) {
              reply = {
                kind: "rejected",
                code: "stale_revision",
                message: "This trim has changed. Reload the Take and try again.",
              };
            } else {
              const nextRev = (BigInt(current.trim_revision) + 1n).toString();
              trimMap[entry.hex] = { start: 0, end: snap.duration_ms, revision: nextRev };
              saveTrimMap(trimMap);
              reply = { kind: "trimmed", take: buildReviewTakeDto(entry, snap, trimMap) };
            }
          }
          break;
        }
        case "prepare_export":
        case "confirm_export":
        case "open_export_folder":
          reply = {
            kind: "rejected",
            code: "export_unavailable",
            message: "Export project takes from Export-Prep.",
          };
          break;
        case "cancel_export":
          reply = { kind: "export_cancelled" };
          break;
      }
      return parseReviewReply(reply);
    },
  };

  const metaPort: MetaPort = {
    async step(rawRequest: MetaRequest): Promise<MetaReply> {
      const request = parseMetaRequest(rawRequest);
      let reply: MetaReply;
      switch (request.op) {
        case "list_meta": {
          const { entries } = eligibleEntries();
          const metaMap = loadMetaMap();
          let dirty = false;
          const metas: TakeMetaDto[] = [];
          for (const entry of entries) {
            const synced = syncExternalMetaRevision(entry, metaMap);
            if (synced.dirty) dirty = true;
            metas.push(buildTakeMetaDto(entry, synced.record));
          }
          if (dirty) saveMetaMap(metaMap);
          metas.sort((a, b) => a.take_id.localeCompare(b.take_id));
          reply = { kind: "meta_list", metas, unreadable: [] };
          break;
        }
        case "get_meta": {
          const { byHex } = eligibleEntries();
          const entry = byHex.get(request.take_id);
          if (!entry) {
            reply = { kind: "rejected", code: "not_found", message: "This Take was not found." };
          } else {
            const metaMap = loadMetaMap();
            const synced = syncExternalMetaRevision(entry, metaMap);
            if (synced.dirty) saveMetaMap(metaMap);
            reply = {
              kind: "meta",
              take_id: entry.hex,
              meta: buildTakeMetaDto(entry, synced.record),
            };
          }
          break;
        }
        case "set_meta": {
          const { byHex } = eligibleEntries();
          const entry = byHex.get(request.take_id);
          if (!entry) {
            reply = { kind: "rejected", code: "not_found", message: "This Take was not found." };
          } else {
            const snap = snapshotFor(entry);
            const normalized = normalizeMetaBody(request.body, snap.duration_ms);
            if (!normalized) {
              reply = {
                kind: "rejected",
                code: "invalid_meta",
                message: "Check the title, note, tags and markers and try again.",
              };
            } else {
              const metaMap = loadMetaMap();
              const synced = syncExternalMetaRevision(entry, metaMap);
              if (synced.dirty) saveMetaMap(metaMap);
              const currentRev =
                synced.record && isU64(synced.record.revision) && synced.record.revision !== "0"
                  ? synced.record.revision
                  : "1";
              if (currentRev !== request.expected_revision) {
                reply = {
                  kind: "rejected",
                  code: "stale_revision",
                  message: "These details have changed. Reload the Take and try again.",
                };
              } else {
                const segId = entry.segment.id;
                const takeId = entry.take.id;
                const { visible } = projectMarkers(entry.take, snap.duration_ms, synced.record);
                const removedIds = new Set<number>(synced.record?.removedMarkerIds ?? []);
                const markerKinds: Record<string, MarkerKind> = {
                  ...(synced.record?.markerKinds ?? {}),
                };

                const runWrite = options.runLocalMetaWrite ?? ((fn: () => void) => fn());
                runWrite(() => {
                  if (normalized.keep_status === "good" && entry.take.state !== "active") {
                    proj.actions.setTakeState(segId, takeId, "active");
                  } else if (
                    normalized.keep_status === "alternative" &&
                    entry.take.state !== "alternative"
                  ) {
                    proj.actions.setTakeState(segId, takeId, "alternative");
                  } else if (
                    normalized.keep_status === "discarded" &&
                    entry.take.state !== "discarded" &&
                    entry.take.state !== "superseded" &&
                    entry.take.state !== "abandoned"
                  ) {
                    proj.actions.setTakeState(segId, takeId, "discarded");
                  }

                  const usedVisible = new Set<number>();
                  const paired = new Map<number, number>();

                  for (let di = 0; di < normalized.markers.length; di++) {
                    const dm = normalized.markers[di];
                    const matchIdx = visible.findIndex(
                      (v, vi) => !usedVisible.has(vi) && v.dto.at_ms === dm.at_ms && v.dto.kind === dm.kind,
                    );
                    if (matchIdx >= 0) {
                      usedVisible.add(matchIdx);
                      paired.set(di, matchIdx);
                    }
                  }
                  for (let di = 0; di < normalized.markers.length; di++) {
                    if (paired.has(di)) continue;
                    const dm = normalized.markers[di];
                    const matchIdx = visible.findIndex(
                      (v, vi) => !usedVisible.has(vi) && v.dto.at_ms === dm.at_ms,
                    );
                    if (matchIdx >= 0) {
                      usedVisible.add(matchIdx);
                      paired.set(di, matchIdx);
                    }
                  }

                  for (const [di, vi] of paired) {
                    const dm = normalized.markers[di];
                    const pm = visible[vi].marker;
                    if ((pm.label ?? "").trim() !== dm.label) {
                      proj.actions.setMarkerLabel(segId, takeId, pm.id, dm.label);
                    }
                    const isPromoted =
                      pm.type === "chapter" || pm.behavior?.kind === "promote-to-chapter";
                    const wantChapter = dm.kind === "chapter";
                    if (isPromoted !== wantChapter && pm.type !== "chapter") {
                      proj.actions.togglePromote(segId, takeId, pm.id);
                    }
                    const expectedNatural = naturalMarkerKind(
                      pm.type,
                      wantChapter ? "promote-to-chapter" : undefined,
                      dm.label,
                    );
                    if (dm.kind !== "chapter" && expectedNatural !== dm.kind) {
                      markerKinds[String(pm.id)] = dm.kind;
                    } else {
                      delete markerKinds[String(pm.id)];
                    }
                  }

                  for (let vi = 0; vi < visible.length; vi++) {
                    if (usedVisible.has(vi)) continue;
                    const pm = visible[vi].marker;
                    removedIds.add(pm.id);
                    delete markerKinds[String(pm.id)];
                  }

                  for (let di = 0; di < normalized.markers.length; di++) {
                    if (paired.has(di)) continue;
                    const dm = normalized.markers[di];
                    const currentTake = proj.project.segments
                      .find(s => s.id === segId)
                      ?.takes.find(t => t.id === takeId);
                    const beforeIds = new Set<number>(currentTake?.markers.map(m => m.id) ?? []);
                    proj.actions.addMarker(
                      segId,
                      takeId,
                      dm.at_ms,
                      dm.label,
                      dm.kind === "chapter" ? { kind: "promote-to-chapter" } : undefined,
                    );
                    const afterTake = proj.project.segments
                      .find(s => s.id === segId)
                      ?.takes.find(t => t.id === takeId);
                    const added = afterTake?.markers.find(m => !beforeIds.has(m.id));
                    if (added && dm.kind !== "chapter") {
                      const expectedNatural = naturalMarkerKind(added.type, added.behavior?.kind, dm.label);
                      if (expectedNatural !== dm.kind) {
                        markerKinds[String(added.id)] = dm.kind;
                      }
                    }
                  }
                });

                const refreshedEntry = eligibleEntries().byHex.get(entry.hex) ?? entry;
                seenProjectSig.set(entry.hex, takeProjectSig(refreshedEntry.take));

                const nextRecord: StoredMetaRecord = {
                  title: normalized.title,
                  note: normalized.note,
                  tags: [...normalized.tags],
                  removedMarkerIds: Array.from(removedIds).sort((a, b) => a - b),
                  markerKinds: Object.keys(markerKinds).length > 0 ? markerKinds : undefined,
                  revision: (BigInt(currentRev) + 1n).toString(),
                  updatedAtUtc: new Date().toISOString(),
                };
                metaMap[entry.hex] = nextRecord;
                saveMetaMap(metaMap);
                reply = { kind: "meta_saved", meta: buildTakeMetaDto(refreshedEntry, nextRecord) };
              }
            }
          }
          break;
        }
        case "replace_damaged_meta": {
          const { byHex } = eligibleEntries();
          const entry = byHex.get(request.take_id);
          if (!entry) {
            reply = { kind: "rejected", code: "not_found", message: "This Take was not found." };
          } else {
            reply = {
              kind: "rejected",
              code: "stale_revision",
              message: "These details have changed. Reload the Take and try again.",
            };
          }
          break;
        }
      }
      return parseMetaReply(reply);
    },
  };

  const thumbPort: ThumbPort = {
    async step(rawRequest: ThumbRequest): Promise<ThumbReply> {
      const request = parseThumbRequest(rawRequest);
      let reply: ThumbReply;
      switch (request.op) {
        case "close":
          liveThumbIndex.clear();
          reply = { kind: "closed" };
          break;
        case "index": {
          const { byHex } = eligibleEntries();
          const entry = byHex.get(request.take_id);
          if (!entry) {
            reply = { kind: "rejected", code: "not_found", message: "This Take was not found." };
          } else if (liveMedia) {
            const indexed = await ensureLiveIndex(entry);
            if (!indexed) {
              reply = {
                kind: "rejected",
                code: "undecodable",
                message: "Thumbnails are unavailable for this Take.",
              };
            } else {
              reply = {
                kind: "indexed",
                take_id: entry.hex,
                duration_ms: indexed.duration_ms,
                frames: indexed.frames,
                strip: sampleStrip(indexed.frames.length, MAX_STRIP_TILES),
              };
            }
          } else {
            const snap = snapshotFor(entry);
            const frames = buildSimFrames(snap.duration_ms);
            reply = {
              kind: "indexed",
              take_id: entry.hex,
              duration_ms: snap.duration_ms,
              frames,
              strip: sampleStrip(frames.length, MAX_STRIP_TILES),
            };
          }
          break;
        }
        case "tile": {
          const { byHex } = eligibleEntries();
          const entry = byHex.get(request.take_id);
          if (!entry) {
            reply = { kind: "rejected", code: "not_found", message: "This Take was not found." };
          } else if (liveMedia) {
            const indexed = await ensureLiveIndex(entry);
            if (!indexed) {
              reply = {
                kind: "rejected",
                code: "undecodable",
                message: "Thumbnails are unavailable for this Take.",
              };
            } else {
              const span = indexed.frames[request.gop];
              const seq = indexed.gopToSeq.get(request.gop);
              if (!span || seq === undefined) {
                reply = {
                  kind: "rejected",
                  code: "invalid_frame",
                  message: "That thumbnail frame does not exist on this Take.",
                };
              } else {
                const uri = await fetchThumb(seq, request.size === "poster" ? 2 : 1);
                const jpegB64 = uri ? await uriToRawBase64(uri) : null;
                if (!jpegB64) {
                  reply = {
                    kind: "rejected",
                    code: "undecodable",
                    message: "That thumbnail frame could not be decoded.",
                  };
                } else {
                  const width = request.size === "poster" ? 384 : 192;
                  const height = request.size === "poster" ? 216 : 108;
                  reply = {
                    kind: "tile",
                    take_id: entry.hex,
                    gop: request.gop,
                    start_ms: span.start_ms,
                    end_ms: span.end_ms,
                    size: request.size as ThumbSize,
                    width,
                    height,
                    jpeg_b64: jpegB64,
                  };
                }
              }
            }
          } else {
            const snap = snapshotFor(entry);
            const frames = buildSimFrames(snap.duration_ms);
            const span = frames[request.gop];
            if (!span) {
              reply = {
                kind: "rejected",
                code: "invalid_frame",
                message: "That thumbnail frame does not exist on this Take.",
              };
            } else {
              const width = request.size === "poster" ? 384 : 192;
              const height = request.size === "poster" ? 216 : 108;
              reply = {
                kind: "tile",
                take_id: entry.hex,
                gop: request.gop,
                start_ms: span.start_ms,
                end_ms: span.end_ms,
                size: request.size as ThumbSize,
                width,
                height,
                jpeg_b64: renderFrame(
                  entry.hex,
                  request.gop,
                  span.start_ms,
                  snap.duration_ms,
                  width,
                  height,
                ),
              };
            }
          }
          break;
        }
      }
      return parseThumbReply(reply);
    },
  };

  const packPort: PackPort = {
    async step(rawRequest: PackRequest): Promise<PackReply> {
      parsePackRequest(rawRequest);
      return parsePackReply({ kind: "packs", packs: [], library_ready: true });
    },
  };

  function labelForTake(take: ReviewTakeDto, clipNumber: number): string {
    const entry = buildTakeEntries(proj.project).byHex.get(take.take_id);
    if (!entry) return `Clip ${clipNumber}`;
    return `${entry.segmentLabel}, Take ${entry.takeIndex + 1}`;
  }

  function sectionForTake(take: ReviewTakeDto): string | undefined {
    return buildTakeEntries(proj.project).byHex.get(take.take_id)?.segmentLabel;
  }

  function groupTakes(takes: readonly ReviewTakeDto[]): TakeGroup[] {
    const byId = new Map(takes.map(t => [t.take_id, t]));
    const { hexByTakeId } = buildTakeEntries(proj.project);
    const groups: TakeGroup[] = [];
    const placed = new Set<string>();

    for (const seg of proj.project.segments) {
      const segTakes: ReviewTakeDto[] = [];
      for (const take of seg.takes) {
        const hex = hexByTakeId.get(take.id);
        if (!hex) continue;
        const dto = byId.get(hex);
        if (!dto) continue;
        segTakes.push(dto);
        placed.add(hex);
      }
      if (segTakes.length > 0) {
        groups.push({ title: segmentTitle(seg), takes: segTakes });
      }
    }

    const leftover = takes.filter(t => !placed.has(t.take_id));
    if (leftover.length > 0) {
      groups.push({ title: "Other takes", takes: leftover });
    }
    return groups;
  }

  function creatorMediaForTake(takeId: Hex) {
    const entry = eligibleEntries().byHex.get(takeId);
    if (!entry) return undefined;
    const snap = snapshotFor(entry);
    return {
      firstSeq: entry.take.bufferRange.firstGopIndex,
      lastSeq: entry.take.bufferRange.lastGopIndex,
      durationMs: snap.duration_ms,
      name: `${entry.segmentLabel}, Take ${entry.takeIndex + 1}`,
    };
  }

  return {
    kind: "creator",
    reviewPort,
    metaPort,
    thumbPort,
    packPort,
    packs: [],
    capabilities: { exportRelease: false },
    backLabel: "Back to Forge",
    get subtitle() {
      return proj.project.name || "Project takes stay non-destructive";
    },
    emptyMessage: "No recorded takes yet.",
    syntheticVideo: !liveMedia,
    loadMediaBlob: async () => new Blob([], { type: "video/mp4" }),
    labelForTake,
    sectionForTake,
    groupTakes,
    creatorMediaForTake,
  };
}
