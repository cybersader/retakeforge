import type { LibrarySource, LibrarySourceKind } from "../lib/librarySource";
import { buildSimFrames, defaultRenderSimFrame } from "../lib/simThumbRenderer";
import { parseFinaDiveCodePreview } from "../packs/diving-forge/types";
import { reviewPacks } from "../packs/registry";
import { isHex, isU64, type Hex } from "../types/delayLoop";
import { parsePackReply, parsePackRequest, type PackAnnotationDto, type PackInfoDto, type PackReply, type PackRequest } from "../types/packs";
import { parseReviewReply, parseReviewRequest, type ExportPrepared, type ReviewReply, type ReviewRequest, type ReviewTakeDto } from "../types/review";
import {
  normalizeMetaBody,
  parseMetaReply,
  parseMetaRequest,
  type MetaReply,
  type MetaRequest,
  type TakeMetaDto,
} from "../types/takeMeta";
import {
  MAX_STRIP_TILES,
  parseThumbReply,
  parseThumbRequest,
  sampleStrip,
  type ThumbReply,
  type ThumbRequest,
  type ThumbSize,
} from "../types/takeThumb";
import type { PackPort } from "./packs";
import type { ReviewPort } from "./review";
import type { MetaPort } from "./takeMeta";
import type { ThumbPort } from "./takeThumb";

interface SimTakeSeed extends ReviewTakeDto {
  label?: string;
  section?: string;
}

const MIN_TRIM_MS = 500;

function hexId(seed: number): Hex {
  return seed.toString(16).padStart(32, "0") as Hex;
}

function defaultDvrSeeds(): SimTakeSeed[] {
  const today = new Date();
  const isoAt = (dayOffset: number, hour: number, minute: number) => {
    const d = new Date(today);
    d.setDate(today.getDate() - dayOffset);
    d.setHours(hour, minute, 0, 0);
    return d.toISOString();
  };
  return [
    {
      take_id: "44444444444444444444444444444444",
      created_at_utc: isoAt(0, 14, 18),
      duration_ms: 8400,
      bytes: "6120448",
      audio_origin: "synthetic_silence",
      trim_start_ms: 0,
      trim_end_ms: 8400,
      trimmed: false,
      trim_revision: "0",
      release_authorized: false,
      release_count: 0,
    },
    {
      take_id: "55555555555555555555555555555555",
      created_at_utc: isoAt(0, 14, 12),
      duration_ms: 6500,
      bytes: "4821904",
      audio_origin: "real_paired",
      trim_start_ms: 1000,
      trim_end_ms: 5500,
      trimmed: true,
      trim_revision: "1",
      release_authorized: true,
      release_count: 1,
    },
    {
      take_id: "66666666666666666666666666666666",
      created_at_utc: isoAt(0, 14, 5),
      duration_ms: 7200,
      bytes: "5189240",
      audio_origin: "synthetic_silence",
      trim_start_ms: 0,
      trim_end_ms: 7200,
      trimmed: false,
      trim_revision: "0",
      release_authorized: false,
      release_count: 0,
    },
    {
      take_id: "77777777777777777777777777777777",
      created_at_utc: isoAt(1, 17, 42),
      duration_ms: 9100,
      bytes: "6730112",
      audio_origin: "real_paired",
      trim_start_ms: 500,
      trim_end_ms: 7500,
      trimmed: true,
      trim_revision: "2",
      release_authorized: false,
      release_count: 0,
    },
  ];
}

function defaultCreatorSeeds(): SimTakeSeed[] {
  const today = new Date();
  const isoAt = (minuteOffset: number) => {
    const d = new Date(today.getTime() - minuteOffset * 60_000);
    return d.toISOString();
  };
  return [
    {
      take_id: "a1000000000000000000000000000001",
      created_at_utc: isoAt(4),
      duration_ms: 11200,
      bytes: "8421000",
      audio_origin: "real_paired",
      trim_start_ms: 0,
      trim_end_ms: 11200,
      trimmed: false,
      trim_revision: "0",
      release_authorized: false,
      release_count: 0,
      label: "Intro hook, take 3",
      section: "Intro",
    },
    {
      take_id: "a1000000000000000000000000000002",
      created_at_utc: isoAt(9),
      duration_ms: 9400,
      bytes: "7120400",
      audio_origin: "real_paired",
      trim_start_ms: 1000,
      trim_end_ms: 8000,
      trimmed: true,
      trim_revision: "1",
      release_authorized: true,
      release_count: 1,
      label: "Desk overhead walkthrough",
      section: "Demo",
    },
    {
      take_id: "a1000000000000000000000000000003",
      created_at_utc: isoAt(16),
      duration_ms: 6800,
      bytes: "5301200",
      audio_origin: "real_paired",
      trim_start_ms: 0,
      trim_end_ms: 6800,
      trimmed: false,
      trim_revision: "0",
      release_authorized: false,
      release_count: 0,
      label: "Outro CTA, clean read",
      section: "Outro",
    },
  ];
}

function defaultDvrPackAnnotations(): Map<string, PackAnnotationDto> {
  const now = new Date().toISOString();
  const make = (take_id: string, dive_code: string, board: string, note: string): [string, PackAnnotationDto] => {
    const label = parseFinaDiveCodePreview(dive_code);
    return [
      take_id,
      {
        pack_id: "diving-forge",
        take_id,
        revision: "1",
        updated_at_utc: now,
        data: {
          dive_code,
          board,
          note,
          code_scheme: label ? "fina" : "custom",
          dive_label: label,
        },
      },
    ];
  };
  return new Map<string, PackAnnotationDto>([
    make("44444444444444444444444444444444", "105B", "3m", "Hold pike through vertical entry"),
    make("55555555555555555555555555555555", "203C", "1m", "Clean hurdle takeoff"),
    make("66666666666666666666666666666666", "105B", "3m", "Slightly early open"),
  ]);
}

function stripSeed(seed: SimTakeSeed): ReviewTakeDto {
  return {
    take_id: seed.take_id,
    created_at_utc: seed.created_at_utc,
    duration_ms: seed.duration_ms,
    bytes: seed.bytes,
    audio_origin: seed.audio_origin,
    trim_start_ms: seed.trim_start_ms,
    trim_end_ms: seed.trim_end_ms,
    trimmed: seed.trimmed,
    trim_revision: seed.trim_revision,
    release_authorized: seed.release_authorized,
    release_count: seed.release_count,
  };
}

export interface ReviewSimOptions {
  damagedTakeIds?: readonly string[];
  shortTwoGopTake?: boolean;
  /** How far apart the places lie where a clip can be cut. */
  gopMs?: number;
  renderFrame?: (takeId: string, gop: number, startMs: number, durationMs: number, width: number, height: number) => string;
}

export interface SavedTakeInput {
  takeId?: string;
  durationMs: number;
  actualStartMs?: number;
  actualEndMs?: number;
  createdAtUtc?: string;
  label?: string;
  audioOrigin?: ReviewTakeDto["audio_origin"];
  bytes?: string;
}

export interface ReviewSim extends LibrarySource {
  addSavedTake(input: SavedTakeInput): ReviewTakeDto;
  getSavedCount(): number;
}

export function createReviewSim(kind: LibrarySourceKind = "dvr", options: ReviewSimOptions = {}): ReviewSim {
  const seeds = (kind === "creator" ? defaultCreatorSeeds() : defaultDvrSeeds()).map((s, idx) =>
    options.shortTwoGopTake && idx === 0
      ? { ...s, duration_ms: 1000, trim_start_ms: 0, trim_end_ms: 1000, trimmed: false }
      : s,
  );
  const labels = new Map(seeds.map(s => [s.take_id, s.label]));
  const sections = new Map(seeds.map(s => [s.take_id, s.section]));
  const takes = new Map<string, ReviewTakeDto>(seeds.map(s => [s.take_id, stripSeed(s)]));
  let seq = 100;
  const framesOf = (durationMs: number) => buildSimFrames(durationMs, options.gopMs);
  let preparedExport: ExportPrepared | undefined;

  const packInfo: PackInfoDto = {
    pack_id: "diving-forge",
    name: "Diving Forge",
    summary: "Opt-in dive numbers, boards, and coach notes inside Private Review",
    enabled: false,
  };
  const annotations = kind === "dvr" ? defaultDvrPackAnnotations() : new Map<string, PackAnnotationDto>();
  const revisions = new Map<string, bigint>(
    Array.from(annotations.entries()).map(([id, ann]) => [id, BigInt(ann.revision)]),
  );
  let preparedSummary:
    | Extract<PackReply, { kind: "summary_export_prepared" }>
    | undefined;
  const metas = new Map<string, TakeMetaDto>();
  const damaged = new Set<string>(options.damagedTakeIds ?? []);

  const metaPort: MetaPort = {
    async step(rawRequest: MetaRequest): Promise<MetaReply> {
      const request = parseMetaRequest(rawRequest);
      let reply: MetaReply;
      switch (request.op) {
        case "list_meta":
          reply = {
            kind: "meta_list",
            metas: Array.from(metas.values())
              .filter(m => !damaged.has(m.take_id))
              .sort((a, b) => a.take_id.localeCompare(b.take_id)),
            unreadable: Array.from(damaged).filter(id => takes.has(id)).sort(),
          };
          break;
        case "get_meta":
          if (!takes.has(request.take_id)) {
            reply = { kind: "rejected", code: "not_found", message: "This Take was not found." };
          } else if (damaged.has(request.take_id)) {
            reply = {
              kind: "rejected",
              code: "storage_error",
              message: "The local library could not verify or save these details.",
            };
          } else {
            reply = {
              kind: "meta",
              take_id: request.take_id,
              meta: metas.get(request.take_id) ?? null,
            };
          }
          break;
        case "set_meta": {
          const take = takes.get(request.take_id);
          if (!take) {
            reply = { kind: "rejected", code: "not_found", message: "This Take was not found." };
          } else {
            const normalized = normalizeMetaBody(request.body, take.duration_ms);
            if (!normalized) {
              reply = {
                kind: "rejected",
                code: "invalid_meta",
                message: "Check the title, note, tags and markers and try again.",
              };
            } else if (damaged.has(request.take_id)) {
              reply = {
                kind: "rejected",
                code: "storage_error",
                message: "The local library could not verify or save these details.",
              };
            } else {
              const currentRev = BigInt(metas.get(request.take_id)?.meta_revision ?? "0");
              if (currentRev.toString() !== request.expected_revision) {
                reply = {
                  kind: "rejected",
                  code: "stale_revision",
                  message: "These details have changed. Reload the Take and try again.",
                };
              } else {
                const next: TakeMetaDto = {
                  take_id: request.take_id,
                  meta_revision: (currentRev + 1n).toString(),
                  updated_at_utc: new Date().toISOString(),
                  body: normalized,
                };
                metas.set(request.take_id, next);
                reply = { kind: "meta_saved", meta: next };
              }
            }
          }
          break;
        }
        case "replace_damaged_meta": {
          const take = takes.get(request.take_id);
          if (!take) {
            reply = { kind: "rejected", code: "not_found", message: "This Take was not found." };
          } else {
            const normalized = normalizeMetaBody(request.body, take.duration_ms);
            if (!normalized) {
              reply = {
                kind: "rejected",
                code: "invalid_meta",
                message: "Check the title, note, tags and markers and try again.",
              };
            } else if (!damaged.has(request.take_id)) {
              reply = {
                kind: "rejected",
                code: "stale_revision",
                message: "These details have changed. Reload the Take and try again.",
              };
            } else {
              damaged.delete(request.take_id);
              const next: TakeMetaDto = {
                take_id: request.take_id,
                meta_revision: "1",
                updated_at_utc: new Date().toISOString(),
                body: normalized,
              };
              metas.set(request.take_id, next);
              reply = { kind: "meta_saved", meta: next };
            }
          }
          break;
        }
      }
      return parseMetaReply(reply);
    },
  };

  const renderFrame = options.renderFrame ?? defaultRenderSimFrame;
  const thumbPort: ThumbPort = {
    async step(rawRequest: ThumbRequest): Promise<ThumbReply> {
      const request = parseThumbRequest(rawRequest);
      let reply: ThumbReply;
      switch (request.op) {
        case "close":
          reply = { kind: "closed" };
          break;
        case "index": {
          const take = takes.get(request.take_id);
          if (!take) {
            reply = { kind: "rejected", code: "not_found", message: "This Take was not found." };
          } else {
            const frames = framesOf(take.duration_ms);
            reply = {
              kind: "indexed",
              take_id: request.take_id,
              duration_ms: take.duration_ms,
              frames,
              strip: sampleStrip(frames.length, MAX_STRIP_TILES),
            };
          }
          break;
        }
        case "tile": {
          const take = takes.get(request.take_id);
          if (!take) {
            reply = { kind: "rejected", code: "not_found", message: "This Take was not found." };
          } else {
            const frames = framesOf(take.duration_ms);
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
                take_id: request.take_id,
                gop: request.gop,
                start_ms: span.start_ms,
                end_ms: span.end_ms,
                size: request.size as ThumbSize,
                width,
                height,
                jpeg_b64: renderFrame(
                  request.take_id,
                  request.gop,
                  span.start_ms,
                  take.duration_ms,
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

  const reviewPort: ReviewPort = {
    async step(rawRequest: ReviewRequest): Promise<ReviewReply> {
      const request = parseReviewRequest(rawRequest);
      let reply: ReviewReply;
      switch (request.op) {
        case "describe":
          reply = {
            kind: "ready",
            saved_count: takes.size,
            min_trim_ms: MIN_TRIM_MS,
            library_ready: true,
            only_tv: false,
          };
          break;
        case "list":
          reply = { kind: "takes", takes: Array.from(takes.values()) };
          break;
        case "open_media": {
          const take = takes.get(request.take_id);
          if (!take) {
            reply = { kind: "rejected", code: "not_found", message: "This Take was not found." };
          } else {
            reply = {
              kind: "media_grant",
              take_id: take.take_id,
              media_token: hexId(++seq),
              bytes: take.bytes,
              duration_ms: take.duration_ms,
            };
          }
          break;
        }
        case "close_media":
          reply = { kind: "closed" };
          break;
        case "set_trim": {
          const take = takes.get(request.take_id);
          if (!take) {
            reply = { kind: "rejected", code: "not_found", message: "This Take was not found." };
          } else if (take.trim_revision !== request.expected_revision) {
            reply = { kind: "rejected", code: "stale_revision", message: "This trim has changed. Reload the Take and try again." };
          } else {
            // Like `gops::snap`: every stretch that the request touches is kept.
            const kept = framesOf(take.duration_ms).filter(f => f.end_ms > request.trim_start_ms && f.start_ms < request.trim_end_ms);
            const start = kept[0]?.start_ms ?? 0, end = kept[kept.length - 1]?.end_ms ?? 0;
            if (end - start < MIN_TRIM_MS || end > take.duration_ms) {
              reply = { kind: "rejected", code: "invalid_range", message: "Keep at least 500 ms within the original Take." };
            } else {
              const updated: ReviewTakeDto = {
                ...take,
                trim_start_ms: start,
                trim_end_ms: end,
                trimmed: start > 0 || end < take.duration_ms,
                trim_revision: (BigInt(take.trim_revision) + 1n).toString(),
              };
              takes.set(take.take_id, updated);
              preparedExport = undefined;
              reply = { kind: "trimmed", take: updated };
            }
          }
          break;
        }
        case "reset_trim": {
          const take = takes.get(request.take_id);
          if (!take) {
            reply = { kind: "rejected", code: "not_found", message: "This Take was not found." };
          } else if (take.trim_revision !== request.expected_revision) {
            reply = { kind: "rejected", code: "stale_revision", message: "This trim has changed. Reload the Take and try again." };
          } else {
            const updated: ReviewTakeDto = {
              ...take,
              trim_start_ms: 0,
              trim_end_ms: take.duration_ms,
              trimmed: false,
              trim_revision: (BigInt(take.trim_revision) + 1n).toString(),
            };
            takes.set(take.take_id, updated);
            preparedExport = undefined;
            reply = { kind: "trimmed", take: updated };
          }
          break;
        }
        case "prepare_export": {
          const take = takes.get(request.take_id);
          if (!take) {
            reply = { kind: "rejected", code: "not_found", message: "This Take was not found." };
          } else if (take.trim_revision !== request.expected_revision) {
            reply = { kind: "rejected", code: "stale_revision", message: "This trim has changed. Reload the Take and try again." };
          } else {
            const durationMs = take.trim_end_ms - take.trim_start_ms;
            preparedExport = {
              kind: "export_prepared",
              release_token: hexId(++seq),
              take_id: take.take_id,
              trim_revision: take.trim_revision,
              trim_start_ms: take.trim_start_ms,
              trim_end_ms: take.trim_end_ms,
              duration_ms: durationMs,
              original_duration_ms: take.duration_ms,
              trimmed: durationMs < take.duration_ms,
              audio_origin: take.audio_origin,
              suggested_filename: `retakeforge-${take.take_id.slice(0, 8)}.mp4`,
              export_location: "Local exports folder",
            };
            reply = preparedExport;
          }
          break;
        }
        case "confirm_export": {
          const take = takes.get(request.take_id);
          if (!request.consent_confirmed) {
            reply = { kind: "rejected", code: "consent_required", message: "Confirm that you want to export a copy before releasing this Take." };
          } else if (
            !take ||
            !preparedExport ||
            preparedExport.release_token !== request.release_token ||
            preparedExport.take_id !== request.take_id ||
            take.trim_revision !== request.expected_revision
          ) {
            reply = { kind: "rejected", code: "stale_release", message: "This export confirmation expired or changed. Start export again." };
          } else {
            const updated: ReviewTakeDto = {
              ...take,
              release_authorized: true,
              release_count: take.release_count + 1,
            };
            takes.set(take.take_id, updated);
            const filename = preparedExport.suggested_filename;
            const durationMs = preparedExport.duration_ms;
            const start = preparedExport.trim_start_ms;
            const end = preparedExport.trim_end_ms;
            preparedExport = undefined;
            reply = {
              kind: "exported",
              release_id: hexId(++seq),
              take: updated,
              filename,
              exported_bytes: take.bytes,
              exported_duration_ms: durationMs,
              trim_start_ms: start,
              trim_end_ms: end,
              confirmed_at_utc: new Date().toISOString(),
            };
          }
          break;
        }
        case "cancel_export":
          preparedExport = undefined;
          reply = { kind: "export_cancelled" };
          break;
        case "open_export_folder":
          reply = { kind: "export_folder_opened" };
          break;
      }
      return parseReviewReply(reply);
    },
  };

  const packPort: PackPort = {
    async step(rawRequest: PackRequest): Promise<PackReply> {
      const request = parsePackRequest(rawRequest);
      if (kind === "creator") {
        return parsePackReply({ kind: "packs", packs: [], library_ready: true });
      }
      let reply: PackReply;
      switch (request.op) {
        case "describe":
          reply = { kind: "packs", packs: [{ ...packInfo }], library_ready: true };
          break;
        case "set_enabled":
          if (request.pack_id !== packInfo.pack_id) {
            reply = { kind: "rejected", code: "unknown_pack", message: "Unknown pack." };
          } else {
            packInfo.enabled = request.enabled;
            preparedSummary = undefined;
            reply = { kind: "pack_updated", pack: { ...packInfo } };
          }
          break;
        case "list_annotations":
          if (!packInfo.enabled) {
            reply = { kind: "rejected", code: "pack_disabled", message: "Pack is disabled." };
          } else {
            reply = {
              kind: "annotations",
              pack_id: packInfo.pack_id,
              annotations: Array.from(annotations.values()),
            };
          }
          break;
        case "set_annotation": {
          if (!packInfo.enabled) {
            reply = { kind: "rejected", code: "pack_disabled", message: "Pack is disabled." };
          } else if (!takes.has(request.take_id)) {
            reply = { kind: "rejected", code: "not_found", message: "This Take was not found." };
          } else {
            const currentRev = revisions.get(request.take_id) ?? 0n;
            if (currentRev.toString() !== request.expected_revision) {
              reply = { kind: "rejected", code: "stale_revision", message: "This note changed." };
            } else {
              const nextRev = currentRev + 1n;
              revisions.set(request.take_id, nextRev);
              const rawCode = typeof request.payload.dive_code === "string" ? request.payload.dive_code.trim() : "";
              const label = rawCode ? parseFinaDiveCodePreview(rawCode) : null;
              const next: PackAnnotationDto = {
                pack_id: packInfo.pack_id,
                take_id: request.take_id,
                revision: nextRev.toString(),
                updated_at_utc: new Date().toISOString(),
                data: {
                  dive_code: rawCode ? (label ? rawCode.toUpperCase() : rawCode) : null,
                  board: request.payload.board ?? null,
                  note: typeof request.payload.note === "string" && request.payload.note.trim() ? request.payload.note.trim() : null,
                  code_scheme: rawCode ? (label ? "fina" : "custom") : null,
                  dive_label: label,
                },
              };
              annotations.set(request.take_id, next);
              preparedSummary = undefined;
              reply = { kind: "annotation_saved", annotation: next };
            }
          }
          break;
        }
        case "clear_annotation": {
          if (!packInfo.enabled) {
            reply = { kind: "rejected", code: "pack_disabled", message: "Pack is disabled." };
          } else {
            const currentRev = revisions.get(request.take_id) ?? 0n;
            if (currentRev.toString() !== request.expected_revision) {
              reply = { kind: "rejected", code: "stale_revision", message: "This note changed." };
            } else {
              revisions.set(request.take_id, currentRev + 1n);
              annotations.delete(request.take_id);
              preparedSummary = undefined;
              reply = { kind: "annotation_cleared", pack_id: packInfo.pack_id, take_id: request.take_id };
            }
          }
          break;
        }
        case "prepare_summary_export": {
          if (!packInfo.enabled) {
            reply = { kind: "rejected", code: "pack_disabled", message: "Pack is disabled." };
          } else if (annotations.size === 0) {
            reply = { kind: "rejected", code: "nothing_to_export", message: "No saved notes to export." };
          } else {
            preparedSummary = {
              kind: "summary_export_prepared",
              pack_id: packInfo.pack_id,
              export_token: hexId(++seq),
              format: request.format,
              clip_count: annotations.size,
              suggested_filename: `diving-forge-notes.${request.format}`,
              export_location: "Local exports folder",
            };
            reply = preparedSummary;
          }
          break;
        }
        case "confirm_summary_export": {
          if (!request.consent_confirmed) {
            reply = { kind: "rejected", code: "consent_required", message: "Confirm export consent first." };
          } else if (!preparedSummary || preparedSummary.export_token !== request.export_token) {
            reply = { kind: "rejected", code: "stale_export", message: "Summary export expired." };
          } else {
            const format = preparedSummary.format;
            const filename = preparedSummary.suggested_filename;
            const clipCount = preparedSummary.clip_count;
            preparedSummary = undefined;
            reply = {
              kind: "summary_exported",
              pack_id: packInfo.pack_id,
              export_id: hexId(++seq),
              format,
              filename,
              clip_count: clipCount,
              exported_bytes: "2048",
            };
          }
          break;
        }
        case "cancel_summary_export":
          preparedSummary = undefined;
          reply = { kind: "summary_export_cancelled", pack_id: packInfo.pack_id };
          break;
      }
      return parsePackReply(reply);
    },
  };

  function addSavedTake(input: SavedTakeInput): ReviewTakeDto {
    const rawDuration =
      Number.isFinite(input.durationMs) && input.durationMs > 0
        ? input.durationMs
        : input.actualStartMs !== undefined && input.actualEndMs !== undefined
          ? input.actualEndMs - input.actualStartMs
          : MIN_TRIM_MS;
    const duration_ms = Math.max(MIN_TRIM_MS, Math.round(rawDuration));
    let take_id: Hex = input.takeId && isHex(input.takeId) ? input.takeId : hexId(++seq);
    while (takes.has(take_id) && (!input.takeId || take_id !== input.takeId)) {
      take_id = hexId(++seq);
    }
    const bytes =
      input.bytes && isU64(input.bytes) && input.bytes !== "0"
        ? input.bytes
        : String(Math.max(1024, Math.round(duration_ms * 720)));
    const take: ReviewTakeDto = {
      take_id,
      created_at_utc: input.createdAtUtc ?? new Date().toISOString(),
      duration_ms,
      bytes,
      audio_origin: input.audioOrigin ?? "synthetic_silence",
      trim_start_ms: 0,
      trim_end_ms: duration_ms,
      trimmed: false,
      trim_revision: "0",
      release_authorized: false,
      release_count: 0,
    };
    takes.set(take_id, take);
    if (input.label) labels.set(take_id, input.label);
    return { ...take };
  }

  return {
    kind,
    capabilities: kind === "creator" ? { exportRelease: false } : undefined,
    reviewPort,
    metaPort,
    thumbPort,
    packPort,
    packs: kind === "creator" ? [] : reviewPacks,
    backLabel: kind === "creator" ? "Back to workspace" : "Back to camera",
    subtitle: kind === "creator" ? "Creator session takes" : "Saved clips stay on this computer",
    syntheticVideo: true,
    loadMediaBlob: async () => new Blob([], { type: "video/mp4" }),
    labelForTake: (take, clipNumber) => labels.get(take.take_id) ?? `Clip ${clipNumber}`,
    sectionForTake: take => sections.get(take.take_id),
    addSavedTake,
    getSavedCount: () => takes.size,
  };
}
