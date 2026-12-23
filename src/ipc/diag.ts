export type DiagLane = "sticky" | "stream";

export type DiagCategory =
  | "rs_gop"
  | "rs_delay"
  | "rs_save"
  | "rs_display"
  | "ipc_delay"
  | "state_transition"
  | "ui_action"
  | "frame_strip"
  | "layout_rect"
  | "input_pointer"
  | "diag_meta";

export type LauncherKind = "studio" | "replay" | "browser_sandbox";

export type SymptomTag =
  | "dock_shift"
  | "ruler_jolt"
  | "playback_stutter"
  | "save_failed"
  | "camera_lost"
  | "other";

export const SYMPTOM_CHIPS: readonly { id: SymptomTag; label: string }[] = [
  { id: "dock_shift", label: "Dock shifted" },
  { id: "ruler_jolt", label: "Ruler jolted" },
  { id: "playback_stutter", label: "Playback stutter" },
  { id: "save_failed", label: "Save failed" },
  { id: "camera_lost", label: "Camera lost" },
  { id: "other", label: "Other issue" },
];

export const WATCH_TARGETS = [
  "lb-dock",
  "lb-save",
  "strip-canvas",
  "lb-badge",
  "rf-live-inset",
  "lb-tray",
  "lb-drawer",
  "rf-save-receipt",
  "rf-capture-slate",
  "library-header",
  "studio-topbar",
  "studio-stage",
  "studio-banner",
  "issue-sheet",
  "viewport",
  "other-watched",
] as const;

export type WatchTarget = (typeof WATCH_TARGETS)[number];

export type DomRole =
  | "region"
  | "group"
  | "button"
  | "slider"
  | "canvas"
  | "status"
  | "dialog"
  | "alert"
  | "main"
  | "aside"
  | "header"
  | "other";

export type FeEventKind =
  | "strip_frame"
  | "wall_observe"
  | "pointer_down"
  | "pointer_move"
  | "pointer_up"
  | "wheel_scrub"
  | "key_action"
  | "ui_click"
  | "mode_transition"
  | "status_transition"
  | "ipc_request"
  | "ipc_reply"
  | "ipc_error"
  | "clock_sync"
  | "surface_change"
  | "sheet_opened"
  | "sheet_revoked";

export type ClockSyncMode = "tauri_min_rtt" | "browser_local";

export interface FeClockSyncSummary {
  mode: ClockSyncMode;
  offset_us: number;
  min_rtt_us: number;
  sample_count: number;
}

export interface FeEventRecord {
  node_us: number;
  lane: DiagLane;
  category: DiagCategory;
  kind: FeEventKind;
  a: number;
  b: number;
  c: number;
  d: number;
  flags: number;
}

export interface FeRectRecord {
  node_us: number;
  target: WatchTarget;
  x: number;
  y: number;
  w: number;
  h: number;
  dx: number;
  dy: number;
  dpr_x100: number;
  visible: boolean;
  inert: boolean;
  shifted: boolean;
}

export interface DomSkeletonNode {
  target: WatchTarget;
  role: DomRole;
  x: number;
  y: number;
  w: number;
  h: number;
  visible: boolean;
  inert: boolean;
  clipped: boolean;
}

export interface DomSkeletonPayload {
  viewport_w: number;
  viewport_h: number;
  dpr_x100: number;
  captured_node_us: number;
  nodes: DomSkeletonNode[];
}

export interface FeDroppedCounts {
  frame_strip: number;
  layout_rect: number;
  input_pointer: number;
  ui_action: number;
  state_transition: number;
  ipc_delay: number;
  diag_meta: number;
}

export interface FeBundleInput {
  clock_sync: FeClockSyncSummary;
  events: FeEventRecord[];
  rects: FeRectRecord[];
  skeleton: DomSkeletonPayload;
  symptoms: SymptomTag[];
  dropped: FeDroppedCounts;
}

export interface DiagClockReply {
  node_us: number;
  clock_epoch_id: number;
}

export type DiagBlockReason = "mirrored_display" | "denied" | "unavailable";

export type DiagFreezeReply =
  | {
      kind: "frozen";
      freeze_id: number;
      launcher: LauncherKind;
      platform: "linux" | "windows" | "macos" | "other";
      arch: "x86_64" | "aarch64" | "other";
      app_version: string;
      captured_day: string;
      captured_node_us: number;
      window_ms: number;
      rust_event_count: number;
      rust_sticky_count: number;
      rust_stream_count: number;
      rust_ndjson: string;
      rust_bytes: number;
      dropped_total: number;
      dropped_by_category: Record<string, number>;
      stream_shed_active: boolean;
      recovered_mirrored: boolean;
    }
  | {
      kind: "blocked";
      reason: DiagBlockReason;
    };

export type DiagExportReply =
  | {
      kind: "exported";
      bundle_name: string;
      relative_path: string;
      total_events: number;
      total_bytes: number;
      file_count: number;
    }
  | {
      kind: "blocked";
      reason: DiagBlockReason;
    }
  | {
      kind: "error";
      code: "invalid_freeze_id" | "validation_failed" | "io_failed";
    };

export interface DiagPort {
  clock(): Promise<DiagClockReply>;
  freeze(): Promise<DiagFreezeReply>;
  discard(freezeId?: number): Promise<void>;
  exportBundle(freezeId: number, fe: FeBundleInput): Promise<DiagExportReply>;
}

export function hasTauriDiagHost(): boolean {
  return typeof globalThis !== "undefined" && "__TAURI_INTERNALS__" in globalThis;
}

export const diagPortLive: DiagPort = {
  async clock() {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<DiagClockReply>("diag_clock");
  },
  async freeze() {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<DiagFreezeReply>("diag_freeze_bundle");
  },
  async discard(freezeId) {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke<void>("diag_discard_bundle", { freezeId: freezeId ?? null });
  },
  async exportBundle(freezeId, fe) {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<DiagExportReply>("diag_export_bundle", { freezeId, fe });
  },
};
