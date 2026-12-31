/**
 * RetakeForge Data Primitives (canonical schema)
 *
 * Single source of truth for domain primitives: Workspace, Project,
 * Session, Segment, Take, Marker, Tag, Note, Settings, EDL, ExportTarget, and Slots.
 *
 * The Rust backend mirrors these in `src-tauri/src/types/mod.rs` with
 * `#[derive(Serialize, Deserialize)]` and `#[serde(rename_all = "camelCase")]`
 * so Tauri IPC payloads stay typed end-to-end with matching camelCase shapes.
 *
 * `src/types.ts` holds older legacy UI types (snake_case, PascalCase states);
 * new code should import from here and keep both TS and Rust types in sync.
 */

import type { JSX } from "solid-js";

/* ============================================================================
 * Identifiers
 * Numeric IDs are sequential per scope, human-readable in UI ("Take 2.3").
 * UUIDs only at a future sync/cloud layer; they stay out of the core model.
 * ==========================================================================*/

export type WorkspaceId = string; // user-chosen slug ("youtube-channel-2026")
export type ProjectId = number; // sequential within workspace
export type SegmentId = number; // sequential within project
export type TakeId = number; // sequential within segment
/** Immutable 128-bit lowercase-hex identity for one logical take incarnation. */
export type TakeOwnershipId = string;
export type MarkerId = number; // sequential within take
export type TagId = string; // slug ("intro", "good-cut", "needs-rerecord")
export type NoteId = number; // sequential within parent (segment or take)

/** Composite refs for cross-entity references. */
export interface TakeRef {
  project: ProjectId;
  segment: SegmentId;
  take: TakeId;
}
export interface SegmentRef {
  project: ProjectId;
  segment: SegmentId;
}
export interface MarkerRef {
  project: ProjectId;
  segment: SegmentId;
  take: TakeId;
  marker: MarkerId;
}

/* ============================================================================
 * Workspace / Project / Session
 * ==========================================================================*/

/**
 * Workspace = filesystem folder holding 1+ projects + shared resources (tag
 * library, workspace-scoped settings, plugins). Maps 1:1 to a directory on disk.
 */
export interface Workspace {
  id: WorkspaceId;
  name: string; // display name ("My YouTube Channel")
  rootPath: string; // absolute filesystem path
  createdAt: string; // ISO timestamp
  modifiedAt: string;
  tagLibrary: TagLibrary; // workspace-shared tags
  settings: ScopedSettings; // workspace-tier settings
}

/**
 * Project = one recording session's worth of content. Maps 1:1 to a
 * .retakeforge/project.json file + its segment/take recordings.
 */
export interface Project {
  id: ProjectId;
  workspaceId: WorkspaceId;
  name: string; // "Episode 14 — guest interview"
  description?: string;
  segments: Segment[];
  status: ProjectStatus;
  exportTargets: ExportTarget[]; // each export attempt + its config
  settings: ScopedSettings; // project-tier settings (override workspace)
  createdAt: string;
  modifiedAt: string;
  lastOpenedAt: string; // legacy field kept on disk; opening a project does not rewrite it
  // Recording anchor — TRANSIENT (mirrors Rust `Project.recording_segment_id` /
  // `recording_take_id`, both `skip_serializing_if = None`). recordingSegmentId = where capture is
  // anchored ("record here"); recordingTakeId = WHICH take is currently growing. Separate from
  // keep-status (TakeState): only this take has the ● REC indicator, many Good takes coexist.
  recordingSegmentId?: SegmentId;
  recordingTakeId?: TakeId;
  /** Take-level anchor: a new take inserts right after this take ("record between"). */
  recordingInsertAfter?: TakeId;
  /** One-shot stream-clock press stamp consumed when the lazy recording take is created. */
  pendingPressStartedMs?: number;
}

/**
 * Session = ephemeral in-memory state for the open project (UI focus, scrub
 * position, etc). NOT persisted as JSON; recomputed on open.
 */
export interface Session {
  projectId: ProjectId;
  activeMode: Mode;
  focus: FocusTarget;
  recordingState: RecordingState;
  scrubPosition?: number; // current viewport time (seconds from take start)
}

export type Mode = "capture-edit" | "cull" | "review" | "compare" | "export-prep";

export type FocusTarget =
  | { kind: "segment"; ref: SegmentRef }
  | { kind: "take"; ref: TakeRef }
  | { kind: "marker"; ref: MarkerRef }
  | { kind: "none" };

export type ProjectStatus = "draft" | "recording" | "culled" | "exported";

export type RecordingState =
  | { kind: "idle" }
  | { kind: "recording"; segmentId: SegmentId; takeId: TakeId; startedAt: string }
  | { kind: "paused"; segmentId: SegmentId; takeId: TakeId; pausedAt: string };

/* ============================================================================
 * Segment / Take
 * ==========================================================================*/

/**
 * Segment: a content unit (one verbal beat or scripted section) holding one or more takes.
 * Segments are the primary organizational axis rather than raw time.
 */
export interface Segment {
  id: SegmentId;
  label?: string; // optional; segments start unlabeled by default
  takes: Take[];
  notes: Note[]; // segment-level notes
  tags: TagId[]; // workspace tag refs
  order: number; // explicit ordering (segments are draggable)
  createdAt: string;
  modifiedAt: string;
}

/** Take = one recorded attempt at a segment. */
export interface Take {
  id: TakeId;
  segmentId: SegmentId;
  state: TakeState;
  durationMs: number;
  bufferRange: BufferRange; // GOP-relative positions in ring buffer
  markers: Marker[];
  notes: Note[]; // take-level notes
  tags: TagId[];
  /**
   * Reserved for the v1.1+ cross-segment take-move primitive. Always undefined
   * in MVP; the field exists so future migration is non-breaking.
   */
  movedFrom?: TakeRef;
  recordedAt: string;
  modifiedAt: string;
  /** Stream-clock press that started this take, when a discrete user verb exists. */
  pressStartedMs?: number;
  /** Stream-clock press that ended this take, when a precise close stamp exists. */
  pressEndedMs?: number;
  /** It was discarded while it was recorded, so the first group after it is the end of the mistake. */
  discardedRunning?: boolean;
  /**
   * Persistent media source identity (32 hex digits) every GOP in `bufferRange` was committed
   * under. Absent for takes recorded before source identity existed; those cannot prove their
   * media across restarts and extraction fails closed for them.
   */
  mediaSourceId?: string;
  /** Monotonic media ownership revision; absent for legacy takes. */
  mediaGeneration?: number;
  /**
   * Immutable logical take-incarnation identity for transcript ownership. Absent only for legacy
   * projects or an entropy/persistence failure; capture remains usable while transcription fails
   * closed until a later safe normalization persists one.
   */
  takeOwnershipId?: TakeOwnershipId;
}

/**
 * Five states in the data model; the UI exposes user-actionable states while
 * Superseded and Abandoned are system-set.
 */
export type TakeState =
  | "active" // user-set: the current take for this segment
  | "alternative" // user-set: a viable alternate to keep around
  | "discarded" // user-set: explicitly rejected
  | "superseded" // SYSTEM-set: auto on retry
  | "abandoned"; // SYSTEM-set: the seconds Rewind left out

export interface BufferRange {
  firstGopIndex: number;
  lastGopIndex: number;
  startTimestampMs: number; // wall-clock start
  endTimestampMs: number;
}

/* ============================================================================
 * Marker
 * ==========================================================================*/

/**
 * Marker: buffer-relative timestamp, label, and optional actionable behavior.
 */
export interface Marker {
  id: MarkerId;
  takeId: TakeId; // owned by a take
  positionMs: number; // offset from take start
  type: MarkerType;
  label: string; // user-editable; empty string allowed
  behavior?: MarkerBehavior; // what this marker does (if anything)
  color?: string; // user-customizable
  createdAt: string;
  modifiedAt: string;
}

export type MarkerType =
  | "flag" // generic "note this spot"
  | "star" // "good moment"
  | "cut-point" // potential edit boundary
  | "chapter" // promoted to YouTube/MP4 chapter at export
  | "retry-from" // signals rewind-to-here was triggered
  | "custom"; // user-defined (Marker Taxonomy editor)

/**
 * Marker behaviors fire on explicit user action (menu or keyboard), not automatically.
 */
export type MarkerBehavior =
  | { kind: "none" } // explicitly configured no-op (distinct from absent behavior)
  | { kind: "retry-take"; rewindToMarker: MarkerId }
  | { kind: "new-take" } // +Take: new part, prior stays Good (distinct from retry-take)
  | { kind: "create-segment"; insertAt: "before" | "after" }
  | { kind: "set-take-state"; state: TakeState }
  | { kind: "label-segment"; label: string } // set the segment's label
  | { kind: "promote-to-chapter" } // used in Export-Prep
  | { kind: "note-anchor"; noteId: NoteId };

/* ============================================================================
 * Tag / TagLibrary  (tags are workspace-scoped)
 * ==========================================================================*/

export interface Tag {
  id: TagId; // slug-style ("good-cut")
  label: string; // display ("Good Cut")
  color: string; // CSS color
  category?: string; // optional grouping ("State" | "Quality" | "Custom")
  createdAt: string;
}

export interface TagLibrary {
  workspaceId: WorkspaceId;
  tags: Tag[];
  builtins: TagId[]; // e.g. ['intro','outro','good-cut','needs-rerecord']
}

/* ============================================================================
 * Note  (dual-target: segment or take; curator-only by default)
 * ==========================================================================*/

export interface Note {
  id: NoteId;
  target: { kind: "segment"; ref: SegmentRef } | { kind: "take"; ref: TakeRef };
  body: string; // plain text MVP; markdown later
  includeInOutput: boolean; // default false — opt-in to YouTube description, etc.
  createdAt: string;
  modifiedAt: string;
}

/* ============================================================================
 * Settings + Scope (3-tier: global -> workspace -> project)
 * ==========================================================================*/

export type SettingScope = "global" | "workspace" | "project";

export interface ScopedSettings {
  global?: Partial<SettingsValues>;
  workspace?: Partial<SettingsValues>;
  project?: Partial<SettingsValues>;
}

export interface SettingsValues {
  viewport: {
    size: "s" | "m" | "l";
    forceAspect: "auto" | "16-9" | "9-16" | "1-1";
    statsOverlay: boolean;
  };
  layout: {
    force2Col: boolean;
    theme: "dark" | "light" | "system";
  };
  buffer: {
    sizeSeconds: number; // ring buffer duration
    nonDestructive: boolean; // keep all GOPs vs delete on rewind
  };
  markers: {
    defaultColor: Record<MarkerType, string>;
    customTypes: Array<{ id: string; label: string; color: string }>;
  };
  split: {
    defaultNotePropagation: "both" | "first" | "second" | "clear";
    defaultStatePropagation: "inherit" | "first-alt" | "second-alt" | "both-active";
    skipConfirmModal: boolean;
  };
  obs: {
    websocketUrl: string;
    websocketPassword?: string;
    autoConnect: boolean;
  };
  /** Map of action-id to key combo. */
  hotkeys: Record<string, string>;
}

/**
 * Effective-value resolution: most-specific tier wins, falling back to defaults.
 * Every settings read should go through this.
 */
export function effective<K extends keyof SettingsValues>(
  s: ScopedSettings,
  key: K,
  defaults: SettingsValues,
): SettingsValues[K] {
  // Casts: `Partial<SettingsValues>[K]` is `SettingsValues[K] | undefined`, but TS
  // can't narrow that generically across `keyof` + `Partial` — the value, when
  // present, is exactly SettingsValues[K], so the cast is sound.
  type V = SettingsValues[K] | undefined;
  return (
    (s.project?.[key] as V) ??
    (s.workspace?.[key] as V) ??
    (s.global?.[key] as V) ??
    defaults[key]
  );
}

/* ============================================================================
 * EDL: derived on demand from project state, never persisted.
 * ==========================================================================*/

export interface EDL {
  projectId: ProjectId;
  entries: EDLEntry[];
  chapters: EDLChapter[]; // derived from chapter-promoted markers
}

export interface EDLEntry {
  segmentRef: SegmentRef;
  takeRef: TakeRef; // the Active take for this segment
  inMs: number; // user-applied trim from take start
  outMs: number; // user-applied trim from take end
}

/**
 * A chapter's origin: either a default chapter at each segment start or an
 * explicitly promoted marker chapter.
 */
export type ChapterSource =
  | { kind: "segment"; ref: SegmentRef }
  | { kind: "marker"; ref: MarkerRef };

export interface EDLChapter {
  positionMs: number; // position in final assembled output
  label: string; // segment chapter title, or the promoted marker's label
  source: ChapterSource;
}

/* ============================================================================
 * Export targets
 * ==========================================================================*/

export interface ExportTarget {
  id: number;
  format: "mp4" | "flv";
  mode: "codec-copy" | "re-encode";
  outputPath: string;
  edlSnapshot: EDL; // EDL at time of export trigger
  startedAt: string;
  completedAt?: string;
  status: "queued" | "running" | "done" | "failed";
  errorMessage?: string;
}

/* ============================================================================
 * Slot architecture (sketch) — pluggable inspector/actionbar/viewport slots.
 * MVP ships built-in fillers; plugin API surface deferred, slot IDs reserved now.
 * (Frontend-only — has no Rust mirror.)
 * ==========================================================================*/

export type SlotId =
  // Inspector slots (right-stack)
  | "inspector.now-playing"
  | "inspector.note"
  | "inspector.markers"
  | "inspector.tags"
  // Action-bar slots (bottom chrome)
  | "actionbar.primary" // Rewind, Segment, Retry
  | "actionbar.state" // Good, Discard
  | "actionbar.markers" // Marker, Label
  | "actionbar.recording" // Pause
  | "actionbar.overflow" // ⋯ menu for plugin contributions
  // Viewport overlays
  | "viewport.top-left" // mode label
  | "viewport.top-right" // ⋯ menu
  | "viewport.bottom-left" // stats strip
  | "viewport.bottom-right" // reserved
  // Chrome
  | "chrome.menu-extra" // plugin menus next to File/Edit/View
  | "chrome.status-extra"; // plugin status indicators

export interface SlotFiller {
  slotId: SlotId;
  modeAffinity?: Mode[]; // only render in these modes (omitted = all)
  priority: number; // order within slot (lower = first)
  render: () => JSX.Element;
  source: "builtin" | { plugin: string; version: string };
}

export interface SlotRegistry {
  fillers: Map<SlotId, SlotFiller[]>;
  register(filler: SlotFiller): void;
  unregister(slotId: SlotId, source: SlotFiller["source"]): void;
  getActive(slotId: SlotId, mode: Mode): SlotFiller[];
}
