/**
 * RetakeForge TypeScript Types
 *
 * Shared type definitions matching the Rust backend structs.
 * These mirror the Serde-serialized types from segment.rs, commands.rs, etc.
 */

// --- Segment + Take Types ---

export type TakeState = 'Active' | 'Superseded' | 'Alternative' | 'Discarded' | 'Abandoned';

export interface Take {
  id: number;
  segment_id: number;
  state: TakeState;
  start_pts_ms: number | null;
  end_pts_ms: number | null;
  order: number;
  created_at_ms: number;
}

export interface Segment {
  id: number;
  label: string | null;
  order: number;
  takes: Take[];
  created_at_ms: number;
}

export interface SessionMetadata {
  segments: Segment[];
}

export interface ExportSegmentInfo {
  segment_id: number;
  label: string;
  active_take_id: number | null;
  duration_ms: number;
  gop_count: number;
  is_complete: boolean;
}

export interface SessionSummary {
  file_name: string;
  created_at: string;
  updated_at: string;
  segment_count: number;
  take_count: number;
}

// --- Layout ---

export type LayoutOrientation = 'HV' | 'VH' | 'VV';

// --- Stream Stats ---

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
  // Pipeline latency metrics (microseconds)
  last_gop_assembly_us: number;
  last_buffer_push_us: number;
  last_mux_us: number;
  last_gop_arrival_epoch_us: number;
  gops_completed: number;
  /** Clear-buffer generation for lifecycle resets; optional with older backends. */
  ingest_generation?: number;
  /** Sticky fail-closed capture integrity state; optional with older backends. */
  recording_integrity_error?: boolean;
  /** Immutable sequence bounds currently stored in the live ring. */
  oldestRingSeq?: number;
  newestRingSeq?: number;
  /** P0 fMP4 segment-cache counters (optional: older backends omit them). */
  fmp4_cache_hits?: number;
  fmp4_cache_misses?: number;
  rtmp_bind_failed?: boolean;
  rtmp_port?: number;
}

// --- Markers ---

export interface Marker {
  id: number;
  timestamp_ms: number;
  label: string | null;
  marker_type_id: string;
}

// --- Marker Types (Taxonomy) ---

export type MarkerBehavior =
  | { type: 'None' }
  | { type: 'CreateSegment'; label?: string }
  | { type: 'RetryTake' }
  | { type: 'SetTakeState'; state: string }
  | { type: 'LabelSegment'; label: string };

export interface MarkerType {
  id: string;
  name: string;
  icon: string;
  color: string;
  hotkey: string | null;
  behavior: MarkerBehavior;
  is_system: boolean;
  sort_order: number;
}

export interface ExecuteMarkerResult {
  marker: Marker;
  side_effects: string[];
}

// --- Edit State ---

export interface EditStateInfo {
  excluded_ids: number[];
  excluded_count: number;
  undo_available: number;
  redo_available: number;
}

// --- Settings ---

export interface MonitorFollowBindingPreference {
  outputKey: string;
  sceneName: string;
}

export interface ObsAutomationSettings {
  lastTopologyFingerprint: string | null;
  monitorFollowBindings: MonitorFollowBindingPreference[];
}

export type MediaBackendId = "ffmpeg-cli" | "ffmpeg-builtin" | "artcraft";

export interface AppSettings {
  default_rewind_seconds: number;
  max_buffer_seconds: number;
  show_thumbnails: boolean;
  hotkey_rewind: string;
  hotkey_marker: string;
  auto_save_interval_seconds: number;
  onboarding_complete: boolean;
  layout_orientation: string;
  dismissed_tips: string[];
  obs_host: string;
  obs_port: number;
  obs_password: string;
  obs_auto_connect: boolean;
  pause_creates_segment: boolean;
  start_recording_new_segment: boolean;
  rewind_mode: string;  // "non-destructive" | "destructive"
  marker_types: MarkerType[];
  obs_automation: ObsAutomationSettings;
  media_backend: MediaBackendId;
}

// --- GOP Summary (from buffer) ---

export interface GopSummary {
  index: number;
  seq: number;
  pts_ms: number;
  duration_ms: number;
  size_bytes: number;
  video_frames: number;
  audio_frames: number;
  is_excluded: boolean;
}
