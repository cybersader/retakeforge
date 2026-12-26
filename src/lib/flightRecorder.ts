import {
  diagPortLive,
  hasTauriDiagHost,
  WATCH_TARGETS,
  type ClockSyncMode,
  type DiagCategory,
  type DiagClockReply,
  type DiagLane,
  type DiagPort,
  type DomRole,
  type DomSkeletonNode,
  type DomSkeletonPayload,
  type FeBundleInput,
  type FeClockSyncSummary,
  type FeDroppedCounts,
  type FeEventKind,
  type FeEventRecord,
  type FeRectRecord,
  type LauncherKind,
  type SymptomTag,
  type WatchTarget,
} from "../ipc/diag";

export const WINDOW_US = 60_000_000;
export const PENDING_MIRROR_TTL_MS = 300_000;
export const MAX_WATCHED_ELEMENTS = 16;
export const STREAM_RING_CAPACITY = 8_192;
export const RECT_RING_CAPACITY = 4_096;
export const STICKY_RING_CAPACITY = 2_048;
export const STREAM_BUDGET_LIMIT_BYTES = 1_572_864; // 1.5 MiB
export const STICKY_BUDGET_LIMIT_BYTES = 262_144; // 256 KiB
export const LAST_BUNDLE_STORAGE_KEY = "rf-last-rfbug-bundle";

const CATEGORIES: readonly DiagCategory[] = [
  "rs_gop",
  "rs_delay",
  "rs_save",
  "rs_display",
  "ipc_delay",
  "state_transition",
  "ui_action",
  "frame_strip",
  "layout_rect",
  "input_pointer",
  "diag_meta",
];

const CATEGORY_INDEX = new Map<DiagCategory, number>(CATEGORIES.map((c, i) => [c, i]));

const EVENT_KINDS: readonly FeEventKind[] = [
  "strip_frame",
  "wall_observe",
  "pointer_down",
  "pointer_move",
  "pointer_up",
  "wheel_scrub",
  "key_action",
  "ui_click",
  "mode_transition",
  "status_transition",
  "ipc_request",
  "ipc_reply",
  "ipc_error",
  "clock_sync",
  "surface_change",
  "sheet_opened",
  "sheet_revoked",
];

const KIND_INDEX = new Map<FeEventKind, number>(EVENT_KINDS.map((k, i) => [k, i]));
const WATCH_TARGET_SET = new Set<string>(WATCH_TARGETS);
const WATCH_TARGET_INDEX = new Map<WatchTarget, number>(WATCH_TARGETS.map((t, i) => [t, i]));

const ALLOWED_ROLES = new Set<DomRole>([
  "region",
  "group",
  "button",
  "slider",
  "canvas",
  "status",
  "dialog",
  "alert",
  "main",
  "aside",
  "header",
  "other",
]);

function inferDomRole(el: Element): DomRole {
  const attr = el.getAttribute("role")?.toLowerCase();
  if (attr && ALLOWED_ROLES.has(attr as DomRole)) return attr as DomRole;
  const tag = el.tagName.toLowerCase();
  if (tag === "button") return "button";
  if (tag === "canvas") return "canvas";
  if (tag === "main") return "main";
  if (tag === "aside") return "aside";
  if (tag === "header") return "header";
  if (tag === "dialog") return "dialog";
  return "other";
}

function normalizeWatchTarget(raw: string | null): WatchTarget | undefined {
  if (!raw || !WATCH_TARGET_SET.has(raw)) return undefined;
  return raw as WatchTarget;
}

class TypedEventRing {
  readonly capacity: number;
  readonly perfUs: Float64Array;
  readonly cat: Uint8Array;
  readonly kind: Uint8Array;
  readonly a: Float64Array;
  readonly b: Float64Array;
  readonly c: Float64Array;
  readonly d: Float64Array;
  readonly flags: Uint32Array;
  writeIdx = 0;
  count = 0;

  constructor(capacity: number) {
    this.capacity = capacity;
    this.perfUs = new Float64Array(capacity);
    this.cat = new Uint8Array(capacity);
    this.kind = new Uint8Array(capacity);
    this.a = new Float64Array(capacity);
    this.b = new Float64Array(capacity);
    this.c = new Float64Array(capacity);
    this.d = new Float64Array(capacity);
    this.flags = new Uint32Array(capacity);
  }

  get byteLength(): number {
    return (
      this.perfUs.byteLength +
      this.cat.byteLength +
      this.kind.byteLength +
      this.a.byteLength +
      this.b.byteLength +
      this.c.byteLength +
      this.d.byteLength +
      this.flags.byteLength
    );
  }

  push(
    perfUs: number,
    catIdx: number,
    kindIdx: number,
    a: number,
    b: number,
    c: number,
    d: number,
    flags: number,
  ): number {
    const idx = this.writeIdx;
    const cutoffPerfUs = Math.max(0, perfUs - WINDOW_US);
    let evictedInWindowCat = -1;
    if (this.count === this.capacity) {
      if (this.perfUs[idx] >= cutoffPerfUs) {
        evictedInWindowCat = this.cat[idx];
      }
    } else {
      this.count += 1;
    }
    this.perfUs[idx] = perfUs;
    this.cat[idx] = catIdx;
    this.kind[idx] = kindIdx;
    this.a[idx] = Number.isFinite(a) ? a : 0;
    this.b[idx] = Number.isFinite(b) ? b : 0;
    this.c[idx] = Number.isFinite(c) ? c : 0;
    this.d[idx] = Number.isFinite(d) ? d : 0;
    this.flags[idx] = flags >>> 0;
    this.writeIdx = (idx + 1) % this.capacity;
    return evictedInWindowCat;
  }

  readSince(cutoffPerfUs: number, offsetUs: number, lane: DiagLane): FeEventRecord[] {
    const out: FeEventRecord[] = [];
    const start = this.count === this.capacity ? this.writeIdx : 0;
    for (let i = 0; i < this.count; i++) {
      const idx = (start + i) % this.capacity;
      const pTs = this.perfUs[idx];
      if (pTs < cutoffPerfUs) continue;
      out.push({
        node_us: Math.max(0, Math.round(pTs + offsetUs)),
        lane,
        category: CATEGORIES[this.cat[idx]] ?? "diag_meta",
        kind: EVENT_KINDS[this.kind[idx]] ?? "ui_click",
        a: this.a[idx],
        b: this.b[idx],
        c: this.c[idx],
        d: this.d[idx],
        flags: this.flags[idx],
      });
    }
    return out;
  }

  clear(): void {
    this.writeIdx = 0;
    this.count = 0;
  }
}

class TypedRectRing {
  readonly capacity: number;
  readonly perfUs: Float64Array;
  readonly target: Uint8Array;
  readonly x: Float32Array;
  readonly y: Float32Array;
  readonly w: Float32Array;
  readonly h: Float32Array;
  readonly dx: Float32Array;
  readonly dy: Float32Array;
  readonly dprX100: Uint16Array;
  readonly flags: Uint8Array;
  writeIdx = 0;
  count = 0;

  constructor(capacity: number) {
    this.capacity = capacity;
    this.perfUs = new Float64Array(capacity);
    this.target = new Uint8Array(capacity);
    this.x = new Float32Array(capacity);
    this.y = new Float32Array(capacity);
    this.w = new Float32Array(capacity);
    this.h = new Float32Array(capacity);
    this.dx = new Float32Array(capacity);
    this.dy = new Float32Array(capacity);
    this.dprX100 = new Uint16Array(capacity);
    this.flags = new Uint8Array(capacity);
  }

  get byteLength(): number {
    return (
      this.perfUs.byteLength +
      this.target.byteLength +
      this.x.byteLength +
      this.y.byteLength +
      this.w.byteLength +
      this.h.byteLength +
      this.dx.byteLength +
      this.dy.byteLength +
      this.dprX100.byteLength +
      this.flags.byteLength
    );
  }

  push(
    perfUs: number,
    targetIdx: number,
    x: number,
    y: number,
    w: number,
    h: number,
    dx: number,
    dy: number,
    dprX100: number,
    visible: boolean,
    inert: boolean,
    shifted: boolean,
  ): boolean {
    const idx = this.writeIdx;
    const cutoffPerfUs = Math.max(0, perfUs - WINDOW_US);
    let evictedInWindow = false;
    if (this.count === this.capacity) {
      evictedInWindow = this.perfUs[idx] >= cutoffPerfUs;
    } else {
      this.count += 1;
    }
    this.perfUs[idx] = perfUs;
    this.target[idx] = targetIdx;
    this.x[idx] = x;
    this.y[idx] = y;
    this.w[idx] = w;
    this.h[idx] = h;
    this.dx[idx] = dx;
    this.dy[idx] = dy;
    this.dprX100[idx] = Math.max(50, Math.min(800, Math.round(dprX100)));
    this.flags[idx] = (visible ? 1 : 0) | (inert ? 2 : 0) | (shifted ? 4 : 0);
    this.writeIdx = (idx + 1) % this.capacity;
    return evictedInWindow;
  }

  readSince(cutoffPerfUs: number, offsetUs: number): FeRectRecord[] {
    const baselineByTarget = new Map<number, FeRectRecord>();
    const inWindow: FeRectRecord[] = [];
    const cutoffNodeUs = Math.max(0, Math.round(cutoffPerfUs + offsetUs));
    const start = this.count === this.capacity ? this.writeIdx : 0;

    for (let i = 0; i < this.count; i++) {
      const idx = (start + i) % this.capacity;
      const pTs = this.perfUs[idx];
      const f = this.flags[idx];
      const targetIdx = this.target[idx];
      const rec: FeRectRecord = {
        node_us: Math.max(0, Math.round(pTs + offsetUs)),
        target: WATCH_TARGETS[targetIdx] ?? "other-watched",
        x: Math.round(this.x[idx] * 10) / 10,
        y: Math.round(this.y[idx] * 10) / 10,
        w: Math.round(this.w[idx] * 10) / 10,
        h: Math.round(this.h[idx] * 10) / 10,
        dx: Math.round(this.dx[idx] * 10) / 10,
        dy: Math.round(this.dy[idx] * 10) / 10,
        dpr_x100: this.dprX100[idx],
        visible: (f & 1) !== 0,
        inert: (f & 2) !== 0,
        shifted: (f & 4) !== 0,
      };
      if (pTs < cutoffPerfUs) {
        baselineByTarget.set(targetIdx, {
          ...rec,
          node_us: cutoffNodeUs,
          dx: 0,
          dy: 0,
          shifted: false,
        });
      } else {
        inWindow.push(rec);
      }
    }

    const baselines = Array.from(baselineByTarget.values());
    return [...baselines, ...inWindow];
  }

  clear(): void {
    this.writeIdx = 0;
    this.count = 0;
  }
}

interface LastWatchedRect {
  x: number;
  y: number;
  w: number;
  h: number;
  visible: boolean;
  inert: boolean;
}

export interface RfbugBundleFiles {
  "manifest.json": string;
  "consent.json": string;
  "timeline/rust.ndjson": string;
  "timeline/fe.ndjson": string;
  "timeline/fe_rects.ndjson": string;
  "dom/skeleton.json": string;
}

export interface RfbugLocalArchive {
  format: "retakeforge.rfbug.v1";
  bundle_name: string;
  files: RfbugBundleFiles;
  total_events: number;
  total_bytes: number;
}

export interface FlightRecorderMemoryBudget {
  streamBytes: number;
  rectBytes: number;
  streamPlusRectBytes: number;
  stickyBytes: number;
  totalBytes: number;
}

export interface FlightRecorder {
  memoryBudget(): FlightRecorderMemoryBudget;
  clockSyncState(): FeClockSyncSummary;
  nowNodeUs(): number;
  syncClock(clockFn?: () => Promise<DiagClockReply>, probes?: number): Promise<FeClockSyncSummary>;
  record(
    category: DiagCategory,
    kind: FeEventKind,
    lane: DiagLane,
    a?: number,
    b?: number,
    c?: number,
    d?: number,
    flags?: number,
  ): void;
  recordStripFrame(wallMs: number, cursorMs: number, atMs: number, wallPx: number, scale?: number): void;
  recordAction(kind: FeEventKind, code?: number, valueA?: number, valueB?: number): void;
  recordTransition(kind: FeEventKind, fromCode: number, toCode: number, detailCode?: number): void;
  recordRectSample(
    target: WatchTarget,
    rect: { x: number; y: number; w: number; h: number; visible: boolean; inert: boolean },
    dpr?: number,
  ): boolean;
  observeWatchedElements(root?: ParentNode): number;
  captureDomSkeleton(root?: ParentNode): DomSkeletonPayload;
  startDomWatch(root?: ParentNode): () => void;
  snapshot(symptoms?: readonly SymptomTag[], root?: ParentNode): FeBundleInput;
  freezePendingMirrored(root?: ParentNode): void;
  consumePendingMirrored(): FeBundleInput | null;
  clearPendingMirrored(): void;
  clear(): void;
}

export function createFlightRecorder(
  nowMs: () => number = () => (typeof performance !== "undefined" ? performance.now() : Date.now()),
): FlightRecorder {
  const stream = new TypedEventRing(STREAM_RING_CAPACITY);
  const rects = new TypedRectRing(RECT_RING_CAPACITY);
  const sticky = new TypedEventRing(STICKY_RING_CAPACITY);
  const dropped = new Uint32Array(CATEGORIES.length);
  const lastRects = new Map<WatchTarget, LastWatchedRect>();

  let syncMode: ClockSyncMode = "browser_local";
  let offsetUs = 0;
  let minRttUs = 0;
  let sampleCount = 0;
  let pendingMirrored: { capturedAtMs: number; snapshot: FeBundleInput } | null = null;

  function nowPerfUs(): number {
    return Math.max(0, Math.round(nowMs() * 1000));
  }

  function nowNodeUs(): number {
    return Math.max(0, Math.round(nowPerfUs() + offsetUs));
  }

  function record(
    category: DiagCategory,
    kind: FeEventKind,
    lane: DiagLane,
    a = 0,
    b = 0,
    c = 0,
    d = 0,
    flags = 0,
  ): void {
    const catIdx = CATEGORY_INDEX.get(category) ?? 10;
    const kindIdx = KIND_INDEX.get(kind) ?? 7;
    const ring = lane === "sticky" ? sticky : stream;
    const evicted = ring.push(nowPerfUs(), catIdx, kindIdx, a, b, c, d, flags);
    if (evicted >= 0) {
      dropped[evicted] += 1;
    }
  }

  function recordRectSample(
    target: WatchTarget,
    rect: { x: number; y: number; w: number; h: number; visible: boolean; inert: boolean },
    dpr = typeof window !== "undefined" ? window.devicePixelRatio || 1 : 1,
  ): boolean {
    const prev = lastRects.get(target);
    const dx = prev ? rect.x - prev.x : 0;
    const dy = prev ? rect.y - prev.y : 0;
    const dw = prev ? rect.w - prev.w : 0;
    const dh = prev ? rect.h - prev.h : 0;
    const changed =
      !prev ||
      Math.abs(dx) >= 0.5 ||
      Math.abs(dy) >= 0.5 ||
      Math.abs(dw) >= 0.5 ||
      Math.abs(dh) >= 0.5 ||
      rect.visible !== prev.visible ||
      rect.inert !== prev.inert;
    if (!changed) return false;

    const shifted =
      !!prev &&
      prev.visible &&
      rect.visible &&
      (Math.abs(dx) > 2 || Math.abs(dy) > 2 || Math.abs(dw) > 2 || Math.abs(dh) > 2);

    lastRects.set(target, { ...rect });
    const targetIdx = WATCH_TARGET_INDEX.get(target) ?? 15;
    const evicted = rects.push(
      nowPerfUs(),
      targetIdx,
      rect.x,
      rect.y,
      rect.w,
      rect.h,
      dx,
      dy,
      Math.round(dpr * 100),
      rect.visible,
      rect.inert,
      shifted,
    );
    if (evicted) {
      const idx = CATEGORY_INDEX.get("layout_rect") ?? 8;
      dropped[idx] += 1;
    }
    return true;
  }

  function observeWatchedElements(root?: ParentNode): number {
    const scope = root ?? (typeof document !== "undefined" ? document : undefined);
    if (!scope || typeof scope.querySelectorAll !== "function") return 0;
    const nodes = scope.querySelectorAll("[data-fr]");
    let changes = 0;
    const seen = new Set<WatchTarget>();
    const dpr = typeof window !== "undefined" ? window.devicePixelRatio || 1 : 1;

    for (let i = 0; i < nodes.length && seen.size < MAX_WATCHED_ELEMENTS; i++) {
      const el = nodes[i];
      const target = normalizeWatchTarget(el.getAttribute("data-fr"));
      if (!target || seen.has(target)) continue;
      seen.add(target);
      const box = el.getBoundingClientRect();
      const inert = Boolean((el as HTMLElement).inert) || !!el.closest("[inert]");
      const visible = box.width > 0 && box.height > 0 && !inert;
      if (
        recordRectSample(
          target,
          { x: box.x, y: box.y, w: box.width, h: box.height, visible, inert },
          dpr,
        )
      ) {
        changes += 1;
      }
    }

    for (const [target, prev] of lastRects.entries()) {
      if (!seen.has(target) && prev.visible) {
        if (
          recordRectSample(
            target,
            { x: prev.x, y: prev.y, w: 0, h: 0, visible: false, inert: true },
            dpr,
          )
        ) {
          changes += 1;
        }
      }
    }
    return changes;
  }

  function captureDomSkeleton(root?: ParentNode): DomSkeletonPayload {
    const scope = root ?? (typeof document !== "undefined" ? document : undefined);
    const viewportW = typeof window !== "undefined" ? Math.round(window.innerWidth) : 0;
    const viewportH = typeof window !== "undefined" ? Math.round(window.innerHeight) : 0;
    const dpr = typeof window !== "undefined" ? window.devicePixelRatio || 1 : 1;
    const nodes: DomSkeletonNode[] = [];

    if (scope && typeof scope.querySelectorAll === "function") {
      const elements = scope.querySelectorAll("[data-fr]");
      const seen = new Set<WatchTarget>();
      for (let i = 0; i < elements.length && nodes.length < MAX_WATCHED_ELEMENTS; i++) {
        const el = elements[i];
        const target = normalizeWatchTarget(el.getAttribute("data-fr"));
        if (!target || seen.has(target)) continue;
        seen.add(target);
        const box = el.getBoundingClientRect();
        const inert = Boolean((el as HTMLElement).inert) || !!el.closest("[inert]");
        const visible = box.width > 0 && box.height > 0 && !inert;
        const clipped =
          viewportW > 0 &&
          viewportH > 0 &&
          (box.x < 0 || box.y < 0 || box.right > viewportW || box.bottom > viewportH);
        nodes.push({
          target,
          role: inferDomRole(el),
          x: Math.round(box.x * 10) / 10,
          y: Math.round(box.y * 10) / 10,
          w: Math.round(box.width * 10) / 10,
          h: Math.round(box.height * 10) / 10,
          visible,
          inert,
          clipped,
        });
      }
    }

    return {
      viewport_w: viewportW,
      viewport_h: viewportH,
      dpr_x100: Math.round(dpr * 100),
      captured_node_us: nowNodeUs(),
      nodes,
    };
  }

  async function syncClock(
    clockFn?: () => Promise<DiagClockReply>,
    probes = 5,
  ): Promise<FeClockSyncSummary> {
    const fn = clockFn ?? (hasTauriDiagHost() ? () => diagPortLive.clock() : undefined);
    if (!fn) {
      syncMode = "browser_local";
      offsetUs = 0;
      minRttUs = 0;
      sampleCount = 0;
      return { mode: syncMode, offset_us: offsetUs, min_rtt_us: minRttUs, sample_count: sampleCount };
    }

    let bestRtt = Number.POSITIVE_INFINITY;
    let bestOffset = offsetUs;
    let okSamples = 0;

    for (let i = 0; i < Math.max(1, probes); i++) {
      const t0 = nowMs();
      try {
        const reply = await fn();
        const t1 = nowMs();
        const rttUs = Math.max(0, Math.round((t1 - t0) * 1000));
        const midUs = ((t0 + t1) / 2) * 1000;
        const candidateOffset = Math.round(reply.node_us - midUs);
        okSamples += 1;
        if (rttUs < bestRtt) {
          bestRtt = rttUs;
          bestOffset = candidateOffset;
        }
      } catch {
        break;
      }
    }

    if (okSamples > 0) {
      syncMode = "tauri_min_rtt";
      offsetUs = bestOffset;
      minRttUs = Math.round(bestRtt);
      sampleCount = okSamples;
      record("diag_meta", "clock_sync", "sticky", offsetUs, minRttUs, okSamples, 0, 0);
    }

    return { mode: syncMode, offset_us: offsetUs, min_rtt_us: minRttUs, sample_count: sampleCount };
  }

  function startDomWatch(root?: ParentNode): () => void {
    if (typeof window === "undefined" || typeof requestAnimationFrame !== "function") {
      return () => {};
    }
    let scheduled = false;
    let rafId = 0;
    let disposed = false;

    const scheduleCheck = () => {
      if (disposed || scheduled) return;
      scheduled = true;
      rafId = requestAnimationFrame(() => {
        scheduled = false;
        if (!disposed) observeWatchedElements(root);
      });
    };

    observeWatchedElements(root);
    const interval = setInterval(scheduleCheck, 250);
    window.addEventListener("resize", scheduleCheck, { passive: true });

    let mutObserver: MutationObserver | undefined;
    if (typeof MutationObserver !== "undefined" && typeof document !== "undefined") {
      const targetNode = (root as Node | undefined) ?? document.body ?? document.documentElement;
      if (targetNode) {
        mutObserver = new MutationObserver(scheduleCheck);
        mutObserver.observe(targetNode, {
          childList: true,
          subtree: true,
          attributes: true,
          attributeFilter: ["data-fr", "inert", "style", "class", "data-mode", "data-offset", "data-receipt"],
        });
      }
    }

    return () => {
      disposed = true;
      clearInterval(interval);
      if (rafId) cancelAnimationFrame(rafId);
      window.removeEventListener("resize", scheduleCheck);
      mutObserver?.disconnect();
    };
  }

  function droppedCounts(): FeDroppedCounts {
    return {
      frame_strip: dropped[CATEGORY_INDEX.get("frame_strip") ?? 7],
      layout_rect: dropped[CATEGORY_INDEX.get("layout_rect") ?? 8],
      input_pointer: dropped[CATEGORY_INDEX.get("input_pointer") ?? 9],
      ui_action: dropped[CATEGORY_INDEX.get("ui_action") ?? 6],
      state_transition: dropped[CATEGORY_INDEX.get("state_transition") ?? 5],
      ipc_delay: dropped[CATEGORY_INDEX.get("ipc_delay") ?? 4],
      diag_meta: dropped[CATEGORY_INDEX.get("diag_meta") ?? 10],
    };
  }

  function snapshot(symptoms: readonly SymptomTag[] = [], root?: ParentNode): FeBundleInput {
    observeWatchedElements(root);
    const currentPerfUs = nowPerfUs();
    const cutoffPerfUs = Math.max(0, currentPerfUs - WINDOW_US);
    const mergedEvents = [
      ...sticky.readSince(cutoffPerfUs, offsetUs, "sticky"),
      ...stream.readSince(cutoffPerfUs, offsetUs, "stream"),
    ].sort((a, b) => a.node_us - b.node_us);

    return {
      clock_sync: {
        mode: syncMode,
        offset_us: offsetUs,
        min_rtt_us: minRttUs,
        sample_count: sampleCount,
      },
      events: mergedEvents,
      rects: rects.readSince(cutoffPerfUs, offsetUs),
      skeleton: captureDomSkeleton(root),
      symptoms: [...new Set(symptoms)],
      dropped: droppedCounts(),
    };
  }

  return {
    memoryBudget() {
      const streamBytes = stream.byteLength;
      const rectBytes = rects.byteLength;
      const stickyBytes = sticky.byteLength;
      return {
        streamBytes,
        rectBytes,
        streamPlusRectBytes: streamBytes + rectBytes,
        stickyBytes,
        totalBytes: streamBytes + rectBytes + stickyBytes,
      };
    },
    clockSyncState() {
      return {
        mode: syncMode,
        offset_us: offsetUs,
        min_rtt_us: minRttUs,
        sample_count: sampleCount,
      };
    },
    nowNodeUs,
    syncClock,
    record,
    recordStripFrame(wallMs, cursorMs, atMs, wallPx, scale = 0) {
      record("frame_strip", "strip_frame", "stream", wallMs, cursorMs, atMs, wallPx, Math.round(scale * 10));
    },
    recordAction(kind, code = 0, valueA = 0, valueB = 0) {
      record("ui_action", kind, "sticky", code, valueA, valueB, 0, 0);
    },
    recordTransition(kind, fromCode, toCode, detailCode = 0) {
      record("state_transition", kind, "sticky", fromCode, toCode, detailCode, 0, 0);
    },
    recordRectSample,
    observeWatchedElements,
    captureDomSkeleton,
    startDomWatch,
    snapshot,
    freezePendingMirrored(root) {
      if (pendingMirrored && nowMs() - pendingMirrored.capturedAtMs <= PENDING_MIRROR_TTL_MS) {
        return;
      }
      pendingMirrored = {
        capturedAtMs: nowMs(),
        snapshot: snapshot([], root),
      };
    },
    consumePendingMirrored() {
      if (!pendingMirrored) return null;
      const age = nowMs() - pendingMirrored.capturedAtMs;
      const item = pendingMirrored.snapshot;
      pendingMirrored = null;
      return age <= PENDING_MIRROR_TTL_MS ? item : null;
    },
    clearPendingMirrored() {
      pendingMirrored = null;
    },
    clear() {
      stream.clear();
      rects.clear();
      sticky.clear();
      dropped.fill(0);
      lastRects.clear();
      pendingMirrored = null;
    },
  };
}

function randomHex(byteCount: number): string {
  const bytes = new Uint8Array(byteCount);
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    crypto.getRandomValues(bytes);
  } else {
    for (let i = 0; i < bytes.length; i++) bytes[i] = Math.floor(Math.random() * 256);
  }
  return Array.from(bytes, b => b.toString(16).padStart(2, "0")).join("");
}

export function buildLocalRfbugBundle(
  fe: FeBundleInput,
  options: {
    launcher: LauncherKind;
    platform?: string;
    arch?: string;
    appVersion?: string;
    capturedDay?: string;
    capturedNodeUs?: number;
    rustEventsNdjson?: string;
    rustEventCount?: number;
    rustStickyCount?: number;
    rustStreamCount?: number;
    rustDroppedByCategory?: Record<string, number>;
    streamShedActive?: boolean;
  },
): RfbugLocalArchive {
  const day = options.capturedDay ?? new Date().toISOString().slice(0, 10);
  const bundleName = `rfbug-${day}-${randomHex(6)}.rfbug`;
  const rustNdjson = options.rustEventsNdjson ?? "";
  const feNdjson = fe.events.map(e => JSON.stringify(e)).join("\n") + (fe.events.length ? "\n" : "");
  const feRectsNdjson = fe.rects.map(r => JSON.stringify(r)).join("\n") + (fe.rects.length ? "\n" : "");
  const skeletonJson = JSON.stringify(fe.skeleton, null, 2);

  const dropped: Record<string, number> = { ...(options.rustDroppedByCategory ?? {}) };
  const feDropEntries: [string, number][] = [
    ["frame/strip", fe.dropped.frame_strip],
    ["layout/rect", fe.dropped.layout_rect],
    ["input/pointer", fe.dropped.input_pointer],
    ["ui/action", fe.dropped.ui_action],
    ["state/transition", fe.dropped.state_transition],
    ["ipc/delay", fe.dropped.ipc_delay],
    ["diag/meta", fe.dropped.diag_meta],
  ];
  for (const [k, v] of feDropEntries) {
    if (v > 0) dropped[k] = (dropped[k] ?? 0) + v;
  }

  const rustCount = options.rustEventCount ?? 0;
  const totalEvents = rustCount + fe.events.length + fe.rects.length;

  const consentJson = JSON.stringify(
    {
      tier: 2,
      local_only: true,
      release_granted: false,
      included_classes: ["C0"],
      excluded_classes: ["C1", "C2", "C3"],
      raw_logs_excluded: true,
      media_excluded: true,
      symptoms: fe.symptoms,
    },
    null,
    2,
  );

  const contentBytes =
    rustNdjson.length + feNdjson.length + feRectsNdjson.length + skeletonJson.length + consentJson.length;

  const manifestJson = JSON.stringify(
    {
      schema_version: 1,
      format: "retakeforge.rfbug.v1",
      app_version: options.appVersion ?? "0.1.0-alpha.13",
      launcher: options.launcher,
      platform: options.platform ?? "browser",
      arch: options.arch ?? "web",
      captured_day: day,
      captured_node_us: options.capturedNodeUs ?? fe.skeleton.captured_node_us,
      window_ms: 60000,
      clock_sync: fe.clock_sync,
      counts: {
        rust_events: rustCount,
        rust_sticky: options.rustStickyCount ?? 0,
        rust_stream: options.rustStreamCount ?? 0,
        fe_events: fe.events.length,
        fe_rects: fe.rects.length,
        skeleton_nodes: fe.skeleton.nodes.length,
        total_events: totalEvents,
      },
      bytes: {
        rust_ndjson: rustNdjson.length,
        fe_ndjson: feNdjson.length,
        fe_rects_ndjson: feRectsNdjson.length,
        skeleton_json: skeletonJson.length,
        consent_json: consentJson.length,
        total_bytes: contentBytes,
      },
      dropped_by_category: dropped,
      stream_shed_active: options.streamShedActive ?? false,
      hmac_domain_version: 1,
      personal_files: 0,
      video_frames: 0,
      audio_samples: 0,
      screenshots: 0,
      symptoms: fe.symptoms,
    },
    null,
    2,
  );

  const files: RfbugBundleFiles = {
    "manifest.json": manifestJson,
    "consent.json": consentJson,
    "timeline/rust.ndjson": rustNdjson,
    "timeline/fe.ndjson": feNdjson,
    "timeline/fe_rects.ndjson": feRectsNdjson,
    "dom/skeleton.json": skeletonJson,
  };

  return {
    format: "retakeforge.rfbug.v1",
    bundle_name: bundleName,
    files,
    total_events: totalEvents,
    total_bytes: contentBytes + manifestJson.length,
  };
}

export function persistBrowserBundle(archive: RfbugLocalArchive): void {
  try {
    if (typeof sessionStorage !== "undefined") {
      sessionStorage.setItem(LAST_BUNDLE_STORAGE_KEY, JSON.stringify(archive));
    }
  } catch {
    // Storage quota or private mode is optional.
  }
  if (typeof window !== "undefined") {
    (window as unknown as { __RF_LAST_BUNDLE__?: RfbugLocalArchive }).__RF_LAST_BUNDLE__ = archive;
  }
}

export function triggerBrowserBundleDownload(archive: RfbugLocalArchive): void {
  persistBrowserBundle(archive);
  if (typeof document === "undefined" || typeof URL === "undefined") return;
  const blob = new Blob([JSON.stringify(archive, null, 2)], { type: "application/json" });
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = `${archive.bundle_name}.json`;
  anchor.style.display = "none";
  document.body.appendChild(anchor);
  anchor.click();
  anchor.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
}

export const flightRecorder: FlightRecorder = createFlightRecorder();

export async function exportDiagnosticsBundle(
  fe: FeBundleInput,
  options: {
    launcher: LauncherKind;
    freezeId?: number;
    port?: DiagPort;
    isNativeHost?: boolean;
  },
): Promise<
  | { kind: "exported"; location: string; totalEvents: number; totalBytes: number; browserArchive?: RfbugLocalArchive }
  | { kind: "blocked"; reason: string }
  | { kind: "error"; message: string }
> {
  const port = options.port ?? diagPortLive;
  const native = options.isNativeHost ?? hasTauriDiagHost();

  // Fail closed on desktop: never fall back to browser download when native freeze is missing or rejected.
  if (native) {
    if (options.freezeId === undefined) {
      return { kind: "blocked", reason: "native_freeze_required" };
    }
    const reply = await port.exportBundle(options.freezeId, fe);
    if (reply.kind === "exported") {
      return {
        kind: "exported",
        location: reply.relative_path,
        totalEvents: reply.total_events,
        totalBytes: reply.total_bytes,
      };
    }
    if (reply.kind === "blocked") {
      return { kind: "blocked", reason: reply.reason };
    }
    return { kind: "error", message: `Export failed (${reply.code})` };
  }

  const archive = buildLocalRfbugBundle(fe, { launcher: options.launcher });
  triggerBrowserBundleDownload(archive);
  return {
    kind: "exported",
    location: `${archive.bundle_name}.json`,
    totalEvents: archive.total_events,
    totalBytes: archive.total_bytes,
    browserArchive: archive,
  };
}
