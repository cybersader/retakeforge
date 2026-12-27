import { obsServer, obsWaiting } from "../lib/obsAddress";
import { createSignal, onMount, onCleanup, Show } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { save } from "@tauri-apps/plugin-dialog";
import { StatusIndicator } from "./components/StatusIndicator";
import { BufferBar } from "./components/BufferBar";
import { ControlBar } from "./components/ControlBar";
import { GopTimeline, type GopSummary } from "./components/GopTimeline";
import { SegmentTimeline } from "./components/SegmentTimeline";
import { SettingsPanel } from "./components/SettingsPanel";
import type { AppSettings } from "./types";
import { useSession } from "./stores/sessionStore";
import { log } from "./logger";
import type { LayoutOrientation } from "./types";

export interface StreamStats {
  is_streaming: boolean;
  is_paused: boolean;
  buffer_duration_seconds: number;
  gop_count: number;
  streaming_duration_ms: number;
  bytes_received: number;
  video_frames: number;
  audio_frames: number;
  bitrate_kbps: number;
}

export interface Marker {
  id: number;
  timestamp_ms: number;
  label: string | null;
}

export interface EditStateInfo {
  excluded_ids: number[];
  excluded_count: number;
  undo_available: number;
  redo_available: number;
}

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
};

export default function App() {
  const { session, fetchSession } = useSession();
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
  // Range selection: start and end PTS IDs for range exclude/include
  const [rangeStart, setRangeStart] = createSignal<number | null>(null);
  const [rangeEnd, setRangeEnd] = createSignal<number | null>(null);

  // --- Actions ---

  async function rewind(seconds: number) {
    try {
      log.action("rewind", { seconds });
      const result = await invoke<RewindResult>("rewind", { seconds });
      log.info("rewind", "complete", { actual: result.actual_seconds, gops_removed: result.gops_removed, remaining: result.remaining_seconds });
      const msg = `Rewound ${result.actual_seconds.toFixed(1)}s (${result.gops_removed} segment${result.gops_removed !== 1 ? "s" : ""})`;
      setFeedback(result.warning || msg);

      setFlashing(true);
      setTimeout(() => setFlashing(false), 200);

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

  async function rewindToPosition() {
    const idx = selectedGopIndex();
    if (idx === null) return;

    try {
      log.action("rewind_to_position", { gopIndex: idx });
      const result = await invoke<RewindResult>("rewind_to_position", { gopIndex: idx });
      log.info("rewind_to_position", "complete", { actual: result.actual_seconds, gops_removed: result.gops_removed, remaining: result.remaining_seconds });
      const msg = `Rewound to segment ${idx + 1}: removed ${result.actual_seconds.toFixed(1)}s (${result.gops_removed} segments)`;
      setFeedback(msg);

      setFlashing(true);
      setTimeout(() => setFlashing(false), 200);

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
      log.info("rewind_to_marker", "complete", { actual: result.actual_seconds, gops_removed: result.gops_removed, remaining: result.remaining_seconds });
      const msg = `Rewound to marker: removed ${result.actual_seconds.toFixed(1)}s (${result.gops_removed} segments)`;
      setFeedback(msg);

      setFlashing(true);
      setTimeout(() => setFlashing(false), 200);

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
    try {
      log.action("add_marker");
      const marker = await invoke<Marker>("add_marker", { label: null });
      log.info("marker", "added", { id: marker.id, timestamp_ms: marker.timestamp_ms });
      setFeedback(`Marker set at ${(marker.timestamp_ms / 1000).toFixed(1)}s`);
      await fetchMarkers();
    } catch (e) {
      setFeedback(`Set marker failed: ${e}`);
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
        log.info("export", "success", { gops: result.gops_exported, path: result.output_path as unknown as string });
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
        setFeedback("Recording resumed — new segment created");
        setSelectedGopIndex(null);
        clearRange();
      } else {
        log.action("pause", { buffer_duration: stats().buffer_duration_seconds, gop_count: stats().gop_count });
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

  function clearRange() {
    setRangeStart(null);
    setRangeEnd(null);
  }

  function handleSegmentClick(ptsMs: number, shiftKey: boolean) {
    if (shiftKey && rangeStart() !== null) {
      // Shift+click sets range end
      setRangeEnd(ptsMs);
    } else {
      // Normal click sets range start and clears end
      setRangeStart(ptsMs);
      setRangeEnd(null);
    }
    // Also update the legacy selectedGopIndex for rewind-to-position
    const gops = gopList();
    const idx = gops.findIndex((g) => g.pts_ms === ptsMs);
    if (idx !== -1) {
      setSelectedGopIndex(idx);
    }
  }

  async function excludeRange() {
    const start = rangeStart();
    const end = rangeEnd();
    if (start === null) return;

    const effectiveStart = end !== null ? Math.min(start, end) : start;
    const effectiveEnd = end !== null ? Math.max(start, end) : start;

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

  async function includeRange() {
    const start = rangeStart();
    const end = rangeEnd();
    if (start === null) return;

    const effectiveStart = end !== null ? Math.min(start, end) : start;
    const effectiveEnd = end !== null ? Math.max(start, end) : start;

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

  // --- Lifecycle ---

  let pollInterval: ReturnType<typeof setInterval>;
  let unlistenHotkey: UnlistenFn | undefined;
  let unlistenMarker: UnlistenFn | undefined;
  let unlistenUndo: UnlistenFn | undefined;
  let unlistenRedo: UnlistenFn | undefined;

  onMount(async () => {
    log.info("app", "mounted");
    invoke("connect_obs", { host: "localhost", port: 4455, password: null }).catch((e) => log.error("obs", `connect failed: ${e}`));

    // Load persisted settings
    try {
      const s = await invoke<AppSettings>("get_settings");
      setAppSettings(s);
      log.info("settings", "loaded", { rewind: s.default_rewind_seconds, buffer: s.max_buffer_seconds });
    } catch (e) {
      log.error("settings", `load failed: ${e}`);
    }

    // Fetch initial session state
    await fetchSession();

    pollInterval = setInterval(async () => {
      await pollStats();
      await fetchSession();
    }, 500);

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

  // --- Derived state ---

  const hasRangeSelection = () => rangeStart() !== null;

  const rangeHasExcluded = () => {
    const start = rangeStart();
    const end = rangeEnd();
    if (start === null) return false;
    const effectiveStart = end !== null ? Math.min(start, end) : start;
    const effectiveEnd = end !== null ? Math.max(start, end) : start;
    return gopList().some(
      (g) => g.pts_ms >= effectiveStart && g.pts_ms <= effectiveEnd && g.is_excluded
    );
  };

  const rangeHasIncluded = () => {
    const start = rangeStart();
    const end = rangeEnd();
    if (start === null) return false;
    const effectiveStart = end !== null ? Math.min(start, end) : start;
    const effectiveEnd = end !== null ? Math.max(start, end) : start;
    return gopList().some(
      (g) => g.pts_ms >= effectiveStart && g.pts_ms <= effectiveEnd && !g.is_excluded
    );
  };

  // --- Render ---

  return (
    <div class="flex flex-col h-screen bg-surface text-text-primary font-sans antialiased select-none">
      <StatusIndicator stats={stats()} />

      <main class="flex-1 flex flex-col gap-2 bg-surface-inset border-y border-border overflow-hidden">
        <BufferBar
          stats={stats()}
          maxSeconds={appSettings().max_buffer_seconds}
          flashing={flashing()}
        />

        {/* Segment/Take Timeline — always visible when segments exist */}
        <Show when={session.segments.length > 0}>
          <div class="flex-1 overflow-auto">
            <SegmentTimeline
              orientation={(appSettings().layout_orientation || "HV") as LayoutOrientation}
            />
          </div>
        </Show>

        {/* Empty state — shown when no segments and not streaming */}
        <Show when={session.segments.length === 0}>
          <div class="flex-1 flex items-center justify-center">
            <div class="text-center max-w-md px-6">
              <div class="text-4xl mb-4 opacity-30">🎬</div>
              <h2 class="text-lg font-semibold text-text-primary mb-2">
                {stats().is_streaming ? "Recording..." : "Ready to record"}
              </h2>
              <p class="text-sm text-text-secondary mb-4">
                {stats().is_streaming
                  ? "Stream connected! Segments will appear here as you record."
                  : obsServer(stats()) ? `Point OBS to ${obsServer(stats())} and start streaming.` : obsWaiting(stats())}
              </p>
              <Show when={!stats().is_streaming}>
                <div class="space-y-2 text-xs text-text-secondary">
                  <div class="flex items-center justify-center gap-2">
                    <kbd class="px-1.5 py-0.5 bg-surface rounded border border-border font-mono">Ctrl+Shift+R</kbd>
                    <span>Rewind</span>
                  </div>
                  <div class="flex items-center justify-center gap-2">
                    <kbd class="px-1.5 py-0.5 bg-surface rounded border border-border font-mono">Ctrl+Shift+M</kbd>
                    <span>Set marker</span>
                  </div>
                </div>
              </Show>
            </div>
          </div>
        </Show>

        {/* Legacy GOP Timeline — shown when paused with buffer data */}
        <Show when={stats().is_paused && gopList().length > 0}>
          <GopTimeline
            gops={gopList()}
            markers={markers()}
            selectedIndex={selectedGopIndex()}
            rangeStart={rangeStart()}
            rangeEnd={rangeEnd()}
            onSegmentClick={handleSegmentClick}
            onConfirmRewind={rewindToPosition}
            onExclude={excludeRange}
            onInclude={includeRange}
            hasRangeSelection={hasRangeSelection()}
            rangeHasExcluded={rangeHasExcluded()}
            rangeHasIncluded={rangeHasIncluded()}
          />
        </Show>
      </main>

      <ControlBar
        stats={stats()}
        feedback={feedback()}
        exporting={exporting()}
        markers={markers()}
        editState={editState()}
        onRewind={rewind}
        onExport={exportRecording}
        onClear={clearBuffer}
        onTogglePause={togglePause}
        onAddMarker={addMarker}
        onRewindToMarker={rewindToMarker}
        onUndo={undoEdit}
        onRedo={redoEdit}
        onOpenSettings={() => setShowSettings(true)}
      />

      <Show when={showSettings()}>
        <SettingsPanel
          settings={appSettings()}
          onClose={() => setShowSettings(false)}
          onSave={(s) => {
            setAppSettings(s);
            setShowSettings(false);
            setFeedback("Settings saved");
          }}
        />
      </Show>
    </div>
  );
}
