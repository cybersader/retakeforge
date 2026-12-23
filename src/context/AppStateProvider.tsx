/**
 * AppStateProvider — Centralized app state + actions as a SolidJS context.
 *
 * Migrated from the legacy App.tsx. All signals, polling, hotkey listeners,
 * and action handlers live here so any module can access them via useAppState().
 */

import {
  createContext,
  createSignal,
  useContext,
  onMount,
  onCleanup,
  type ParentComponent,
} from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { save } from "@tauri-apps/plugin-dialog";
import { useSession } from "../stores/sessionStore";
import { log } from "../logger";
import type {
  StreamStats,
  Marker,
  EditStateInfo,
  AppSettings,
  GopSummary,
  ExecuteMarkerResult,
} from "../types";

// --- Internal result types (match Rust backend) ---

interface EditResult {
  excluded_count: number;
  undo_available: number;
  redo_available: number;
}

interface RewindResult {
  requested_seconds: number;
  actual_seconds: number;
  gops_removed: number;
  remaining_seconds: number;
  warning: string | null;
}

interface ExportResult {
  warning?: string;
  success: boolean;
  output_path: string | null;
  error: string | null;
  gops_exported: number;
}

// --- Defaults ---

const DEFAULT_STATS: StreamStats = {
  is_streaming: false,
  is_paused: false,
  buffer_duration_seconds: 0,
  gop_count: 0,
  streaming_duration_ms: 0,
  bytes_received: 0,
  video_frames: 0,
  audio_frames: 0,
  bitrate_kbps: 0,
  last_gop_assembly_us: 0,
  last_buffer_push_us: 0,
  last_mux_us: 0,
  last_gop_arrival_epoch_us: 0,
  gops_completed: 0,
};

const DEFAULT_EDIT_STATE: EditStateInfo = {
  excluded_ids: [],
  excluded_count: 0,
  undo_available: 0,
  redo_available: 0,
};

const DEFAULT_SETTINGS: AppSettings = {
  default_rewind_seconds: 10,
  media_backend: "ffmpeg-cli",
  max_buffer_seconds: 30,
  show_thumbnails: true,
  hotkey_rewind: "Ctrl+Shift+R",
  hotkey_marker: "Ctrl+Shift+M",
  auto_save_interval_seconds: 60,
  onboarding_complete: false,
  layout_orientation: "HV",
  dismissed_tips: [],
  obs_host: "localhost",
  obs_port: 4455,
  obs_password: "",
  obs_auto_connect: true,
  pause_creates_segment: false,
  start_recording_new_segment: false,
  rewind_mode: "non-destructive",
  marker_types: [],
  obs_automation: {
    lastTopologyFingerprint: null,
    monitorFollowBindings: [],
  },
};

// --- Context type ---

export interface AppStateContextType {
  // State accessors (signals)
  stats: () => StreamStats;
  feedback: () => string;
  flashing: () => boolean;
  exporting: () => boolean;
  gopList: () => GopSummary[];
  selectedGopIndex: () => number | null;
  markers: () => Marker[];
  editState: () => EditStateInfo;
  appSettings: () => AppSettings;
  showSettings: () => boolean;
  setShowSettings: (v: boolean) => void;
  showExportModal: () => boolean;
  setShowExportModal: (v: boolean) => void;
  rangeStart: () => number | null;
  rangeEnd: () => number | null;

  // Derived state
  hasRangeSelection: () => boolean;
  rangeHasExcluded: () => boolean;
  rangeHasIncluded: () => boolean;

  // Actions
  rewind: (seconds: number) => Promise<void>;
  rewindToPosition: (gopIndex?: number) => Promise<void>;
  rewindToMarker: (markerId: number) => Promise<void>;
  addMarker: () => Promise<void>;
  executeMarker: (markerTypeId: string) => Promise<void>;
  exportRecording: () => Promise<void>;
  clearBuffer: () => Promise<void>;
  togglePause: () => Promise<void>;
  excludeRange: (startId?: number, endId?: number) => Promise<void>;
  includeRange: (startId?: number, endId?: number) => Promise<void>;
  undoEdit: () => Promise<void>;
  redoEdit: () => Promise<void>;
  handleSegmentClick: (ptsMs: number, shiftKey: boolean) => void;
  setFeedback: (msg: string) => void;

  // Session (re-exported from store for convenience)
  session: ReturnType<typeof useSession>["session"];
  fetchSession: () => Promise<void>;
  createSegment: (label?: string) => Promise<ReturnType<typeof useSession>["session"]["segments"][0] | null>;
  retryTake: (segmentId: number) => Promise<unknown>;
  renameSegment: (segmentId: number, label: string) => Promise<void>;
}

const AppStateContext = createContext<AppStateContextType>();

export function useAppState(): AppStateContextType {
  const ctx = useContext(AppStateContext);
  if (!ctx) {
    throw new Error("useAppState must be used within an AppStateProvider");
  }
  return ctx;
}

export const AppStateProvider: ParentComponent = (props) => {
  const {
    session,
    fetchSession,
    createSegment: sessionCreateSegment,
    retryTake: sessionRetryTake,
    renameSegment: sessionRenameSegment,
  } = useSession();

  // --- Signals ---
  const [stats, setStats] = createSignal<StreamStats>(DEFAULT_STATS);
  const [feedback, setFeedback] = createSignal("");
  const [flashing, setFlashing] = createSignal(false);
  const [exporting, setExporting] = createSignal(false);
  const [gopList, setGopList] = createSignal<GopSummary[]>([]);
  const [selectedGopIndex, setSelectedGopIndex] = createSignal<number | null>(null);
  const [markers, setMarkers] = createSignal<Marker[]>([]);
  const [editState, setEditState] = createSignal<EditStateInfo>(DEFAULT_EDIT_STATE);
  const [appSettings, setAppSettings] = createSignal<AppSettings>(DEFAULT_SETTINGS);
  const [showSettings, setShowSettings] = createSignal(false);
  const [showExportModal, setShowExportModal] = createSignal(false);
  const [rangeStart, setRangeStart] = createSignal<number | null>(null);
  const [rangeEnd, setRangeEnd] = createSignal<number | null>(null);

  // --- Data fetching ---

  async function fetchGopList() {
    try {
      const gops = await invoke<GopSummary[]>("get_gop_list");
      log.debug("gop_list", `fetched ${gops.length} GOPs`);
      setGopList(gops);
    } catch (e) {
      log.error("gop_list", `fetch failed: ${e}`);
    }
  }

  async function fetchMarkers() {
    try {
      const m = await invoke<Marker[]>("get_markers");
      setMarkers(m);
    } catch (e) {
      log.error("markers", `fetch failed: ${e}`);
    }
  }

  async function fetchEditState() {
    try {
      const es = await invoke<EditStateInfo>("get_edit_state");
      setEditState(es);
    } catch (e) {
      log.error("edit_state", `fetch failed: ${e}`);
    }
  }

  async function pollStats() {
    try {
      const s = await invoke<StreamStats>("get_stream_stats");
      log.poll(s as unknown as Record<string, unknown>);
      setStats(s);
    } catch (e) {
      log.error("poll", `failed: ${e}`);
    }
  }

  // --- Helpers ---

  function clearRange() {
    setRangeStart(null);
    setRangeEnd(null);
  }

  function flashFeedback() {
    setFlashing(true);
    setTimeout(() => setFlashing(false), 2000);
  }

  // --- Actions ---

  async function rewind(seconds: number) {
    try {
      log.action("rewind", { seconds });
      const result = await invoke<RewindResult>("rewind", { seconds });
      log.info("rewind", "complete", {
        actual: result.actual_seconds,
        gops_removed: result.gops_removed,
        remaining: result.remaining_seconds,
      });
      const msg = `Rewound ${result.actual_seconds.toFixed(1)}s (${result.gops_removed} segment${result.gops_removed !== 1 ? "s" : ""})`;
      setFeedback(result.warning || msg);

      flashFeedback();
      setSelectedGopIndex(null);
      clearRange();
      await pollStats();
      await fetchGopList();
      await fetchMarkers();
      await fetchEditState();
      await fetchSession();
    } catch (e) {
      setFeedback(`Rewind failed: ${e}`);
    }
  }

  async function rewindToPosition(gopIndex?: number) {
    const idx = gopIndex ?? selectedGopIndex();
    if (idx === null || idx === undefined) return;

    try {
      log.action("rewind_to_position", { gopIndex: idx });
      const result = await invoke<RewindResult>("rewind_to_position", { gopIndex: idx });
      log.info("rewind_to_position", "complete", {
        actual: result.actual_seconds,
        gops_removed: result.gops_removed,
        remaining: result.remaining_seconds,
      });
      const msg = `Rewound to segment ${idx + 1}: removed ${result.actual_seconds.toFixed(1)}s (${result.gops_removed} segments)`;
      setFeedback(msg);

      flashFeedback();
      setSelectedGopIndex(null);
      clearRange();
      await pollStats();
      await fetchGopList();
      await fetchMarkers();
      await fetchEditState();
    } catch (e) {
      setFeedback(`Rewind to position failed: ${e}`);
    }
  }

  async function rewindToMarker(markerId: number) {
    try {
      log.action("rewind_to_marker", { markerId });
      const result = await invoke<RewindResult>("rewind_to_marker", { markerId });
      log.info("rewind_to_marker", "complete", {
        actual: result.actual_seconds,
        gops_removed: result.gops_removed,
        remaining: result.remaining_seconds,
      });
      const msg = `Rewound to marker: removed ${result.actual_seconds.toFixed(1)}s (${result.gops_removed} segments)`;
      setFeedback(msg);

      flashFeedback();
      setSelectedGopIndex(null);
      clearRange();
      await pollStats();
      await fetchGopList();
      await fetchMarkers();
      await fetchEditState();
    } catch (e) {
      setFeedback(`Rewind to marker failed: ${e}`);
    }
  }

  async function addMarker() {
    await executeMarker("bookmark");
  }

  async function executeMarker(markerTypeId: string) {
    try {
      log.action("execute_marker", { markerTypeId });
      const result = await invoke<ExecuteMarkerResult>("execute_marker", { markerTypeId });
      const effectMsg = result.side_effects.length > 0
        ? ` (${result.side_effects.join(", ")})`
        : "";
      setFeedback(`${markerTypeId} at ${(result.marker.timestamp_ms / 1000).toFixed(1)}s${effectMsg}`);
      await fetchMarkers();
      await fetchSession();
    } catch (e) {
      setFeedback(`Marker failed: ${e}`);
    }
  }

  async function exportRecording() {
    try {
      log.action("export");
      setFeedback("Choosing save location...");
      const filePath = await save({
        defaultPath: `retake-${Date.now()}.mp4`,
        filters: [{ name: "Video", extensions: ["mp4", "mkv"] }],
      });
      if (!filePath) {
        setFeedback("Export cancelled");
        return;
      }

      setFeedback("Exporting...");
      setExporting(true);

      const result = await invoke<ExportResult>("export_recording", { outputPath: filePath });
      if (result.success) {
        log.info("export", "success", {
          gops: result.gops_exported,
          path: result.output_path as unknown as string,
        });
        setFeedback(`Exported ${result.gops_exported} segments to ${result.output_path}${result.warning ? `. ${result.warning}` : ""}`);
      } else {
        log.error("export", "failed", { error: result.error as unknown as string });
        setFeedback(`Export failed: ${result.error}`);
      }
    } catch (e) {
      setFeedback(`Export error: ${e}`);
    } finally {
      setExporting(false);
    }
  }

  async function clearBuffer() {
    try {
      log.action("clear_buffer");
      await invoke("clear_buffer");
      log.info("buffer", "cleared");
      setFeedback("Buffer cleared");
      setGopList([]);
      setSelectedGopIndex(null);
      setMarkers([]);
      setEditState(DEFAULT_EDIT_STATE);
      clearRange();
      await fetchSession();
    } catch (e) {
      setFeedback(`Clear failed: ${e}`);
    }
  }

  async function togglePause() {
    try {
      if (stats().is_paused) {
        log.action("resume");
        await invoke("resume_buffer");
        const msg = appSettings().pause_creates_segment
          ? "Recording resumed — new segment created"
          : "Recording resumed — continuing current segment";
        setFeedback(msg);
        setSelectedGopIndex(null);
        clearRange();
      } else {
        log.action("pause", {
          buffer_duration: stats().buffer_duration_seconds,
          gop_count: stats().gop_count,
        });
        await invoke("pause_buffer");
        setFeedback("Buffer paused — OBS still streaming");
        await fetchGopList();
        await fetchMarkers();
        await fetchEditState();
      }
      await pollStats();
      await fetchSession();
    } catch (e) {
      log.error("pause", `toggle failed: ${e}`);
      setFeedback(`Pause toggle failed: ${e}`);
    }
  }

  // --- Edit operations ---

  function handleSegmentClick(ptsMs: number, shiftKey: boolean) {
    if (shiftKey && rangeStart() !== null) {
      setRangeEnd(ptsMs);
    } else {
      setRangeStart(ptsMs);
      setRangeEnd(null);
    }
    const gops = gopList();
    const idx = gops.findIndex((g) => g.pts_ms === ptsMs);
    if (idx !== -1) {
      setSelectedGopIndex(idx);
    }
  }

  async function excludeRange(startId?: number, endId?: number) {
    const start = startId ?? rangeStart();
    const end = endId ?? rangeEnd();
    if (start === null || start === undefined) return;

    const effectiveStart = end !== null && end !== undefined ? Math.min(start, end) : start;
    const effectiveEnd = end !== null && end !== undefined ? Math.max(start, end) : start;

    try {
      log.action("exclude_range", { start: effectiveStart, end: effectiveEnd });
      const result = await invoke<EditResult>("exclude_range", {
        startGopId: effectiveStart,
        endGopId: effectiveEnd,
      });
      setFeedback(`Excluded segments (${result.excluded_count} total excluded)`);
      clearRange();
      setSelectedGopIndex(null);
      await fetchGopList();
      await fetchEditState();
    } catch (e) {
      setFeedback(`Exclude failed: ${e}`);
    }
  }

  async function includeRange(startId?: number, endId?: number) {
    const start = startId ?? rangeStart();
    const end = endId ?? rangeEnd();
    if (start === null || start === undefined) return;

    const effectiveStart = end !== null && end !== undefined ? Math.min(start, end) : start;
    const effectiveEnd = end !== null && end !== undefined ? Math.max(start, end) : start;

    try {
      log.action("include_range", { start: effectiveStart, end: effectiveEnd });
      const result = await invoke<EditResult>("include_range", {
        startGopId: effectiveStart,
        endGopId: effectiveEnd,
      });
      setFeedback(`Re-included segments (${result.excluded_count} total excluded)`);
      clearRange();
      setSelectedGopIndex(null);
      await fetchGopList();
      await fetchEditState();
    } catch (e) {
      setFeedback(`Include failed: ${e}`);
    }
  }

  async function undoEdit() {
    try {
      log.action("undo");
      const result = await invoke<EditResult>("undo_edit");
      setFeedback(`Undo (${result.excluded_count} excluded)`);
      await fetchGopList();
      await fetchEditState();
    } catch (e) {
      setFeedback(`${e}`);
    }
  }

  async function redoEdit() {
    try {
      log.action("redo");
      const result = await invoke<EditResult>("redo_edit");
      setFeedback(`Redo (${result.excluded_count} excluded)`);
      await fetchGopList();
      await fetchEditState();
    } catch (e) {
      setFeedback(`${e}`);
    }
  }

  // --- Derived state ---

  const hasRangeSelection = () => rangeStart() !== null;

  const rangeHasExcluded = () => {
    const start = rangeStart();
    const end = rangeEnd();
    if (start === null) return false;
    const effectiveStart = end !== null ? Math.min(start, end) : start;
    const effectiveEnd = end !== null ? Math.max(start, end) : start;
    return gopList().some(
      (g) => g.pts_ms >= effectiveStart && g.pts_ms <= effectiveEnd && g.is_excluded,
    );
  };

  const rangeHasIncluded = () => {
    const start = rangeStart();
    const end = rangeEnd();
    if (start === null) return false;
    const effectiveStart = end !== null ? Math.min(start, end) : start;
    const effectiveEnd = end !== null ? Math.max(start, end) : start;
    return gopList().some(
      (g) => g.pts_ms >= effectiveStart && g.pts_ms <= effectiveEnd && !g.is_excluded,
    );
  };

  // --- Session wrappers ---

  async function createSegment(label?: string) {
    return sessionCreateSegment(label);
  }

  async function retryTake(segmentId: number) {
    return sessionRetryTake(segmentId);
  }

  async function renameSegment(segmentId: number, label: string) {
    return sessionRenameSegment(segmentId, label);
  }

  // --- Lifecycle ---

  let pollInterval: ReturnType<typeof setInterval>;
  let unlistenHotkey: UnlistenFn | undefined;
  let unlistenMarker: UnlistenFn | undefined;
  let unlistenUndo: UnlistenFn | undefined;
  let unlistenRedo: UnlistenFn | undefined;

  onMount(async () => {
    log.info("app", "AppStateProvider mounted");

    // Load persisted settings first (OBS connection needs the password)
    try {
      const s = await invoke<AppSettings>("get_settings");
      setAppSettings(s);
      log.info("settings", "loaded", {
        rewind: s.default_rewind_seconds,
        buffer: s.max_buffer_seconds,
      });

      // Connect to OBS using saved settings
      if (s.obs_auto_connect !== false) {
        const pw = s.obs_password || null;
        invoke("connect_obs", {
          host: s.obs_host || "localhost",
          port: s.obs_port || 4455,
          password: pw,
        }).catch((e) => log.error("obs", `connect failed: ${e}`));
      }
    } catch (e) {
      log.error("settings", `load failed: ${e}`);
      // Fallback: try connecting without password
      invoke("connect_obs", { host: "localhost", port: 4455, password: null }).catch(() => {});
    }

    // Fetch initial session state
    await fetchSession();

    // 500ms poll loop
    pollInterval = setInterval(async () => {
      await pollStats();
      await fetchSession();
    }, 500);

    // Global hotkey listeners (emitted by Tauri global-shortcut plugin)
    unlistenHotkey = await listen("global-rewind", async () => {
      if (stats().gop_count > 0) {
        await rewind(appSettings().default_rewind_seconds);
      } else {
        setFeedback("No data to rewind");
      }
    });

    unlistenMarker = await listen("global-marker", async () => {
      await addMarker();
    });

    unlistenUndo = await listen("global-undo", async () => {
      await undoEdit();
    });

    unlistenRedo = await listen("global-redo", async () => {
      await redoEdit();
    });
  });

  onCleanup(() => {
    clearInterval(pollInterval);
    unlistenHotkey?.();
    unlistenMarker?.();
    unlistenUndo?.();
    unlistenRedo?.();
  });

  // --- Context value ---

  const value: AppStateContextType = {
    stats,
    feedback,
    flashing,
    exporting,
    gopList,
    selectedGopIndex,
    markers,
    editState,
    appSettings,
    showSettings,
    setShowSettings,
    showExportModal,
    setShowExportModal,
    rangeStart,
    rangeEnd,
    hasRangeSelection,
    rangeHasExcluded,
    rangeHasIncluded,
    rewind,
    rewindToPosition,
    rewindToMarker,
    addMarker,
    executeMarker,
    exportRecording,
    clearBuffer,
    togglePause,
    excludeRange,
    includeRange,
    undoEdit,
    redoEdit,
    handleSegmentClick,
    setFeedback,
    session,
    fetchSession,
    createSegment,
    retryTake,
    renameSegment,
  };

  return (
    <AppStateContext.Provider value={value}>
      {props.children}
    </AppStateContext.Provider>
  );
};
