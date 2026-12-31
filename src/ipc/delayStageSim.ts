import { isBufferSufficient, sameTarget } from "../lib/delayLoopController";
import type { DisplayEvidence, SleepPort } from "./sleep";
import { streamRun, type SaveStep } from "../lib/delaySave";
import type { StageIO } from "../lib/delayStage";
import type { LibrarySource } from "../lib/librarySource";
import {
  MAX_PLAY_MS, MIN_PLAY_MS,
  isU64,
  parseReply,
  parseRequest,
  sameAxis,
  type Bounds,
  type ContinuityFence,
  type Plan,
  type ReadError,
  type Reply,
  type Request,
  type StagePlan,
  type StageRow,
  type State,
  type StreamAxis,
  type Target,
} from "../types/delayLoop";
import { parseReviewReply, parseReviewRequest, type ReviewReply, type ReviewRequest } from "../types/review";
import { parseSaveReply, parseSaveRequest, type SaveReply, type SaveRequest } from "../types/save";
import { createCaptureSim, type CaptureSim, type CaptureSurface } from "./captureSim";
import type { DelayPort } from "./delayLoop";
import type { ReviewPort } from "./review";
import type { TvClipsPort } from "./tvClips";
import type { CaptureSystem, FfmpegState, ObsVideo } from "../types/capture";
import { createReviewSim, type ReviewSim } from "./reviewSim";

/** `busy` and `unconfirmed` last until the mode changes. `lost` writes the clip, but its first answer never arrives. */
export type SaveOutcomeMode = "ok" | "unconfirmed_once" | "unconfirmed" | "busy" | "lost" | "rolled_off";

export interface FixtureLogEntry {
  atMs: number;
  category: string;
  detail: string;
}

export interface CaptureWorldOptions {
  surface?: CaptureSurface;
  onlyTv?: boolean;
  saveMode?: SaveOutcomeMode;
  prewarmMs?: number;
  noDevices?: boolean;
  legacyDisabled?: boolean;
  signalLost?: boolean;
  saveDelayMs?: number;
}

interface RingRow {
  seq: string;
  v_start_ms: number;
  v_end_ms: number;
  a_start_ms: number;
  a_end_ms: number;
  video_pts_ms: number[];
}

interface StoredPlan {
  reader: string;
  revision: string;
  originMs: number;
  expiresNodeMs: number;
  rows: Map<string, StageRow>;
}

const SESSION_ID = "24".repeat(16);
const READER_HEX = "12".repeat(16);
const SOURCE_ID = "36".repeat(16);
const AVC_SHA = "a1".repeat(32);
const AAC_SHA = "b2".repeat(32);
const PAIR_SHA = "c3".repeat(32);
const VIDEO_CODEC = "avc1.640028";
const AUDIO_CODEC = "mp4a.40.2";
const GOP_MS = 1000;
const MAX_RING_GOPS = 60; // One-second GOPs, bounded by the node's 60-second ring.
const CLOCK_BASE_PTS_MS = 60_000;

export function formatIngestClock(ptsMs: number): string {
  const clamped = Math.max(0, Math.floor(ptsMs));
  const hours = Math.floor(clamped / 3_600_000) % 24;
  const minutes = Math.floor(clamped / 60_000) % 60;
  const seconds = Math.floor(clamped / 1000) % 60;
  const tenths = Math.floor((clamped % 1000) / 100);
  return `${String(hours).padStart(2, "0")}:${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}.${tenths}`;
}

export function paintScene(
  ctx: CanvasRenderingContext2D,
  ptsMs: number,
  options: { compact?: boolean } = {},
): void {
  const width = ctx.canvas.width;
  const height = ctx.canvas.height;
  const compact = options.compact ?? width <= 400;
  const sec = ptsMs / 1000;
  const frameNumber = Math.max(0, Math.round((ptsMs * 30) / 1000));
  const phaseHue = (Math.floor(sec / 10) * 38 + (sec % 10) * 3.8 + 204) % 360;

  // Studio cyclorama background
  const bg = ctx.createRadialGradient(
    width * 0.5,
    height * 0.44,
    height * 0.06,
    width * 0.5,
    height * 0.5,
    width * 0.72,
  );
  bg.addColorStop(0, `hsl(${phaseHue}, 22%, 17%)`);
  bg.addColorStop(0.65, `hsl(${(phaseHue + 18) % 360}, 18%, 10%)`);
  bg.addColorStop(1, "rgb(8, 9, 14)");
  ctx.fillStyle = bg;
  ctx.fillRect(0, 0, width, height);

  // Subtle calibration grid
  ctx.save();
  ctx.strokeStyle = "rgba(255, 255, 255, 0.055)";
  ctx.lineWidth = 1;
  const step = Math.max(32, Math.round(width / 16));
  for (let x = step; x < width; x += step) {
    ctx.beginPath();
    ctx.moveTo(x, 0);
    ctx.lineTo(x, height);
    ctx.stroke();
  }
  for (let y = step; y < height; y += step) {
    ctx.beginPath();
    ctx.moveTo(0, y);
    ctx.lineTo(width, y);
    ctx.stroke();
  }

  // Geometric orbital studio dial (12-second primary cycle + 2-second harmonic)
  const cx = width * 0.5;
  const cy = height * 0.54;
  const radius = Math.min(width, height) * (compact ? 0.3 : 0.27);

  ctx.strokeStyle = "rgba(255, 255, 255, 0.14)";
  ctx.lineWidth = compact ? 1.5 : 2;
  ctx.beginPath();
  ctx.arc(cx, cy, radius, 0, Math.PI * 2);
  ctx.stroke();

  // 12 radial second ticks around the studio dial
  for (let i = 0; i < 12; i++) {
    const angle = (i / 12) * Math.PI * 2 - Math.PI / 2;
    const inner = radius * (i % 3 === 0 ? 0.84 : 0.91);
    ctx.strokeStyle = i % 3 === 0 ? "rgba(255, 255, 255, 0.42)" : "rgba(255, 255, 255, 0.18)";
    ctx.lineWidth = i % 3 === 0 ? (compact ? 1.5 : 2.5) : 1;
    ctx.beginPath();
    ctx.moveTo(cx + Math.cos(angle) * inner, cy + Math.sin(angle) * inner);
    ctx.lineTo(cx + Math.cos(angle) * radius, cy + Math.sin(angle) * radius);
    ctx.stroke();
  }

  // Primary 12-second sweep arc and pointer
  const primaryAngle = ((sec % 12) / 12) * Math.PI * 2 - Math.PI / 2;
  ctx.strokeStyle = `hsl(${phaseHue}, 82%, 62%)`;
  ctx.lineWidth = compact ? 3 : 5;
  ctx.beginPath();
  ctx.arc(cx, cy, radius, -Math.PI / 2, primaryAngle);
  ctx.stroke();

  const orbX = cx + Math.cos(primaryAngle) * radius;
  const orbY = cy + Math.sin(primaryAngle) * radius;
  ctx.strokeStyle = "rgba(255, 255, 255, 0.55)";
  ctx.lineWidth = compact ? 1.5 : 2;
  ctx.beginPath();
  ctx.moveTo(cx, cy);
  ctx.lineTo(orbX, orbY);
  ctx.stroke();

  ctx.fillStyle = `hsl(${(phaseHue + 28) % 360}, 92%, 66%)`;
  ctx.beginPath();
  ctx.arc(orbX, orbY, compact ? 5 : 11, 0, Math.PI * 2);
  ctx.fill();

  // Secondary 2-second harmonic satellite for clear slow-motion verification
  const fastAngle = ((sec % 2) / 2) * Math.PI * 2 - Math.PI / 2;
  const innerRadius = radius * 0.54;
  ctx.strokeStyle = "rgba(255, 255, 255, 0.12)";
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.arc(cx, cy, innerRadius, 0, Math.PI * 2);
  ctx.stroke();

  const satX = cx + Math.cos(fastAngle) * innerRadius;
  const satY = cy + Math.sin(fastAngle) * innerRadius;
  ctx.fillStyle = "rgba(255, 255, 255, 0.92)";
  ctx.beginPath();
  ctx.arc(satX, satY, compact ? 3 : 6, 0, Math.PI * 2);
  ctx.fill();

  // Horizontal phase-locked motion bar below dial (clear frame-by-frame travel)
  const trackWidth = width * 0.58;
  const trackLeft = (width - trackWidth) / 2;
  const trackY = height * (compact ? 0.88 : 0.85);
  const trackH = compact ? 4 : 6;
  ctx.fillStyle = "rgba(255, 255, 255, 0.12)";
  ctx.fillRect(trackLeft, trackY, trackWidth, trackH);
  const barPos = 0.5 + 0.46 * Math.sin((sec * Math.PI) / 3);
  const barW = trackWidth * 0.12;
  ctx.fillStyle = `hsl(${phaseHue}, 86%, 64%)`;
  ctx.fillRect(trackLeft + (trackWidth - barW) * barPos, trackY - 1, barW, trackH + 2);

  // Burned-in ingest clock (upper center, clear of top-left badge and bottom dock)
  const clockText = formatIngestClock(ptsMs);
  const clockFontPx = compact ? Math.max(15, Math.round(height * 0.16)) : Math.max(30, Math.round(height * 0.068));
  const pillW = compact ? width * 0.78 : Math.min(width * 0.46, 480);
  const pillH = compact ? height * 0.28 : height * 0.145;
  const pillX = (width - pillW) / 2;
  const pillY = height * (compact ? 0.08 : 0.085);

  ctx.fillStyle = "rgba(10, 11, 17, 0.78)";
  ctx.strokeStyle = "rgba(255, 255, 255, 0.16)";
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.roundRect(pillX, pillY, pillW, pillH, compact ? 6 : 12);
  ctx.fill();
  ctx.stroke();

  ctx.textAlign = "center";
  ctx.textBaseline = "middle";
  ctx.fillStyle = "rgba(255, 255, 255, 0.96)";
  ctx.font = `700 ${clockFontPx}px ui-monospace, SFMono-Regular, Menlo, monospace`;
  ctx.fillText(clockText, cx, pillY + pillH * (compact ? 0.54 : 0.46));

  if (!compact) {
    const subPx = Math.max(13, Math.round(height * 0.022));
    ctx.fillStyle = "rgba(200, 206, 222, 0.78)";
    ctx.font = `500 ${subPx}px ui-monospace, SFMono-Regular, Menlo, monospace`;
    ctx.fillText(
      `INGEST CLOCK  F${String(frameNumber).padStart(6, "0")}  30.0 FPS  SYNTHETIC CAMERA`,
      cx,
      pillY + pillH * 0.8,
    );
  }
  ctx.restore();
}

function makeVideoPts(startMs: number): number[] {
  return Array.from({ length: 30 }, (_, j) => startMs + Math.round((j * 1000) / 30));
}

function makeTimeRanges(start: number, end: number): TimeRanges {
  const hasRange = Number.isFinite(start) && Number.isFinite(end) && end > start;
  return {
    length: hasRange ? 1 : 0,
    start(index: number) {
      if (!hasRange || index !== 0) throw new DOMException("Invalid index", "IndexSizeError");
      return start;
    },
    end(index: number) {
      if (!hasRange || index !== 0) throw new DOMException("Invalid index", "IndexSizeError");
      return end;
    },
  };
}

function encodeInitPayload(originMs: number): Uint8Array {
  const buf = new Uint8Array(24);
  const view = new DataView(buf.buffer);
  view.setUint32(0, 0);
  view.setFloat64(8, originMs);
  return buf;
}

function encodeFragPayload(startSec: number, endSec: number): Uint8Array {
  const buf = new Uint8Array(24);
  const view = new DataView(buf.buffer);
  view.setUint32(0, 1);
  view.setFloat64(8, startSec);
  view.setFloat64(16, endSec);
  return buf;
}

function base64ToBytes(b64: string): Uint8Array {
  const binary = atob(b64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

function fallbackJpegBytes(ptsMs: number): Uint8Array {
  const raw = new Uint8Array(32);
  raw[0] = 0xff;
  raw[1] = 0xd8;
  for (let i = 2; i < 30; i++) {
    raw[i] = (Math.floor(ptsMs / 100) + i * 17) & 0xff;
  }
  raw[30] = 0xff;
  raw[31] = 0xd9;
  return raw;
}

function renderJpegBase64(ptsMs: number, width: number, height: number): string {
  if (typeof document !== "undefined") {
    const canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext("2d");
    if (ctx) {
      paintScene(ctx, ptsMs, { compact: width <= 400 });
      const dataUrl = canvas.toDataURL("image/jpeg", 0.74);
      const comma = dataUrl.indexOf(",");
      if (comma >= 0) return dataUrl.slice(comma + 1);
    }
  }
  const bytes = fallbackJpegBytes(ptsMs);
  let binary = "";
  for (let i = 0; i < bytes.length; i++) binary += String.fromCharCode(bytes[i]);
  return btoa(binary);
}

function mediaTimeForFrame(frameIdx: number): number {
  const sec = Math.floor(frameIdx / 30);
  const sub = frameIdx % 30;
  return (sec * 1000 + Math.round((sub * 1000) / 30)) / 1000;
}

function hex32FromSeq(n: number): string {
  return `c0${n.toString(16).padStart(30, "0")}`;
}

function hex64FromSeq(n: number): string {
  return `d0${n.toString(16).padStart(62, "0")}`;
}

export interface CaptureWorld {
  initialTarget: Target;
  getIdleTarget(): Target;
  delayPort: DelayPort;
  captureSim: CaptureSim;
  capturePort: CaptureSim["port"];
  reviewSim: ReviewSim;
  reviewPort: ReviewPort;
  librarySource: LibrarySource;
  saveStep: SaveStep;
  canvasStage(host: HTMLElement): StageIO;
  fullscreen(action: "read" | "toggle"): Promise<boolean | undefined>;
  /** A TV is the only screen. False is an ordinary computer, or a second screen that was plugged in. */
  setOnlyTv(on: boolean): void;
  tvClipsPort: TvClipsPort;
  /** The next change of that setting cannot be stored. */
  failTvClips(): void;
  /** Answers about the screen take this long. A second question meanwhile is told "busy", as in Rust. */
  setScreenCheckDelay(ms: number): void;
  setSurface(surface: CaptureSurface): void;
  getSurface(): CaptureSurface;
  setSaveMode(mode: SaveOutcomeMode): void;
  getSaveMode(): SaveOutcomeMode;
  /** Make every thumbnail arrive this late. */
  setThumbDelay(ms: number): void;
  /** Serve one piece of video at a time, each for this long. As on the node, a dropped request still takes its time. */
  setMediaTime(ms: number): void;
  /** How long one Save takes to write. */
  setSaveDelay(ms: number): void;
  /** Stop delivering the first frame after a seek, as a hung reload would. */
  setSeekStall(stalled: boolean): void;
  /** Keep the next reply to one kind of request back, as a busy computer would, until it is let go. */
  /** Holds the next reply, or every one until `releaseReply`. */
  holdReply(op: Request["op"], every?: boolean): void;
  releaseReply(): void;
  /** Refuse the next switches into Look-Back. Live Delay keeps running. */
  refuseLookBack(times: number): void;
  /** Start now is answered with "busy" this many times. */
  refusePlay(times: number): void;
  setSignalLost(lost: boolean): void;
  dropCamera(): void;
  replaceCamera(replacement: { device_id: string; name?: string } | null): void;
  setSystem(system: CaptureSystem): void;
  newRun(): void;
  /** Break the current video player, as a decoder error would. */
  failPlayer(): void;
  sleepPort: SleepPort;
  /** The computer sleeps and wakes. The buffer starts empty, and the display may be another one or missing. */
  sleep(ms: number): void;
  setDisplay(display: "same" | "other" | "missing"): void;
  setAwakeRefused(refused: boolean): void;
  setNoDevices(noDevices: boolean): void;
  setObs(obs: ObsVideo): void;
  setFfmpeg(ffmpeg: FfmpegState): void;
  setLegacyDisabled(disabled: boolean): void;
  setPrewarmMs(ms: number): void;
  resetRing(prewarmMs?: number): void;
  advance(ms: number): void;
  freezeClock(frozen: boolean): void;
  getEdgePtsMs(): number;
  getBufferedMs(): number;
  getFullscreen(): boolean;
  isReviewOpen(): boolean;
  getState(): {
    surface: CaptureSurface;
    saveMode: SaveOutcomeMode;
    signalLost: boolean;
    noDevices: boolean;
    legacyDisabled: boolean;
    fullscreen: boolean;
    edgePtsMs: number;
    edgeClock: string;
    readerMode: "idle" | "live" | "replay";
    configuredDelayMs: number;
    bufferedMs: number;
    savedCount: number;
    reviewOpen: boolean;
    activeCaptureRunId: string | null;
    liveStillRequests: number;
    thumbRequests: number;
    captureStarts: number;
    keptAwake: boolean;
    replyHeld: boolean;
    previewActive: boolean;
    anchorSeq: string | null;
    firstSeq: string | null;
  };
  getLog(): readonly FixtureLogEntry[];
  clearLog(): void;
  log(category: string, detail: string): void;
}

export function createCaptureWorld(options: CaptureWorldOptions = {}): CaptureWorld {
  const bootPerfMs = performance.now();
  const nodeNowMs = () => Math.max(0, Math.floor(performance.now() - bootPerfMs));

  let surface: CaptureSurface = options.surface ?? "desk";
  let saveMode: SaveOutcomeMode = options.saveMode ?? "ok";
  let signalLost = options.signalLost ?? false;
  let prewarmMs = Math.max(0, Math.min(80_000, Math.round(options.prewarmMs ?? 28_000)));
  let saveDelayMs = Math.max(0, Math.round(options.saveDelayMs ?? 450));
  let fullscreenState = surface === "room_tv";

  const logs: FixtureLogEntry[] = [];
  function log(category: string, detail: string) {
    logs.push({ atMs: nodeNowMs(), category, detail });
    if (logs.length > 200) logs.shift();
  }

  let revision = 0n;
  let readerSerial = 0n;
  let planSeq = 0n;
  let ringGeneration = 1n;
  let publisherEpoch = 1n;
  let nextRowSeq = 1n;
  let saveSeq = 1;

  let target: Target = {
    station_id: "local-program",
    session_id: SESSION_ID,
    binding_epoch: "1",
    reader: null,
    revision: "0",
  };
  const initialTarget: Target = { ...target };

  let readerMode: "idle" | "live" | "replay" = "idle";
  let configuredDelayMs = 12_000;
  let held: { row?: RingRow; locked: boolean } | undefined;
  let captureStarts = 0;
  // Freeze only ingest. IPC lease deadlines must keep advancing in real time.
  let frozen = false;
  let liveOriginSeq: bigint | undefined;
  let liveOriginMs: number | undefined;
  let lastLivePlannedMs = 0;
  let pendingDiscontinuity: ReadError | undefined;
  let reviewOpen = false;
  let onlyTv = options.onlyTv ?? false;
  let tvClipsAllowed = false;
  let tvClipsFail = false;
  let screenCheckMs = 0;
  let screenCheckRuns = false;
  let sleptMs = 0;
  let keptAwake = false, awakeRefused = false;
  let display: "same" | "other" | "missing" = "same";
  const displayEvidence = (): DisplayEvidence | null => display === "missing" ? null :
    { shared: surface === "room_tv", id: display === "same" ? surface : "another-screen" };

  const ring: RingRow[] = [];
  let ringAnchorNodeMs = nodeNowMs();
  let ringShiftMs = 0;
  let ringBasePtsMs = CLOCK_BASE_PTS_MS;
  let edgePtsMs = CLOCK_BASE_PTS_MS;
  let edgeArrivalMs = nodeNowMs();

  const plansById = new Map<string, StoredPlan>();
  let thumbRequests = 0, thumbDelayMs = 0, mediaMs = 0, mediaBusy = false, seekStall = false;
  let heldOp: Request["op"] | undefined, holdsEvery = false, letGo: (() => void)[] = [], refusals = 0, playRefusals = 0;
  const thumbCache = new Map<string, Uint8Array>();
  let liveStillRequests = 0;
  let lastLiveStillAt: number | undefined;
  let liveStillCache: { seq: string; ptsMs: number; bytes: Uint8Array } | undefined;
  const savedStartByTakeId = new Map<string, number>();
  const savedByOp = new Map<string, Extract<SaveReply, { kind: "saved" }>>();
  const unconfirmedOps = new Set<string>();
  const activeOps = new Set<string>();

  function currentFence(): ContinuityFence {
    return {
      source_id: SOURCE_ID,
      ring_generation: String(ringGeneration),
      publisher_epoch: String(publisherEpoch),
      codec_epoch: "1",
    };
  }

  function currentAxis(): StreamAxis {
    return {
      station_id: target.station_id,
      session_id: target.session_id,
      fence: currentFence(),
    };
  }

  function seedRing(initialSpanMs: number) {
    const now = nodeNowMs();
    ring.length = 0;
    thumbCache.clear();
    liveStillCache = undefined;
    ringGeneration++;
    publisherEpoch++;
    // As on the node: what played from the video before ends, and a held moment of it means nothing any more.
    if (target.reader !== null && readerMode === "live") { pendingDiscontinuity = "publisher_changed"; held = held && { locked: false }; }
    liveOriginSeq = undefined;
    liveOriginMs = undefined;
    lastLivePlannedMs = 0;
    ringAnchorNodeMs = now;
    ringShiftMs = 0;

    const span = Math.max(0, Math.min(MAX_RING_GOPS * GOP_MS, Math.floor(initialSpanMs / GOP_MS) * GOP_MS));
    const startPts = CLOCK_BASE_PTS_MS;
    ringBasePtsMs = startPts + span;
    edgePtsMs = ringBasePtsMs;
    edgeArrivalMs = now;

    const gops = Math.floor(span / GOP_MS);
    for (let i = 0; i < gops; i++) {
      const s = startPts + i * GOP_MS;
      ring.push({
        seq: String(nextRowSeq++),
        v_start_ms: s,
        v_end_ms: s + GOP_MS,
        a_start_ms: s,
        a_end_ms: s + GOP_MS,
        video_pts_ms: makeVideoPts(s),
      });
    }
  }

  function syncRing() {
    const now = nodeNowMs();
    if (signalLost) return;
    const desiredPts = ringBasePtsMs + (frozen ? 0 : now - ringAnchorNodeMs) + ringShiftMs;
    if (desiredPts > edgePtsMs) {
      edgePtsMs = desiredPts;
    }
    edgeArrivalMs = now;

    const sealedUntil = Math.floor(edgePtsMs / GOP_MS) * GOP_MS;
    let nextStart = ring.length > 0 ? ring[ring.length - 1].v_end_ms : Math.floor(CLOCK_BASE_PTS_MS / GOP_MS) * GOP_MS;
    if (sealedUntil - nextStart > MAX_RING_GOPS * GOP_MS) {
      nextStart = sealedUntil - MAX_RING_GOPS * GOP_MS;
      ring.length = 0;
    }
    while (nextStart + GOP_MS <= sealedUntil) {
      ring.push({
        seq: String(nextRowSeq++),
        v_start_ms: nextStart,
        v_end_ms: nextStart + GOP_MS,
        a_start_ms: nextStart,
        a_end_ms: nextStart + GOP_MS,
        video_pts_ms: makeVideoPts(nextStart),
      });
      nextStart += GOP_MS;
    }
    while (ring.length > MAX_RING_GOPS) {
      const removed = ring.shift();
      if (removed) thumbCache.delete(removed.seq);
    }
  }

  seedRing(prewarmMs);

  const captureSim = createCaptureSim({
    surface,
    noDevices: options.noDevices,
    legacyDisabled: options.legacyDisabled,
    signalLost,
    onStart(run) {
      captureStarts++;
      lastLiveStillAt = undefined;
      if (!signalLost) {
        seedRing(prewarmMs);
      }
      log("world.capture_start", `${run.sourceKind} ${run.deviceName}`);
    },
    onStop(runId) {
      log("world.capture_stop", `run=${runId}`);
    },
    onLog: log,
  });

  const reviewSim = createReviewSim("dvr", {
    gopMs: GOP_MS,
    renderFrame(takeId, _gop, startMs, _durationMs, width, height) {
      const base = savedStartByTakeId.get(takeId);
      if (base !== undefined) {
        return renderJpegBase64(base + startMs, width, height);
      }
      return renderJpegBase64(CLOCK_BASE_PTS_MS + startMs + (takeId.charCodeAt(0) % 12) * 1000, width, height);
    },
  });

  const reviewPort: ReviewPort = {
    async step(rawRequest: ReviewRequest): Promise<ReviewReply> {
      const request = parseReviewRequest(rawRequest);
      if (request.op === "describe" && screenCheckMs) {
        if (screenCheckRuns) return parseReviewReply({ kind: "rejected", code: "busy", message: "Review is busy. Try again shortly." });
        screenCheckRuns = true;
        await new Promise(done => setTimeout(done, screenCheckMs));
        screenCheckRuns = false;
      }
      if (request.op === "close_media") {
        const reply = await reviewSim.reviewPort.step(request);
        return parseReviewReply(reply);
      }
      if (surface === "desk" && onlyTv && !tvClipsAllowed) {
        reviewOpen = false;
        log("review.blocked", `op=${request.op} tv_only_screen`);
        return parseReviewReply({
          kind: "blocked",
          code: "tv_only_screen",
          message: "Saved clips are closed because a TV is the only screen of this computer.",
          only_tv: true,
        });
      }
      if (surface === "room_tv") {
        reviewOpen = false;
        log("review.blocked", `op=${request.op} mirrored_display`);
        return parseReviewReply({
          kind: "blocked",
          code: "mirrored_display",
          message: "Private review is unavailable on a mirrored display.",
          only_tv: false,
        });
      }
      if (target.reader !== null && request.op !== "cancel_export") {
        log("review.blocked", `op=${request.op} playback_active`);
        return parseReviewReply({
          kind: "blocked",
          code: "playback_active",
          message: "Stop playback before opening private review.",
          only_tv: onlyTv,
        });
      }
      const reply = await reviewSim.reviewPort.step(request);
      if (request.op === "list" && reply.kind === "takes") {
        reviewOpen = true;
        log("review.open", `${reply.takes.length} takes`);
      }
      return parseReviewReply(reply.kind === "ready" ? { ...reply, only_tv: onlyTv } : reply);
    },
  };

  const librarySource: LibrarySource = {
    ...reviewSim,
    reviewPort,
  };

  function rememberPlan(planId: string, originMs: number, rows: StageRow[], expiresNodeMs: number) {
    if (!target.reader) return;
    plansById.set(planId, {
      reader: target.reader,
      revision: target.revision,
      originMs,
      expiresNodeMs,
      rows: new Map(rows.map(r => [r.seq, r])),
    });
    while (plansById.size > 32) {
      const oldestKey = plansById.keys().next().value;
      if (oldestKey === undefined) break;
      plansById.delete(oldestKey);
    }
  }

  function buildBounds(): Bounds | undefined {
    if (ring.length === 0) return undefined;
    const rawWall = Math.max(ring[0].v_start_ms, edgePtsMs - configuredDelayMs);
    let maxRowIdx = -1;
    for (let i = ring.length - 1; i >= 0; i--) {
      if (ring[i].v_end_ms <= rawWall) {
        maxRowIdx = i;
        break;
      }
    }
    const oldest = Math.max((ring[1] ?? ring[0]).v_start_ms, held?.row?.v_start_ms ?? 0);
    const safeEnd = maxRowIdx >= 0 ? Math.max(oldest, ring[maxRowIdx].v_end_ms) : oldest;
    const wall = Math.max(safeEnd, rawWall);
    const keys = ring
      .filter(r => r.v_start_ms >= oldest && r.v_end_ms <= wall)
      .slice(-MAX_RING_GOPS)
      .map(r => ({ seq: r.seq, start_ms: r.v_start_ms, end_ms: r.v_end_ms }));
    return {
      axis: currentAxis(),
      wall_ms: wall,
      oldest_ms: oldest,
      safe_end_ms: safeEnd,
      keys,
    };
  }

  function buildLiveSnapshot(now: number): Reply {
    const completedStart = ring.length > 0 ? ring[ring.length - 1].v_start_ms : null;
    const sufficient = isBufferSufficient(MAX_RING_GOPS, configuredDelayMs);
    let state: State;

    if (held && !held.row && !signalLost) held.row = ring[0];
    const elapsed = held?.row ? edgePtsMs - held.row.v_end_ms : 0;
    const required = configuredDelayMs + 11_000;
    if (pendingDiscontinuity) {
      state = { kind: "discontinuity", reason: pendingDiscontinuity };
      pendingDiscontinuity = undefined;
    } else if (signalLost || ring.length === 0 || completedStart === null) {
      state = { kind: "waiting_for_source" };
    } else if (held?.row && !held.locked && !ring.includes(held.row)) { // Once it plays, its start may leave the buffer.
      state = { kind: "discontinuity", reason: "evicted" };
    } else if (held && !held.locked && elapsed < configuredDelayMs) {
      state = { kind: "warming", buffered_ms: elapsed, required_ms: configuredDelayMs };
    } else if (!held && ring.length * GOP_MS < required) {
      state = { kind: "warming", buffered_ms: ring.length * GOP_MS, required_ms: required };
    } else {
      if (held) held.locked = true;
      const rawTarget = edgePtsMs - configuredDelayMs;
      const targetMs = lastLivePlannedMs > 0 ? Math.max(lastLivePlannedMs, rawTarget) : rawTarget;
      const targetIdx = ring.findIndex(r => r.v_start_ms <= targetMs && targetMs < r.v_end_ms);
      const hasWindow = targetIdx >= 1 && targetIdx + 3 < ring.length && targetMs <= completedStart;
      if (!hasWindow) {
        const buffered = Math.max(0, Math.min(configuredDelayMs - 1, edgePtsMs - ring[0].v_start_ms - GOP_MS));
        state = { kind: "warming", buffered_ms: buffered, required_ms: configuredDelayMs };
      } else {
        const slice = ring.slice(targetIdx - 1, targetIdx + 4);
        if (liveOriginSeq === undefined || liveOriginMs === undefined) {
          liveOriginSeq = BigInt(slice[0].seq);
          liveOriginMs = slice[0].v_start_ms;
        }
        const stageRows: StageRow[] = slice.map(r => ({
          seq: r.seq,
          n: Number(BigInt(r.seq) - liveOriginSeq!) + 1,
          v_start_ms: r.v_start_ms,
          v_end_ms: r.v_end_ms,
          a_start_ms: r.a_start_ms,
          a_end_ms: r.a_end_ms,
          video_pts_ms: r.video_pts_ms.slice(),
        }));
        const planId = String(++planSeq);
        const stage: StagePlan = {
          origin_ms: liveOriginMs,
          video_codec: VIDEO_CODEC,
          audio_codec: AUDIO_CODEC,
          rows: stageRows,
        };
        const plan: Plan = {
          plan_id: planId,
          range: {
            axis: currentAxis(),
            start_ms: stageRows[0].v_start_ms,
            end_ms: stageRows[stageRows.length - 1].v_end_ms,
          },
          first_seq: stageRows[0].seq,
          target_seq: stageRows[1].seq,
          last_seq: stageRows[stageRows.length - 1].seq,
          planned_target_ms: targetMs,
          expires_node_ms: now + 1000,
          avc_sha256: AVC_SHA,
          aac_sha256: AAC_SHA,
          pair_sha256: PAIR_SHA,
          stage,
        };
        lastLivePlannedMs = targetMs;
        rememberPlan(planId, liveOriginMs, stageRows, plan.expires_node_ms);
        state = { kind: "ready", plan };
      }
    }

    return {
      kind: "snapshot",
      target: { ...target },
      mode: "stage",
      configured_delay_ms: configuredDelayMs,
      anchor_seq: held?.row?.seq ?? null,
      ...(held?.row ? { anchor_axis: currentAxis() } : {}),
      buffer_sufficient: sufficient && state.kind === "ready",
      completed_start_ms: completedStart,
      edge_pts_ms: signalLost ? null : edgePtsMs,
      edge_arrival_ms: signalLost ? null : Math.min(now, edgeArrivalMs),
      node_ms: now,
      state,
      consecutive_underruns: 0,
    };
  }

  function buildReplayWindow(now: number, rawCursorMs: number, seek: boolean): Reply {
    const bounds = buildBounds();
    if (!bounds || signalLost) {
      return { kind: "replay_lost", target: { ...target }, reason: "signal_lost" };
    }
    let maxRowIdx = -1;
    for (let i = ring.length - 1; i >= 0; i--) {
      if (ring[i].v_end_ms <= bounds.wall_ms) {
        maxRowIdx = i;
        break;
      }
    }
    if (maxRowIdx < 1) {
      plansById.clear();
      return {
        kind: "replay_window",
        target: { ...target },
        node_ms: now,
        configured_delay_ms: configuredDelayMs,
        cursor_ms: bounds.oldest_ms,
        bounds,
        plan: null,
      };
    }
    const maxPlayableMs = ring[maxRowIdx].v_end_ms - 1;
    const minPlayableMs = bounds.oldest_ms;
    const clampedCursor = Math.max(minPlayableMs, Math.min(Math.round(rawCursorMs), maxPlayableMs));
    let targetIdx = 1;
    for (let i = 1; i <= maxRowIdx; i++) {
      if (ring[i].v_start_ms <= clampedCursor && clampedCursor < ring[i].v_end_ms) {
        targetIdx = i;
        break;
      }
    }
    const slice = ring.slice(targetIdx - 1, Math.min(maxRowIdx + 1, targetIdx + 5));
    const stageRows: StageRow[] = slice.map(r => ({
      seq: r.seq,
      n: Number(BigInt(r.seq)) + 1,
      v_start_ms: r.v_start_ms,
      v_end_ms: r.v_end_ms,
      a_start_ms: r.a_start_ms,
      a_end_ms: r.a_end_ms,
      video_pts_ms: r.video_pts_ms.slice(),
    }));
    const planId = String(++planSeq);
    const stage: StagePlan = {
      origin_ms: 0,
      video_codec: VIDEO_CODEC,
      audio_codec: AUDIO_CODEC,
      rows: stageRows,
    };
    const plan: Plan & { stage: StagePlan } = {
      plan_id: planId,
      range: {
        axis: currentAxis(),
        start_ms: stageRows[0].v_start_ms,
        end_ms: stageRows[stageRows.length - 1].v_end_ms,
      },
      first_seq: stageRows[0].seq,
      target_seq: stageRows[1].seq,
      last_seq: stageRows[stageRows.length - 1].seq,
      planned_target_ms: clampedCursor,
      expires_node_ms: now + 1000,
      avc_sha256: AVC_SHA,
      aac_sha256: AAC_SHA,
      pair_sha256: PAIR_SHA,
      stage,
    };
    // The node keeps at most four overlapping grants, and none from before a seek.
    if (seek) plansById.clear();
    for (const [id, old] of plansById) if (old.expiresNodeMs <= now) plansById.delete(id);
    while (plansById.size >= 4) plansById.delete(plansById.keys().next().value!);
    rememberPlan(planId, 0, stageRows, plan.expires_node_ms);
    return {
      kind: "replay_window",
      target: { ...target },
      node_ms: now,
      configured_delay_ms: configuredDelayMs,
      cursor_ms: clampedCursor,
      bounds,
      plan,
    };
  }

  function applyDelay(request: Request): Reply {
    const now = nodeNowMs();
    if (request.op === "describe") {
      syncRing();
      reviewOpen = false;
      return { kind: "described", target: { ...target } };
    }
    if (request.op === "clock") {
      return { kind: "clocked", node_ms: now };
    }
    if (!sameTarget(request.target, target)) {
      return { kind: "rejected", reason: "stale_view" };
    }
    if (request.op !== "start" && target.reader === null) {
      return { kind: "rejected", reason: "stale_view" };
    }

    syncRing();

    switch (request.op) {
      case "play": {
        if (readerMode !== "live" || !held || held.locked || liveOriginSeq !== undefined) return { kind: "rejected", reason: "invalid_mode" };
        if (playRefusals > 0) { playRefusals--; log("delay.play_refused", "busy"); return { kind: "rejected", reason: "busy" }; }
        if (signalLost) return { kind: "rejected", reason: "stale_plan" };
        if (!held.row || edgePtsMs - held.row.v_end_ms < MIN_PLAY_MS) return { kind: "rejected", reason: "invalid_delay" };
        configuredDelayMs = Math.min(configuredDelayMs, edgePtsMs - held.row.v_end_ms);
        held.locked = true;
        log("delay.play", `delay=${configuredDelayMs}ms reader=${target.reader}`);
        return buildLiveSnapshot(now);
      }
      case "start": {
        reviewOpen = false;
        if (request.mode !== "stage") return { kind: "rejected", reason: "invalid_mode" };
        if (request.delay_ms < MIN_PLAY_MS || request.delay_ms > MAX_PLAY_MS) {
          return { kind: "rejected", reason: "invalid_delay" };
        }
        const moment = request.from, first = ring[0];
        let row: RingRow | undefined;
        if (moment) {
          row = ring.find(r => r.seq === moment.seq) ?? (moment.play && first && BigInt(first.seq) > BigInt(moment.seq) ? first : undefined);
          if (signalLost || !sameAxis(moment.axis, currentAxis()) || !row || moment.play !== (edgePtsMs - row.v_end_ms >= request.delay_ms)) {
            log("delay.start_refused", "stale_plan");
            return { kind: "rejected", reason: "stale_plan" };
          }
        }
        target = {
          ...target,
          reader: `${READER_HEX}-${++readerSerial}`,
          revision: String(++revision),
        };
        readerMode = "live";
        configuredDelayMs = request.delay_ms;
        held = moment ? { row, locked: moment.play } : request.anchor === "held" ? { row: signalLost ? undefined : ring.at(-1), locked: false } : undefined;
        liveOriginSeq = undefined;
        liveOriginMs = undefined;
        lastLivePlannedMs = 0;
        pendingDiscontinuity = undefined;
        log("delay.start", `delay=${request.delay_ms}ms reader=${target.reader}`);
        return buildLiveSnapshot(now);
      }
      case "query": {
        if (readerMode !== "live") return { kind: "rejected", reason: "invalid_mode" };
        return buildLiveSnapshot(now);
      }
      case "feedback": {
        if (readerMode !== "live") return { kind: "rejected", reason: "invalid_mode" };
        let drift: number | null = null;
        if (request.presented && !signalLost) {
          const targetMs = edgePtsMs - configuredDelayMs;
          const rawDrift = Math.round(targetMs - request.presented.sample_ms);
          drift = Math.max(-1800, Math.min(1800, rawDrift));
        }
        return { kind: "accepted", target: { ...target }, node_ms: now, drift_ms: drift };
      }
      case "replay_bounds": {
        const bounds = buildBounds();
        if (!bounds) return { kind: "rejected", reason: "unavailable" };
        return { kind: "replay_bounds", target: { ...target }, node_ms: now, bounds };
      }
      case "look_back": {
        if (readerMode !== "live") return { kind: "rejected", reason: "invalid_mode" };
        if (request.cursor_ms < (held?.row?.v_start_ms ?? 0) || !sameAxis(request.axis, currentAxis())) return { kind: "rejected", reason: "stale_plan" };
        if (refusals > 0) {
          refusals--;
          log("delay.look_back_refused", `cursor=${formatIngestClock(request.cursor_ms)}`);
          return { kind: "rejected", reason: "stale_plan" };
        }
        const bounds = buildBounds();
        if (!bounds || request.cursor_ms < bounds.oldest_ms || request.cursor_ms > bounds.wall_ms) {
          log("delay.look_back_stale", `cursor=${request.cursor_ms} oldest=${bounds?.oldest_ms} wall=${bounds?.wall_ms}`);
          return { kind: "rejected", reason: "stale_plan" };
        }
        target = {
          ...target,
          reader: `${READER_HEX}-${++readerSerial}`,
          revision: String(++revision),
        };
        readerMode = "replay";
        log("delay.look_back", `cursor=${formatIngestClock(request.cursor_ms)} reader=${target.reader}`);
        return buildReplayWindow(now, request.cursor_ms, true);
      }
      case "replay_window": {
        if (readerMode !== "replay") return { kind: "rejected", reason: "invalid_mode" };
        if (request.cursor_ms < (held?.row?.v_start_ms ?? 0)) return { kind: "rejected", reason: "stale_plan" };
        const bounds = buildBounds(), visible = request.visible_ms;
        if (bounds && (request.cursor_ms > bounds.wall_ms || (visible !== null && visible > bounds.wall_ms))) {
          return { kind: "rejected", reason: "stale_plan" };
        }
        // Neither the picture on screen nor the asked position may lie before the oldest video, seek or not.
        if (bounds && (request.cursor_ms < bounds.oldest_ms || (visible !== null && visible < bounds.oldest_ms))) {
          plansById.clear();
          log("delay.replay_lost", `evicted visible=${visible} cursor=${request.cursor_ms} oldest=${bounds.oldest_ms}`);
          return { kind: "replay_lost", target: { ...target }, reason: "evicted" };
        }
        return buildReplayWindow(now, request.cursor_ms, request.seek);
      }
      case "return_live": {
        if (readerMode !== "replay") return { kind: "rejected", reason: "invalid_mode" };
        target = {
          ...target,
          reader: `${READER_HEX}-${++readerSerial}`,
          revision: String(++revision),
        };
        readerMode = "live";
        liveOriginSeq = undefined;
        liveOriginMs = undefined;
        lastLivePlannedMs = 0;
        pendingDiscontinuity = undefined;
        log("delay.return_live", `reader=${target.reader}`);
        return buildLiveSnapshot(now);
      }
      case "cancel_switch":
      case "stop": {
        target = { ...target, reader: null, revision: String(++revision) };
        readerMode = "idle";
        held = undefined;
        liveOriginSeq = undefined;
        liveOriginMs = undefined;
        lastLivePlannedMs = 0;
        log(`delay.${request.op}`, `revision=${target.revision}`);
        return { kind: "stopped", target: { ...target } };
      }
      case "frames": {
        return { kind: "frames_set", target: { ...target }, generation: request.generation };
      }
      case "read": {
        return { kind: "rejected", reason: "invalid_mode" };
      }
    }
  }

  const delayPort: DelayPort = {
    async step(rawRequest: Request): Promise<Reply> {
      const request = parseRequest(rawRequest);
      if (heldOp === request.op) {
        if (!holdsEvery) heldOp = undefined;
        await new Promise<void>(resolve => { letGo.push(resolve); });
      }
      return parseReply(structuredClone(applyDelay(request)));
    },
  };

  const saveStep: SaveStep = async (rawRequest: SaveRequest): Promise<SaveReply> => {
    const request = parseSaveRequest(rawRequest);
    syncRing();

    if (request.op === "describe") {
      return parseSaveReply({
        kind: "ready",
        default_duration_ms: 6000,
        max_duration_ms: 12000,
        max_concurrent: 2,
        active_saves: activeOps.size,
        library_ready: true,
      });
    }

    // Like save.rs: a Save that is being written answers for itself, and only two may run at once.
    if (activeOps.has(request.operation_id)) {
      return parseSaveReply({ kind: "in_progress", operation_id: request.operation_id });
    }
    if (request.op === "status") {
      const existing = savedByOp.get(request.operation_id);
      if (existing) {
        log("save.status", `reused op=${request.operation_id.slice(0, 8)}`);
        return parseSaveReply({ ...existing, reused: true });
      }
      log("save.status", `not_found op=${request.operation_id.slice(0, 8)}`);
      return parseSaveReply({ kind: "not_found", operation_id: request.operation_id });
    }

    const busy = () => {
      log("save.rejected", `busy op=${request.operation_id.slice(0, 8)}`);
      return parseSaveReply({ kind: "rejected", code: "busy", message: "Save is busy. Retry the same request.",
        earliest_ms: null, wall_ms: null });
    };
    if (activeOps.size >= 2) return busy();
    const existing = savedByOp.get(request.operation_id);
    if (existing) {
      return parseSaveReply({ ...existing, reused: true });
    }

    const bounds = buildBounds();
    if (saveMode === "rolled_off") {
      log("save.rejected", `expired (rolled_off mode) op=${request.operation_id.slice(0, 8)}`);
      return parseSaveReply({
        kind: "rejected",
        code: "expired",
        message: "That moment already rolled off the ring buffer.",
        earliest_ms: bounds?.oldest_ms ?? null,
        wall_ms: bounds?.wall_ms ?? null,
      });
    }

    // Like save.rs: a Save that names its run of the stream is refused on any other run.
    if (request.run !== undefined && request.run !== streamRun(currentFence())) {
      log("save.rejected", `stale run op=${request.operation_id.slice(0, 8)}`);
      return parseSaveReply({ kind: "rejected", code: "stale_session", message: "The source or playback plan changed.",
        earliest_ms: null, wall_ms: null });
    }

    const ringStart = ring.length > 0 ? ring[0].v_start_ms : null;
    const ringEnd = ring.length > 0 ? ring[ring.length - 1].v_end_ms : null;
    if (ringStart === null || ringEnd === null || request.start_ms < ringStart) {
      log("save.rejected", `expired range op=${request.operation_id.slice(0, 8)}`);
      return parseSaveReply({
        kind: "rejected",
        code: "expired",
        message: "That moment already rolled off the ring buffer.",
        earliest_ms: ringStart,
        wall_ms: bounds?.wall_ms ?? ringEnd,
      });
    }

    if (request.end_ms > Math.min(ringEnd, bounds?.wall_ms ?? ringEnd)) {
      return parseSaveReply({
        kind: "rejected",
        code: "not_ready",
        message: "Both tracks must clear the delay boundary first.",
        earliest_ms: ringStart,
        wall_ms: bounds?.wall_ms ?? ringEnd,
      });
    }

    // Rust checks the range before it reserves room for the clip, so rolled-off footage is never "busy".
    if (saveMode === "busy") return busy();

    activeOps.add(request.operation_id);
    try {
      if (saveDelayMs > 0) {
        await new Promise<void>(resolve => setTimeout(resolve, saveDelayMs));
      }

      if (saveMode === "unconfirmed" || (saveMode === "unconfirmed_once" && !unconfirmedOps.has(request.operation_id))) {
        unconfirmedOps.add(request.operation_id);
        log("save.unconfirmed", `storage_error once op=${request.operation_id.slice(0, 8)}`);
        return parseSaveReply({
          kind: "rejected",
          code: "storage_error",
          message: "Could not confirm the save on disk.",
          earliest_ms: bounds?.oldest_ms ?? null,
          wall_ms: bounds?.wall_ms ?? null,
        });
      }

      const actualStartMs = Math.floor(request.start_ms / GOP_MS) * GOP_MS;
      const actualEndMs = Math.ceil(request.end_ms / GOP_MS) * GOP_MS;
      const durationMs = actualEndMs - actualStartMs;
      const audioOrigin =
        captureSim.getActiveRun()?.audioProvenance === "real_paired" ? "real_paired" : "synthetic_silence";
      const seqNum = saveSeq++;
      const takeId = hex32FromSeq(seqNum);
      const bytes = String(Math.max(1024, durationMs * 720));

      savedStartByTakeId.set(takeId, actualStartMs);
      reviewSim.addSavedTake({
        takeId,
        durationMs,
        actualStartMs,
        actualEndMs,
        createdAtUtc: new Date().toISOString(),
        audioOrigin,
        bytes,
      });

      const savedReply: Extract<SaveReply, { kind: "saved" }> = {
        kind: "saved",
        operation_id: request.operation_id,
        take_id: takeId,
        object_sha256: hex64FromSeq(seqNum),
        requested_start_ms: request.start_ms,
        requested_end_ms: request.end_ms,
        actual_start_ms: actualStartMs,
        actual_end_ms: actualEndMs,
        duration_ms: durationMs,
        bytes,
        audio_origin: audioOrigin,
        reused: false,
      };
      savedByOp.set(request.operation_id, savedReply);
      log("save.committed", `take=${takeId.slice(0, 8)} ${durationMs}ms from=${actualStartMs} total=${reviewSim.getSavedCount()}`);
      if (saveMode === "lost") {
        activeOps.delete(request.operation_id);
        return await new Promise<never>(() => {});
      }
      return parseSaveReply(savedReply);
    } finally {
      activeOps.delete(request.operation_id);
    }
  };

  function thumbBytesForSeq(seq: string): { bytes: Uint8Array; ptsMs: number } | undefined {
    const row = ring.find(r => r.seq === seq);
    if (!row) return undefined;
    let bytes = thumbCache.get(seq);
    if (!bytes) {
      const b64 = renderJpegBase64(row.v_start_ms, 256, 144);
      bytes = base64ToBytes(b64);
      thumbCache.set(seq, bytes);
    }
    return { bytes, ptsMs: row.v_start_ms };
  }

  let currentPlayer: EventTarget | undefined;
  function canvasStage(host: HTMLElement): StageIO {
    const live = !!host.closest?.("[data-rf-live-host]");
    class SyntheticSourceBuffer extends EventTarget {
      updating = false;
      mode: AppendMode = "segments";
      timestampOffset = 0;
      buffered: TimeRanges = makeTimeRanges(0, 0);
      private pendingTicket = 0;

      constructor(
        private readonly onOrigin: (originMs: number) => void,
      ) {
        super();
      }

      abort() {
        this.pendingTicket++;
        this.updating = false;
      }

      private scheduleUpdate(applyChange: () => void) {
        const ticket = ++this.pendingTicket;
        this.updating = true;
        queueMicrotask(() => {
          if (ticket !== this.pendingTicket) return;
          applyChange();
          this.updating = false;
          this.dispatchEvent(new Event("updateend"));
        });
      }

      appendBuffer(data: BufferSource) {
        const bytes =
          data instanceof ArrayBuffer
            ? new Uint8Array(data)
            : new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
        const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
        const kind = bytes.byteLength >= 16 ? view.getUint32(0) : 0;
        const v1 = bytes.byteLength >= 16 ? view.getFloat64(8) : 0;
        const v2 = bytes.byteLength >= 24 ? view.getFloat64(16) : 0;

        this.scheduleUpdate(() => {
          if (kind === 0) {
            this.onOrigin(v1);
          } else {
            const nextStart = this.buffered.length ? Math.min(this.buffered.start(0), v1) : v1;
            const nextEnd = this.buffered.length ? Math.max(this.buffered.end(0), v2) : v2;
            this.buffered = makeTimeRanges(nextStart, nextEnd);
          }
        });
      }

      remove(_start: number, end: number) {
        this.scheduleUpdate(() => {
          if (!Number.isFinite(end) || !this.buffered.length || end >= this.buffered.end(0)) {
            this.buffered = makeTimeRanges(0, 0);
          } else if (end > this.buffered.start(0)) {
            this.buffered = makeTimeRanges(end, this.buffered.end(0));
          }
        });
      }
    }

    class SyntheticMediaSource extends EventTarget {
      sourceBuffers: SyntheticSourceBuffer[] = [];

      constructor(private readonly onOrigin: (originMs: number) => void) {
        super();
      }

      addSourceBuffer(_mime: string) {
        const buffer = new SyntheticSourceBuffer(this.onOrigin);
        this.sourceBuffers.push(buffer);
        return buffer;
      }

      removeSourceBuffer(buffer: SyntheticSourceBuffer) {
        const idx = this.sourceBuffers.indexOf(buffer);
        if (idx >= 0) this.sourceBuffers.splice(idx, 1);
      }
    }

    class SyntheticVideoElement extends EventTarget {
      muted = true;
      paused = true;
      playsInline = true;
      disablePictureInPicture = true;
      className = "absolute inset-0 size-full object-contain";
      private rate = 1;
      private position = 0;
      private originMs = 0;
      private seekPending = false;
      private seekFrameIdx = 0;
      private lastFrameIdx = -1;
      private presentedFrames = 0;
      private lastWallMs = nodeNowMs();
      private frameCb: VideoFrameRequestCallback | undefined;
      private frameHandle = 0;
      private seekTimer: ReturnType<typeof setTimeout> | undefined;
      private playTimer: ReturnType<typeof setInterval> | undefined;
      private released = false;
      readonly source: SyntheticMediaSource;
      private readonly canvas: HTMLCanvasElement | undefined;
      private readonly ctx: CanvasRenderingContext2D | null = null;

      constructor() {
        super();
        this.source = new SyntheticMediaSource(origin => {
          this.originMs = origin;
        });
        if (typeof document !== "undefined") {
          const canvas = document.createElement("canvas");
          canvas.width = 1280;
          canvas.height = 720;
          canvas.className = "absolute inset-0 size-full object-contain block";
          canvas.setAttribute("data-rf-stage-canvas", "true");
          host.append(canvas);
          this.canvas = canvas;
          this.ctx = canvas.getContext("2d");
        }
      }

      set src(value: string) {
        if (value && !this.released) {
          queueMicrotask(() => {
            if (!this.released) this.source.dispatchEvent(new Event("sourceopen"));
          });
        }
      }

      get playbackRate() {
        return this.rate;
      }

      set playbackRate(next: number) {
        this.rate = next;
      }

      get currentTime() {
        return this.position;
      }

      set currentTime(next: number) {
        this.position = next;
        this.seekPending = true;
        this.seekFrameIdx = Math.max(0, Math.round(next * 30));
        this.armSeekTimer();
      }

      get buffered(): TimeRanges {
        const buffers = this.source.sourceBuffers;
        if (live && buffers.length === 1) return buffers[0].buffered; // The live picture has no sound.
        if (buffers.length < 2) return makeTimeRanges(0, 0);
        const [v, a] = buffers;
        if (!v.buffered.length || !a.buffered.length) return makeTimeRanges(0, 0);
        const start = Math.max(v.buffered.start(0), a.buffered.start(0));
        const end = Math.min(v.buffered.end(0), a.buffered.end(0));
        return makeTimeRanges(start, end);
      }

      private armSeekTimer() {
        if (this.released || this.seekTimer !== undefined) return;
        this.seekTimer = setTimeout(() => {
          this.seekTimer = undefined;
          this.flushSeek();
        }, 16);
      }

      private presentFrame(frameIdx: number, now: number) {
        const mediaTime = mediaTimeForFrame(frameIdx);
        const absPtsMs = this.originMs + Math.round(mediaTime * 1000);
        if (this.ctx) {
          paintScene(this.ctx, absPtsMs);
          this.canvas!.dataset.pts = String(absPtsMs);
        }
        const cb = this.frameCb;
        this.frameCb = undefined;
        if (cb) {
          cb(now, {
            presentationTime: now,
            expectedDisplayTime: now + 16,
            width: 1280,
            height: 720,
            mediaTime,
            presentedFrames: ++this.presentedFrames,
            processingDuration: 1,
          } as VideoFrameCallbackMetadata);
        }
      }

      private flushSeek() {
        if (this.released || !this.seekPending || !this.frameCb || seekStall) return;
        const now = nodeNowMs();
        this.seekPending = false;
        this.lastFrameIdx = this.seekFrameIdx;
        this.position = this.seekFrameIdx / 30;
        this.lastWallMs = now;
        this.presentFrame(this.seekFrameIdx, now);
      }

      private onTick() {
        if (this.released) return;
        if (this.seekPending) {
          this.flushSeek();
          return;
        }
        if (this.paused) return;
        const now = nodeNowMs();
        const dt = Math.max(0, Math.min(200, now - this.lastWallMs));
        this.lastWallMs = now;
        this.position += (dt / 1000) * this.rate;

        const range = this.buffered;
        if (range.length === 1) {
          const ceiling = Math.max(range.start(0), range.end(0) - 0.001);
          if (this.position > ceiling) this.position = ceiling;
        }

        const candidateIdx = Math.floor(this.position * 30 + 1e-4);
        const maxIdx = range.length === 1 ? Math.max(0, Math.ceil(range.end(0) * 30) - 1) : candidateIdx;
        const targetIdx = Math.min(candidateIdx, maxIdx);
        if (targetIdx > this.lastFrameIdx && this.frameCb) {
          this.lastFrameIdx = targetIdx;
          this.presentFrame(targetIdx, now);
        }
      }

      async play() {
        if (this.released) return;
        this.paused = false;
        this.lastWallMs = nodeNowMs();
        if (this.playTimer === undefined) {
          this.playTimer = setInterval(() => this.onTick(), 33);
        }
      }

      pause() {
        this.paused = true;
        if (this.playTimer !== undefined) {
          clearInterval(this.playTimer);
          this.playTimer = undefined;
        }
      }

      requestVideoFrameCallback(cb: VideoFrameRequestCallback): number {
        this.frameCb = cb;
        if (this.seekPending) {
          this.armSeekTimer();
        }
        return ++this.frameHandle;
      }

      cancelVideoFrameCallback(_id: number) {
        this.frameCb = undefined;
      }

      removeAttribute(_name: string) {}
      load() {}

      release() {
        this.released = true;
        this.pause();
        if (this.seekTimer !== undefined) {
          clearTimeout(this.seekTimer);
          this.seekTimer = undefined;
        }
        this.frameCb = undefined;
        this.canvas?.remove();
      }
    }

    return {
      windows: false,
      now: nodeNowMs,
      timer(ms, fire) {
        const id = setTimeout(fire, ms);
        return () => clearTimeout(id);
      },
      supports(mime) {
        return (
          /^video\/mp4;\s*codecs="avc1\.[\da-f]{6}"$/i.test(mime) ||
          /^audio\/mp4;\s*codecs="mp4a\.40\.2"$/i.test(mime)
        );
      },
      create() {
        const video = new SyntheticVideoElement();
        if (!live) currentPlayer = video;
        return {
          video: video as unknown as HTMLVideoElement,
          source: video.source as unknown as MediaSource,
          url: "blob:retakeforge-capture-sim",
          release: () => video.release(),
        };
      },
      async fetch(url, init) {
        if (init.signal?.aborted) {
          throw new DOMException("Aborted", "AbortError");
        }
        const protoHeaders = { "x-rf-proto": "1" };

        if (url.endsWith("/health")) {
          return new Response(null, { status: 204, headers: protoHeaders });
        }

        const liveAt = url.indexOf("/live/v1/");
        if (liveAt >= 0 && !url.endsWith("/still")) {
          const headers = { ...protoHeaders, "cache-control": "no-store" };
          liveStillRequests++;
          if (surface !== "desk") {
            log("live.refused", "room_tv");
            return new Response(null, { status: 403, headers });
          }
          syncRing();
          if (signalLost || !ring.length) return new Response(null, { status: 404, headers });
          const run = `${ringGeneration}/${publisherEpoch}/0`, [kind, ...rest] = url.slice(liveAt + "/live/v1/".length).split("/");
          if (kind === "init") {
            log("live.init", run);
            const bytes = encodeInitPayload(0);
            return new Response(bytes, { headers: { ...headers, "content-length": String(bytes.byteLength), "x-rf-run": run, "x-rf-after": "0", "x-rf-last": "0", "x-rf-codec": VIDEO_CODEC } });
          }
          if (rest.slice(0, 3).join("/") !== run) return new Response(null, { status: 409, headers });
          // A clock that stands still in a test still shows the camera, as a person in front of it would see.
          const edge = Math.floor((frozen ? edgePtsMs + nodeNowMs() - ringAnchorNodeMs : edgePtsMs) * 30 / 1000), after = Number(rest[3]);
          const from = after > 0 && edge - after < 60 ? after : Math.floor(edge / 30) * 30;
          if (edge - from < 1) return new Response(null, { status: 204, headers: { ...headers, "x-rf-run": run, "x-rf-after": String(after), "x-rf-last": String(after) } });
          const bytes = encodeFragPayload(from / 30, edge / 30);
          return new Response(bytes, { headers: { ...headers, "content-length": String(bytes.byteLength), "x-rf-run": run, "x-rf-after": String(after), "x-rf-last": String(edge) } });
        }
        if (url.endsWith("/live/v1/still")) {
          liveStillRequests++;
          if (surface !== "desk") {
            log("live_still.refused", "room_tv");
            return new Response(null, {
              status: 403,
              headers: { ...protoHeaders, "cache-control": "no-store" },
            });
          }
          if (signalLost) {
            return new Response(null, {
              status: 404,
              headers: { ...protoHeaders, "cache-control": "no-store" },
            });
          }
          syncRing();
          const now = nodeNowMs();
          if (lastLiveStillAt !== undefined && now - lastLiveStillAt < 500) {
            return new Response(null, {
              status: 429,
              headers: { ...protoHeaders, "cache-control": "no-store" },
            });
          }
          const newest = ring[ring.length - 1];
          if (!newest) {
            return new Response(null, {
              status: 404,
              headers: { ...protoHeaders, "cache-control": "no-store" },
            });
          }
          if (!liveStillCache || liveStillCache.seq !== newest.seq || liveStillCache.ptsMs !== newest.v_start_ms) {
            const b64 = renderJpegBase64(newest.v_start_ms, 384, 216);
            liveStillCache = { seq: newest.seq, ptsMs: newest.v_start_ms, bytes: base64ToBytes(b64) };
          }
          lastLiveStillAt = now;
          log("live_still.served", `seq=${newest.seq} pts=${newest.v_start_ms}`);
          return new Response(liveStillCache.bytes, {
            status: 200,
            headers: {
              ...protoHeaders,
              "content-type": "image/jpeg",
              "cache-control": "no-store",
              "x-rf-seq": newest.seq,
              "x-rf-pts-ms": String(newest.v_start_ms),
              "content-length": String(liveStillCache.bytes.byteLength),
            },
          });
        }

        const delayIdx = url.indexOf("/delay/v1/");
        if (delayIdx >= 0) {
          if (mediaBusy) return new Response(null, { status: 503, headers: protoHeaders });
          if (mediaMs) {
            mediaBusy = true;
            await new Promise(resolve => setTimeout(resolve, mediaMs));
            mediaBusy = false;
          }
          const parts = url.slice(delayIdx + "/delay/v1/".length).split("/");
          const [reader, rev, planId, kind, track, seq] = parts;
          const stored = plansById.get(planId);
          // As on the node: a plan it no longer holds is a conflict, one that ran out in Look-Back is gone.
          if (!stored || stored.reader !== reader || stored.revision !== rev || reader !== target.reader) {
            return new Response(null, { status: 409, headers: protoHeaders });
          }
          if (readerMode === "replay" && stored.expiresNodeMs <= nodeNowMs()) {
            return new Response(null, { status: 410, headers: protoHeaders });
          }
          const contentType = track === "v" ? "video/mp4" : "audio/mp4";
          if (kind === "init") {
            const payload = encodeInitPayload(stored.originMs);
            return new Response(payload, {
              status: 200,
              headers: {
                ...protoHeaders,
                "content-type": contentType,
                "cache-control": "no-store",
                "x-rf-plan": planId,
                "content-length": String(payload.byteLength),
              },
            });
          }
          if (kind === "frag" && seq && isU64(seq)) {
            const row = stored.rows.get(seq);
            if (!row) {
              return new Response(null, { status: 409, headers: protoHeaders });
            }
            const startMs = track === "v" ? row.v_start_ms : row.a_start_ms;
            const endMs = track === "v" ? row.v_end_ms : row.a_end_ms;
            const payload = encodeFragPayload(
              (startMs - stored.originMs) / 1000,
              (endMs - stored.originMs) / 1000,
            );
            return new Response(payload, {
              status: 200,
              headers: {
                ...protoHeaders,
                "content-type": contentType,
                "cache-control": "no-store",
                "x-rf-plan": planId,
                "x-rf-seq": seq,
                "content-length": String(payload.byteLength),
              },
            });
          }
          return new Response(null, { status: 404, headers: protoHeaders });
        }

        const stageIdx = url.indexOf("/stage/v1/");
        if (stageIdx >= 0) {
          const parts = url.slice(stageIdx + "/stage/v1/".length).split("/");
          const [reader, rev, planId, generation, kind, seq] = parts;
          if (kind !== "thumb" || reader !== target.reader || rev !== target.revision || !seq) {
            return new Response(null, { status: 410, headers: protoHeaders });
          }
          thumbRequests++;
          if (thumbDelayMs) await new Promise(resolve => setTimeout(resolve, thumbDelayMs));
          const thumb = thumbBytesForSeq(seq);
          if (!thumb) {
            return new Response(null, { status: 404, headers: protoHeaders });
          }
          return new Response(thumb.bytes, {
            status: 200,
            headers: {
              ...protoHeaders,
              "content-type": "image/jpeg",
              "cache-control": "no-store",
              "x-rf-plan": planId,
              "x-rf-generation": generation,
              "x-rf-seq": seq,
              "x-rf-pts-ms": String(thumb.ptsMs),
              "content-length": String(thumb.bytes.byteLength),
            },
          });
        }

        return new Response(null, { status: 404, headers: protoHeaders });
      },
    };
  }

  async function fullscreen(action: "read" | "toggle"): Promise<boolean | undefined> {
    if (
      typeof document === "undefined" ||
      !document.fullscreenEnabled ||
      typeof document.documentElement?.requestFullscreen !== "function"
    ) {
      return undefined;
    }
    if (action === "toggle") {
      try {
        if (document.fullscreenElement) {
          await document.exitFullscreen();
        } else {
          await document.documentElement.requestFullscreen();
        }
      } catch {
        // Gesture or browser policy refused fullscreen; report actual state below.
      }
      fullscreenState = !!document.fullscreenElement;
      log("host.fullscreen", `toggle -> ${fullscreenState}`);
      return fullscreenState;
    }
    fullscreenState = !!document.fullscreenElement;
    return fullscreenState;
  }

  return {
    initialTarget,
    getIdleTarget() {
      if (target.reader !== null) {
        target = { ...target, reader: null, revision: String(++revision) };
        readerMode = "idle";
        held = undefined;
      }
      captureSim.resetRun();
      reviewOpen = false;
      return { ...target };
    },
    delayPort,
    captureSim,
    capturePort: captureSim.port,
    reviewSim,
    reviewPort,
    librarySource,
    saveStep,
    canvasStage,
    fullscreen,
    setOnlyTv(on) {
      onlyTv = on;
      log("world.only_tv", String(on));
    },
    tvClipsPort: {
      read: async () => ({ allowed: tvClipsAllowed, saved: true }),
      async set(allowed) {
        const saved = !tvClipsFail && !(allowed && surface === "room_tv");
        tvClipsFail = false;
        if (!allowed || saved) tvClipsAllowed = allowed;
        log("world.tv_clips", `${allowed} saved=${saved}`);
        return { allowed: tvClipsAllowed, saved };
      },
    },
    failTvClips() { tvClipsFail = true; },
    setScreenCheckDelay(ms) { screenCheckMs = Math.max(0, ms); },
    setSurface(next) {
      surface = next;
      captureSim.setSurface(next);
      if (next === "room_tv") fullscreenState = true;
      log("world.surface", next);
    },
    getSurface: () => surface,
    setSaveMode(next) {
      saveMode = next;
      unconfirmedOps.clear();
      log("world.save_mode", next);
    },
    getSaveMode: () => saveMode,
    setThumbDelay(ms) { thumbDelayMs = Math.max(0, ms); },
    setMediaTime(ms) { mediaMs = Math.max(0, ms); },
    setSaveDelay(ms) { saveDelayMs = Math.max(0, ms); },
    setSeekStall(stalled) { seekStall = stalled; },
    holdReply(op, every = false) { heldOp = op; holdsEvery = every; },
    releaseReply() { heldOp = undefined; for (const go of letGo.splice(0)) go(); },
    refusePlay(times) { playRefusals = Math.max(0, times); },
    refuseLookBack(times) { refusals = Math.max(0, times); },
    failPlayer() {
      currentPlayer?.dispatchEvent(new Event("error"));
    },
    newRun() {
      // The same camera, opened again. Its pictures get new numbers, and nothing from before is left.
      seedRing(0);
      pendingDiscontinuity = "publisher_changed";
      log("world.signal", "new_run");
    },
    setSignalLost(lost) {
      if (signalLost === lost) return;
      signalLost = lost;
      captureSim.setSignalLost(lost);
      if (lost) {
        pendingDiscontinuity = "signal_lost";
        log("world.signal", "lost");
      } else {
        ringAnchorNodeMs = nodeNowMs();
        ringBasePtsMs = edgePtsMs;
        ringShiftMs = 0;
        syncRing();
        log("world.signal", "reconnected");
      }
    },
    dropCamera() {
      captureSim.dropCamera();
      log("world.drop_camera", "dropped");
    },
    replaceCamera(next) {
      captureSim.replaceCamera(next);
      log("world.replace_camera", next ? `${next.device_id}:${next.name ?? ""}` : "default");
    },
    setSystem(next) {
      captureSim.setSystem(next);
      log("world.system", next);
    },
    sleepPort: {
      read: async () => ({ awake_ms: nodeNowMs(), slept_ms: sleptMs, minimized: false, display: displayEvidence() }),
      async running(on) { keptAwake = on; return awakeRefused; },
    },
    setAwakeRefused(refused) { awakeRefused = refused; },
    sleep(ms) {
      sleptMs += Math.max(0, Math.round(ms));
      prewarmMs = 0; // A camera that opens after this has no history either.
      seedRing(0);
      pendingDiscontinuity = "signal_lost";
      log("world.sleep", `${ms}ms`);
    },
    setDisplay(next) { display = next; },
    setNoDevices(next) {
      captureSim.setNoDevices(next);
      log("world.no_devices", String(next));
    },
    setObs(next) {
      captureSim.setObs(next);
      log("world.obs", next);
    },
    setFfmpeg(next) {
      captureSim.setFfmpeg(next);
      log("world.ffmpeg", next);
    },
    setLegacyDisabled(next) {
      captureSim.setLegacyDisabled(next);
      log("world.legacy_disabled", String(next));
    },
    setPrewarmMs(ms) {
      prewarmMs = Math.max(0, Math.min(80_000, Math.round(ms)));
    },
    resetRing(spanMs?: number) {
      if (spanMs !== undefined) {
        prewarmMs = Math.max(0, Math.min(80_000, Math.round(spanMs)));
      }
      seedRing(prewarmMs);
      log("world.reset_ring", `prewarm=${prewarmMs}ms`);
    },
    freezeClock(value) {
      syncRing();
      frozen = value;
      ringAnchorNodeMs = nodeNowMs();
      ringBasePtsMs = edgePtsMs;
      ringShiftMs = 0;
    },
    advance(ms) {
      const delta = Math.max(0, Math.round(ms));
      if (!delta) return;
      ringShiftMs += delta;
      syncRing();
      log("world.advance", `+${delta}ms edge=${formatIngestClock(edgePtsMs)}`);
    },
    getEdgePtsMs() {
      syncRing();
      return edgePtsMs;
    },
    getBufferedMs() {
      syncRing();
      return ring.length > 0 ? Math.max(0, edgePtsMs - ring[0].v_start_ms) : 0;
    },
    getFullscreen: () => fullscreenState,
    isReviewOpen: () => reviewOpen,
    getState() {
      syncRing();
      const cap = captureSim.getState();
      return {
        surface,
        saveMode,
        signalLost: cap.signalLost,
        noDevices: cap.noDevices,
        legacyDisabled: cap.legacyDisabled,
        fullscreen: fullscreenState,
        edgePtsMs,
        edgeClock: formatIngestClock(edgePtsMs),
        readerMode,
        configuredDelayMs,
        bufferedMs: ring.length > 0 ? Math.max(0, edgePtsMs - ring[0].v_start_ms) : 0,
        savedCount: reviewSim.getSavedCount(),
        reviewOpen,
        activeCaptureRunId: cap.activeRun?.runId ?? null,
        liveStillRequests,
        thumbRequests,
        captureStarts,
        keptAwake,
        replyHeld: letGo.length > 0,
        previewActive: readerMode === "idle" && cap.activeRun?.sourceKind === "direct" && surface === "desk" && !reviewOpen,
        anchorSeq: held?.row?.seq ?? null,
        firstSeq: liveOriginSeq?.toString() ?? null,
      };
    },
    getLog: () => logs.slice(),
    clearLog() {
      logs.length = 0;
    },
    log,
  };
}
