import { createSignal, onCleanup, onMount } from "solid-js";
import { hasTauri } from "./globalKeymap";
import { log } from "../logger";
import type { LeftOut } from "./leftOut";
import { createPollFailureTracker, sanitizeLogError } from "./failureMessages";
import type { RecordingStop } from "./recordingState";

/**
 * Live stream stats for the forge UI. The new UI's data layer is the ProjectStore
 * (project metadata); the live capture pipeline (RTMP → ring buffer → fMP4) reports
 * through the old `get_stream_stats` IPC, which the forge UI didn't poll. This hook
 * polls it so the Viewport can show real video + the transport/stats can go live.
 *
 * No-ops in the demo/browser build (no Tauri) — stats stay idle, so the viewport
 * shows its placeholder instead of a blank canvas.
 */
export interface StreamStats {
  gop_count: number;
  /** Process-lifetime high-water of published GOP identity plus one. Never use stream
   *  reconnect or clear as an implied reset; gop_count is only the rolling-window size. */
  gops_completed: number;
  /** Clear-buffer generation for lifecycle resets; optional with older backends. */
  ingest_generation?: number;
  /** Sticky fail-closed capture integrity state; optional with older backends. */
  recording_integrity_error?: boolean;
  /** Why the last recording ended, until the person goes on. */
  recording_stop?: RecordingStop | null;
  /** Whether groups go into Takes at this moment. REC follows this alone; older backends omit it. */
  recording_armed?: boolean;
  /** What the last Rewind of this recording left out. */
  left_out?: LeftOut | null;
  /** Seconds of footage that still fit on the disk; only while recording. */
  recording_space_left_s?: number | null;
  /** Takes of the open project whose footage is not on the disk as a whole. */
  takes_missing_footage?: number;
  /** The project file on disk is older than what the page shows. */
  autosave_failed?: boolean;
  /** Goes up with every new stream. Group numbers only go on, so they cannot show it. */
  stream_session?: number;
  /** Immutable sequence bounds currently stored in the live ring. */
  oldestRingSeq?: number;
  newestRingSeq?: number;
  is_streaming: boolean;
  is_paused: boolean;
  bitrate_kbps: number;
  streaming_duration_ms: number;
  /** Wall-clock epoch (ms) of the last successful project autosave; 0 if never saved. */
  last_autosave_epoch_ms?: number;
  /** Milliseconds spent draining pre-pause groups after Pause was pressed (0 once done). */
  pause_finishing_ms?: number;
  // Per-stage pipeline timings measured by the backend.
  /** Duration of the last completed GOP (us) — the GOP-granularity floor (~keyframe interval). */
  last_gop_assembly_us?: number;
  /** Last ring-buffer push duration (us). */
  last_buffer_push_us?: number;
  /** Last fMP4 mux duration (us). */
  last_mux_us?: number;
  /** Wall-clock epoch (us) when the newest GOP arrived — lag = now − this. */
  last_gop_arrival_epoch_us?: number;
  /** P0 fMP4 segment-cache counters since launch (hits climb on seek-back / take-revisit;
   *  mux time freezes on hits). Optional: older backends omit them. */
  fmp4_cache_hits?: number;
  fmp4_cache_misses?: number;
  /** True when the RTMP server could not bind any port in its fallback range, driving a UI warning. */
  rtmp_bind_failed?: boolean;
  /** Actual port bound by the RTMP server (1935 by default, higher on fallback). Missing or 0 until it is bound. */
  rtmp_port?: number;
}

const IDLE: StreamStats = {
  gop_count: 0,
  gops_completed: 0,
  ingest_generation: 0,
  recording_integrity_error: false,
  is_streaming: false,
  is_paused: false,
  bitrate_kbps: 0,
  streaming_duration_ms: 0,
  last_autosave_epoch_ms: 0,
  last_gop_assembly_us: 0,
  last_buffer_push_us: 0,
  last_mux_us: 0,
  last_gop_arrival_epoch_us: 0,
};

/** `?data=sim` (or VITE_DATA=sim): drive synthetic stream stats so the viewport timer +
 *  transport REC indicator + "Receiving video" come alive in the headless harness. */
const SIM =
  (import.meta.env.VITE_DATA as string | undefined) === "sim" ||
  (typeof location !== "undefined" && new URLSearchParams(location.search).get("data") === "sim");

declare global {
  interface Window {
    /** Browser tests only, together with `data=sim`: replaces single values from the next second on. */
    __RF_SIM_STATS__?: Partial<StreamStats>;
  }
}

export interface SharedPollerHost {
  fetchStats: () => Promise<StreamStats>;
  setInterval: (fn: () => void, ms: number) => ReturnType<typeof setInterval>;
  clearInterval: (id: ReturnType<typeof setInterval>) => void;
  now?: () => number;
  onTransition?: (next: StreamStats) => void;
  onFailure?: (reason: string) => void;
  onRecovered?: (repeats: number) => void;
}

/** An answer that takes longer than this is given up, because one lost answer must not stop the page for good. */
export const LOST_ANSWER_MS = 5_000;

export function createSharedStreamStatsPoller(host: SharedPollerHost) {
  const [stats, setStats] = createSignal<StreamStats>(IDLE);
  const pollFailures = createPollFailureTracker();
  const subscribers = new Map<number, number>();
  let nextId = 1;
  let timer: ReturnType<typeof setInterval> | undefined;
  let activeIntervalMs: number | undefined;
  let inflight = 0;
  let asked = 0;
  let askedAt = 0;
  const now = host.now ?? (() => performance.now());

  const poll = async () => {
    if (subscribers.size === 0 || (inflight && now() - askedAt < LOST_ANSWER_MS)) return;
    const mine = ++asked;
    inflight = mine;
    askedAt = now();
    try {
      const next = await host.fetchStats();
      if (mine !== asked) return; // A newer question has been asked since.
      pollFailures.recordSuccess((_key, repeats) => {
        host.onRecovered?.(repeats);
      });
      const prev = stats();
      if (prev.is_streaming !== next.is_streaming || prev.is_paused !== next.is_paused) {
        host.onTransition?.(next);
      }
      setStats(next);
    } catch (error) {
      if (mine !== asked) return;
      const reason = sanitizeLogError(error);
      pollFailures.recordFailure(reason, () => {
        host.onFailure?.(reason);
      });
    } finally {
      if (inflight === mine) inflight = 0;
    }
  };

  const syncTimer = () => {
    if (subscribers.size === 0) {
      if (timer !== undefined) {
        host.clearInterval(timer);
        timer = undefined;
      }
      activeIntervalMs = undefined;
      return;
    }
    const desired = Math.min(...subscribers.values());
    if (timer === undefined || activeIntervalMs !== desired) {
      if (timer !== undefined) host.clearInterval(timer);
      activeIntervalMs = desired;
      timer = host.setInterval(() => void poll(), desired);
    }
  };

  const subscribe = (intervalMs: number): (() => void) => {
    const id = nextId++;
    const wasEmpty = subscribers.size === 0;
    subscribers.set(id, Math.max(50, intervalMs));
    syncTimer();
    if (wasEmpty) void poll();
    return () => {
      subscribers.delete(id);
      syncTimer();
    };
  };

  return { stats, subscribe };
}

let tauriInvokePromise: Promise<(cmd: string) => Promise<StreamStats>> | undefined;
function loadTauriStatsFetcher(): Promise<StreamStats> {
  tauriInvokePromise ??= import("@tauri-apps/api/core").then(
    ({ invoke }) => (cmd: string) => invoke<StreamStats>(cmd),
  );
  return tauriInvokePromise.then((invoke) => invoke("get_stream_stats"));
}

let sharedTauriPoller: ReturnType<typeof createSharedStreamStatsPoller> | undefined;
function getSharedTauriPoller() {
  sharedTauriPoller ??= createSharedStreamStatsPoller({
    fetchStats: loadTauriStatsFetcher,
    setInterval: (fn, ms) => setInterval(fn, ms),
    clearInterval: (id) => clearInterval(id),
    onTransition: (next) =>
      log.info("stream", `streaming=${next.is_streaming} paused=${next.is_paused} gops=${next.gop_count}`),
    onFailure: (reason) =>
      log.warn("stream", "Stream status poll failed", {
        command: "get_stream_stats",
        error: reason,
      }),
    onRecovered: (repeats) =>
      log.info("stream", "Stream status poll recovered", {
        command: "get_stream_stats",
        repeats,
      }),
  });
  return sharedTauriPoller;
}

export function useStreamStats(intervalMs = 300): () => StreamStats {
  if (SIM) {
    const [stats, setStats] = createSignal<StreamStats>({ ...IDLE, rtmp_port: 1935 });
    // Synthetic "live" stats that climb every second — mirrors the simSource take growth so the
    // viewport/transport "live" chrome is testable without Tauri (no real GOPs, so the viewport
    // canvas stays black — only the overlay/indicators are exercised).
    let ms = 0;
    let gops = 0;
    onMount(() => {
      const t = setInterval(() => {
        ms += 1000;
        gops += 1;
        setStats({
          gop_count: Math.min(gops, 30),
          gops_completed: gops,
          ingest_generation: 0,
          recording_integrity_error: false,
          is_streaming: true,
          is_paused: false,
          bitrate_kbps: 8000,
          streaming_duration_ms: ms,
          last_autosave_epoch_ms: Date.now(), // sim "saves" every tick (mirrors per-GOP autosave)
          // plausible pipeline timings so the diagnostics line is testable headless
          last_gop_assembly_us: 1_000_000,
          last_buffer_push_us: 250,
          last_mux_us: 3_200,
          last_gop_arrival_epoch_us: Date.now() * 1000,
          rtmp_port: 1935,
          ...window.__RF_SIM_STATS__,
        });
      }, 1000);
      onCleanup(() => clearInterval(t));
    });
    return stats;
  }

  if (!hasTauri()) {
    const [stats] = createSignal<StreamStats>(IDLE);
    return stats;
  }

  const poller = getSharedTauriPoller();
  let unsubscribe: (() => void) | undefined;
  onMount(() => {
    unsubscribe = poller.subscribe(intervalMs);
  });
  onCleanup(() => {
    unsubscribe?.();
    unsubscribe = undefined;
  });
  return poller.stats;
}
