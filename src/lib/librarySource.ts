import { loadReviewClipBlob, reviewPortLive, type ReviewPort } from "../ipc/review";
import { metaPortLive, type MetaPort } from "../ipc/takeMeta";
import { thumbPortLive, type ThumbPort } from "../ipc/takeThumb";
import { packPortLive, type PackPort } from "../ipc/packs";
import { reviewPacks, type ReviewPack, type TakeGroup } from "../packs/registry";
import type { Hex } from "../types/delayLoop";
import type { ReviewTakeDto } from "../types/review";
import type { KeepStatus, MarkerKind, MetaBody } from "../types/takeMeta";

export type LibrarySourceKind = "dvr" | "creator";
export type LibraryFilterState = "all" | "good" | "moments" | "trimmed" | "released";

export interface LibraryMoment {
  takeId: string;
  clipTitle: string;
  kind: MarkerKind;
  atMs: number;
  label: string;
}

export interface LibrarySource {
  kind: LibrarySourceKind;
  reviewPort: ReviewPort;
  metaPort: MetaPort;
  thumbPort: ThumbPort;
  packPort: PackPort;
  packs: readonly ReviewPack[];
  backLabel: string;
  subtitle: string;
  loadMediaBlob: (url: string, expectedBytes: string, signal: AbortSignal) => Promise<Blob>;
  syntheticVideo?: boolean;
  capabilities?: { exportRelease?: boolean };
  groupTakes?: (takes: readonly ReviewTakeDto[]) => TakeGroup[];
  creatorMediaForTake?: (
    takeId: Hex,
  ) => { firstSeq: number; lastSeq: number; durationMs: number; name: string } | undefined;
  emptyMessage?: string;
  labelForTake?: (take: ReviewTakeDto, clipNumber: number) => string;
  sectionForTake?: (take: ReviewTakeDto) => string | undefined;
}

export function createLiveLibrarySource(): LibrarySource {
  return {
    kind: "dvr",
    reviewPort: reviewPortLive,
    metaPort: metaPortLive,
    thumbPort: thumbPortLive,
    packPort: packPortLive,
    packs: reviewPacks,
    backLabel: "Back to camera",
    subtitle: "Saved clips stay on this computer",
    loadMediaBlob: loadReviewClipBlob,
  };
}

export function formatTimecode(ms: number, tenths = true): string {
  const clamped = Math.max(0, ms);
  const totalSeconds = clamped / 1000;
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds - minutes * 60;
  if (!tenths) {
    const whole = Math.round(totalSeconds);
    const wm = Math.floor(whole / 60);
    const ws = whole % 60;
    return `${wm}:${String(ws).padStart(2, "0")}`;
  }
  const wholeSec = Math.floor(seconds);
  const tenth = Math.floor((seconds - wholeSec) * 10 + 1e-6);
  if (tenth === 10) return `${minutes}:${String(wholeSec + 1).padStart(2, "0")}.0`;
  return `${minutes}:${String(wholeSec).padStart(2, "0")}.${tenth}`;
}

export function formatSeconds(ms: number): string {
  return `${(Math.max(0, ms) / 1000).toFixed(1)} s`;
}

export function formatClockTime(utc: string): string {
  const date = new Date(utc);
  if (Number.isNaN(date.getTime())) return "";
  return date.toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });
}

export function formatTimeOnly(utc: string): string {
  const date = new Date(utc);
  if (Number.isNaN(date.getTime())) return "";
  return date.toLocaleTimeString(undefined, {
    hour: "numeric",
    minute: "2-digit",
  });
}

export function dayHeading(utc: string, now = new Date()): string {
  const date = new Date(utc);
  if (Number.isNaN(date.getTime())) return "Saved clips";
  const sameDay = (a: Date, b: Date) =>
    a.getFullYear() === b.getFullYear() &&
    a.getMonth() === b.getMonth() &&
    a.getDate() === b.getDate();
  if (sameDay(date, now)) return "Today";
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  if (sameDay(date, yesterday)) return "Yesterday";
  return date.toLocaleDateString(undefined, {
    weekday: "short",
    month: "short",
    day: "numeric",
  });
}

export function groupTakesByDay(takes: readonly ReviewTakeDto[], now = new Date()): TakeGroup[] {
  const byDay = new Map<string, ReviewTakeDto[]>();
  for (const take of takes) {
    const key = dayHeading(take.created_at_utc, now);
    const list = byDay.get(key);
    if (list) list.push(take);
    else byDay.set(key, [take]);
  }
  return Array.from(byDay, ([title, items]) => ({
    title,
    takes: items,
  }));
}

export function keepStatusLabel(status: KeepStatus): string {
  switch (status) {
    case "good":
      return "Good";
    case "alternative":
      return "Alt";
    case "discarded":
      return "Discarded";
    default:
      return "Unrated";
  }
}

export function markerKindLabel(kind: MarkerKind): string {
  switch (kind) {
    case "highlight":
      return "Highlight";
    case "chapter":
      return "Chapter";
    case "retry":
      return "Retry";
    case "note":
      return "Note";
  }
}

export function clipTitle(
  take: ReviewTakeDto,
  clipNumber: number,
  source?: Pick<LibrarySource, "labelForTake">,
  metaBody?: MetaBody,
): string {
  const custom = metaBody?.title.trim();
  if (custom) return custom;
  return source?.labelForTake?.(take, clipNumber) ?? `Clip ${clipNumber}`;
}

export function collectLibraryMoments(
  takes: readonly ReviewTakeDto[],
  numbers: ReadonlyMap<string, number>,
  source?: Pick<LibrarySource, "labelForTake">,
  metaForTake?: (takeId: string) => MetaBody | undefined,
): LibraryMoment[] {
  if (!metaForTake) return [];
  const moments: LibraryMoment[] = [];
  for (const take of takes) {
    const body = metaForTake(take.take_id);
    if (!body?.markers.length) continue;
    const title = clipTitle(take, numbers.get(take.take_id) ?? 0, source, body);
    for (const marker of body.markers) {
      moments.push({
        takeId: take.take_id,
        clipTitle: title,
        kind: marker.kind,
        atMs: marker.at_ms,
        label: marker.label,
      });
    }
  }
  return moments;
}

export function filterLibraryTakes(
  takes: readonly ReviewTakeDto[],
  options: {
    query: string;
    state: LibraryFilterState;
    numbers: ReadonlyMap<string, number>;
    source?: Pick<LibrarySource, "labelForTake" | "sectionForTake">;
    packTextForTake?: (takeId: string) => string;
    metaForTake?: (takeId: string) => MetaBody | undefined;
  },
): ReviewTakeDto[] {
  const query = options.query.trim().toLowerCase();
  return takes.filter(take => {
    const meta = options.metaForTake?.(take.take_id);
    if (options.state === "good" && meta?.keep_status !== "good") return false;
    if (options.state === "moments" && !meta?.markers.length) return false;
    if (options.state === "trimmed" && !take.trimmed) return false;
    if (options.state === "released" && !take.release_authorized) return false;
    if (!query) return true;
    const number = options.numbers.get(take.take_id) ?? 0;
    const parts = [
      clipTitle(take, number, options.source, meta),
      options.source?.labelForTake?.(take, number) ?? `Clip ${number}`,
      options.source?.sectionForTake?.(take) ?? "",
      formatClockTime(take.created_at_utc),
      take.trimmed ? "trimmed" : "full",
      take.release_authorized ? "released exported" : "",
      meta && meta.keep_status !== "unreviewed"
        ? `${meta.keep_status} ${keepStatusLabel(meta.keep_status)}`
        : "",
      meta?.note ?? "",
      meta?.tags.join(" ") ?? "",
      meta?.markers.map(m => `${m.kind} ${m.label}`).join(" ") ?? "",
      options.packTextForTake?.(take.take_id) ?? "",
    ];
    return parts.join(" ").toLowerCase().includes(query);
  });
}
