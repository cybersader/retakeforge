//! RetakeForge — Data Primitives (Rust mirror of `src/types/primitives.ts`).
//!
//! Mirrors the canonical TypeScript schema so Tauri IPC payloads are typed
//! end-to-end. Every struct/enum uses `#[serde(rename_all = "camelCase")]` so the
//! JSON on the wire matches the camelCase TS shapes exactly.
//!
//! Source of truth: mirrored with `src/types/primitives.ts`. Update both when changing wire shapes.
//!
//! Built alongside the legacy `segment.rs` types. Frontend-only Slot types have no Rust mirror by
//! design.

#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

// ============================================================================
// Identifiers
// ============================================================================

pub type WorkspaceId = String;
pub type ProjectId = u64;
pub type SegmentId = u64;
pub type TakeId = u64;
pub type MarkerId = u64;
pub type TagId = String;
pub type NoteId = u64;

/// Immutable logical identity for one take incarnation. Numeric take IDs, media source IDs, and
/// media revisions are independently reusable or mutable; transcript ownership is bound to this
/// nonzero OS-entropy identity instead. The wire form is exactly 32 lowercase hexadecimal digits.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TakeOwnershipId(String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TakeOwnershipIdError {
    EntropyUnavailable(String),
    Malformed(String),
}

impl std::fmt::Display for TakeOwnershipIdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EntropyUnavailable(message) => {
                write!(
                    f,
                    "OS entropy unavailable for take ownership identity: {message}"
                )
            }
            Self::Malformed(value) => write!(f, "malformed take ownership id {value:?}"),
        }
    }
}

impl std::error::Error for TakeOwnershipIdError {}

impl TakeOwnershipId {
    pub fn mint() -> Result<Self, TakeOwnershipIdError> {
        let mut bytes = [0_u8; 16];
        getrandom::fill(&mut bytes)
            .map_err(|error| TakeOwnershipIdError::EntropyUnavailable(error.to_string()))?;
        let value = u128::from_be_bytes(bytes);
        if value == 0 {
            return Err(TakeOwnershipIdError::EntropyUnavailable(
                "entropy returned the reserved zero identity".into(),
            ));
        }
        Ok(Self(format!("{value:032x}")))
    }

    pub fn parse(value: &str) -> Result<Self, TakeOwnershipIdError> {
        let valid = value.len() == 32
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
            && value.bytes().any(|byte| byte != b'0');
        if valid {
            Ok(Self(value.to_string()))
        } else {
            Err(TakeOwnershipIdError::Malformed(value.to_string()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[cfg(test)]
    pub fn fixture(value: u128) -> Self {
        assert_ne!(value, 0);
        Self(format!("{value:032x}"))
    }
}

impl Serialize for TakeOwnershipId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for TakeOwnershipId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(serde::de::Error::custom)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TakeRef {
    pub project: ProjectId,
    pub segment: SegmentId,
    pub take: TakeId,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SegmentRef {
    pub project: ProjectId,
    pub segment: SegmentId,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MarkerRef {
    pub project: ProjectId,
    pub segment: SegmentId,
    pub take: TakeId,
    pub marker: MarkerId,
}

// ============================================================================
// Workspace / Project / Session
// ============================================================================

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    pub id: WorkspaceId,
    pub name: String,
    pub root_path: String,
    pub created_at: String,
    pub modified_at: String,
    pub tag_library: TagLibrary,
    pub settings: ScopedSettings,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: ProjectId,
    pub workspace_id: WorkspaceId,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub segments: Vec<Segment>,
    pub status: ProjectStatus,
    pub export_targets: Vec<ExportTarget>,
    pub settings: ScopedSettings,
    pub created_at: String,
    pub modified_at: String,
    pub last_opened_at: String,
    /// Anchor: which segment live capture records new takes INTO. None = the last segment
    /// (default). Set by "record here" so you can record from where you want in the browser.
    /// Cleared on each new stream session (StreamStarted) so a restart records into its segment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_segment_id: Option<u64>,
    /// Transient: the take currently being GROWN by live capture. Separate from take keep-status
    /// (a take can be kept/`Active` without being the recording one), so MANY kept takes can
    /// coexist in a segment (a segment is a sequence of good parts). None = not recording. Not
    /// persisted-meaningful.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_take_id: Option<u64>,
    /// Take-level anchor: a new take inserts right after this take (within the anchor
    /// segment's take order) instead of appending at the bottom ("record between these two
    /// takes"). Chains forward as takes are created so consecutive recordings stay in order.
    /// None = append (default). Cleared with the segment anchor (new session / stream stop).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_insert_after: Option<u64>,
    /// Shift-left press stamping, one-shot latch:
    /// some structural verbs (Start Recording, New Segment) only arm where the next recording take
    /// will land; the `Take` itself is created lazily by `live_ensure_recording_take` once the
    /// first GOP actually arrives, so there's no take yet to stamp `press_started_ms` on at press
    /// time. This holds that press instant (stream-clock ms, same axis as
    /// `Take.buffer_range.*_timestamp_ms`) until the lazy take exists, then is consumed (`take()`d)
    /// and cleared. Never meaningful across a relaunch -- reset in `normalize_restored_project`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_press_started_ms: Option<u64>,
    /// The last press on Rewind during this recording. Runtime only.
    #[serde(skip)]
    pub rewound: Option<Rewound>,
    /// Which recording since launch this is. Runtime only.
    #[serde(skip)]
    pub recording_run: u64,
}

/// What a press on Rewind leaves behind for the groups and presses after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rewound {
    /// The Take with the seconds that were left out.
    pub rest: TakeId,
    /// The group that was open at the press. It goes into `rest`.
    pub open: Option<u64>,
    /// The first group that goes into `rest` late. With more presses, more of them do.
    pub first_open: Option<u64>,
    /// On the clock of the stream.
    pub pressed_ms: u64,
    /// The same moment on a clock that never stands still.
    pub wall_ms: u64,
    /// The press that made this step for Undo. Later ones can move the end of the open part.
    pub made: u64,
    /// Another number for every press, whether it made a step or not.
    pub press: u64,
    pub paused: bool,
    /// The good part before the cut, if one is left.
    pub before: Option<TakeId>,
    /// `before` ends at a pause.
    pub at_pause: bool,
    /// The Take that recording went on with.
    pub going_on: TakeId,
    /// Every Take that this press and those in a row before it left out.
    pub out: Vec<TakeId>,
}

impl Rewound {
    /// Does this group belong to the part that was left out? A pause drops the open group, and the next
    /// one gets its number, but begins after the press.
    pub fn claims(&self, seq: u64, pts_ms: u64) -> bool {
        self.open.is_some_and(|open| seq <= open) && pts_ms <= self.pressed_ms
    }
}

/// Ephemeral in-memory state for the open project. NOT persisted.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub project_id: ProjectId,
    pub active_mode: Mode,
    pub focus: FocusTarget,
    pub recording_state: RecordingState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scrub_position: Option<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    CaptureEdit,
    Cull,
    Review,
    Compare,
    ExportPrep,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum FocusTarget {
    Segment {
        #[serde(rename = "ref")]
        reference: SegmentRef,
    },
    Take {
        #[serde(rename = "ref")]
        reference: TakeRef,
    },
    Marker {
        #[serde(rename = "ref")]
        reference: MarkerRef,
    },
    None,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ProjectStatus {
    Draft,
    Recording,
    Culled,
    Exported,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum RecordingState {
    Idle,
    #[serde(rename_all = "camelCase")]
    Recording {
        segment_id: SegmentId,
        take_id: TakeId,
        started_at: String,
    },
    #[serde(rename_all = "camelCase")]
    Paused {
        segment_id: SegmentId,
        take_id: TakeId,
        paused_at: String,
    },
}

// ============================================================================
// Segment / Take
// ============================================================================

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    pub id: SegmentId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub takes: Vec<Take>,
    pub notes: Vec<Note>,
    pub tags: Vec<TagId>,
    pub order: u32,
    pub created_at: String,
    pub modified_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Take {
    pub id: TakeId,
    pub segment_id: SegmentId,
    pub state: TakeState,
    pub duration_ms: u64,
    pub buffer_range: BufferRange,
    pub markers: Vec<Marker>,
    pub notes: Vec<Note>,
    pub tags: Vec<TagId>,
    /// Reserved for v1.1+ cross-segment take-move; always None in MVP.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moved_from: Option<TakeRef>,
    pub recorded_at: String,
    pub modified_at: String,
    /// Shift-left press stamping: the exact
    /// stream-clock instant (same axis as `buffer_range.*_timestamp_ms`, not wall-clock) of the
    /// structural verb press that made this take start recording (Retry/+Take/Record-here/
    /// Record-after-take/Start-recording/New-segment. `None` for takes with no discrete press
    /// (projects saved before this field existed, the demo seed, or a take spliced in by
    /// auto-split rather than a user verb). Cuts still snap to the next GOP boundary today (v1);
    /// this is the data v2's boundary re-encode would trim against -- see
    /// `edl::derive_take_trim`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub press_started_ms: Option<u64>,
    /// The exact STREAM-CLOCK instant of the structural verb press that ENDED this take's
    /// recording (the next verb that moved capture elsewhere). `None` while still recording, or
    /// when the take's end was not a discrete user press (stream-stop still stamps this --
    /// `last_pts_ms` is the precise close instant -- but an auto-split does not, since it's a
    /// system-detected discontinuity rather than a press).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub press_ended_ms: Option<u64>,
    /// This Take was discarded while it was recorded. The group that was open then went into the next
    /// Take, but it is the end of this one. A Take that had already ended leaves nothing behind.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discarded_running: bool,
    /// Persistent media source identity: the `SourceId` (32 hex digits) that every GOP in
    /// `buffer_range` was committed under, bound at the take's first assigned GOP and verified on
    /// every later extension. `None` for takes recorded before this field existed; such takes
    /// have no proof that a later session's spool with recurring seq numbers is their media, so
    /// extraction fails closed for them (`TakeMediaError::UnprovenSource`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_source_id: Option<String>,
    /// Monotonic media ownership revision (`TakeMediaRevision.media_generation`). `Some(1)` at
    /// the first assigned GOP, incremented on every ownership growth (each extension), relink, or
    /// repair. `None` for legacy takes. Persisted by the per-GOP autosave. Distinct from
    /// `media_source_id` (which source) and from the ring's runtime clear-buffer generation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_generation: Option<u64>,
    /// Immutable logical incarnation identity for transcript ownership. Unlike `media_source_id`,
    /// this is unique per take even when many takes share one ingest source. Missing means legacy
    /// or an entropy/persistence failure; such a take remains usable for capture but transcription
    /// fails closed until a safe project normalization persists an identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub take_ownership_id: Option<TakeOwnershipId>,
}

/// 5 states in data; UI exposes 4 (Superseded + Abandoned are system-set).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TakeState {
    Active,
    Alternative,
    Discarded,
    Superseded,
    Abandoned,
}

/// How a take's keep-status PROJECTS into the assembled output — the "pillar" of the
/// action-taxonomy lens model (one structure, three projections; Export-Prep DERIVES the assembly).
/// Mirrors the frontend take-state registry (`src/lib/takeStates.ts`). The projection is fixed per
/// state; the UI label is configurable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Projection {
    Ships,
    Backup,
    Excluded,
    Scrapped,
}

impl TakeState {
    /// How this state lands in the final assembly.
    pub fn projection(self) -> Projection {
        match self {
            TakeState::Active => Projection::Ships,
            TakeState::Alternative => Projection::Backup,
            TakeState::Discarded | TakeState::Superseded => Projection::Excluded,
            TakeState::Abandoned => Projection::Scrapped,
        }
    }
    /// Does this take ship in the assembled output? (the projection the EDL cares about)
    pub fn ships(self) -> bool {
        matches!(self.projection(), Projection::Ships)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BufferRange {
    pub first_gop_index: u64,
    pub last_gop_index: u64,
    pub start_timestamp_ms: u64,
    pub end_timestamp_ms: u64,
}

// ============================================================================
// Marker
// ============================================================================

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Marker {
    pub id: MarkerId,
    pub take_id: TakeId,
    pub position_ms: u64,
    #[serde(rename = "type")]
    pub marker_type: MarkerType,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub behavior: Option<MarkerBehavior>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    pub created_at: String,
    pub modified_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum MarkerType {
    Flag,
    Star,
    CutPoint,
    Chapter,
    RetryFrom,
    Custom,
}

/// Canonical marker/action-bar/take-state behavior enum (unifies the two
/// `MarkerBehavior` enums in the crate: this one and the legacy `marker_types::MarkerBehavior`
/// that still powers the old `segment.rs` UI path; see its doc comment for why it remains
/// separate).
///
/// Shared extensibility pattern across markers, action-bar buttons, and take-states:
/// `{key (stable code), label (configurable UI), fixed core behavior}`. Every variant here is a
/// fixed primitive; only the marker's `label`, `color`, and hotkey binding are user-configurable,
/// never the behavior semantics.
///
/// Execution against the canonical `Project` model lives in `project_commands::
/// execute_marker_behavior_impl`, dispatching each variant to the existing pure `_impl` mutation
/// (routing only, no new mutation logic). Semantics per variant:
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum MarkerBehavior {
    /// Pure timestamp marker — no side effects. The vast majority of markers (Flag/Star/
    /// bookmarks) carry no `behavior` at all (`Marker.behavior: Option<MarkerBehavior>` is
    /// `None`); this variant exists for parity with the legacy enum's `None` (a marker type
    /// that's explicitly configured to do nothing, vs. simply having no behavior configured).
    None,
    /// Retry: redo this take. The take that WAS recording is demoted to `Alternative` (kept as a
    /// backup for Cull/Review, NOT `Superseded` — a segment is a sequence of good PARTS, not a
    /// single winner), then a fresh recording take starts in the same segment. Dispatches to
    /// `retry_impl`. `rewind_to_marker` is reserved for a future precision-retry (rewind to a
    /// specific earlier marker's position within the take, not just "redo from the top"): the
    /// current `retry_impl` has no sub-take rewind target, so this field is accepted but ignored
    /// today (no-op past the GOP-snapped retry point).
    #[serde(rename_all = "camelCase")]
    RetryTake { rewind_to_marker: MarkerId },
    /// +Take: a new part; the prior take stays Good/`Active` (no demote, no supersede), distinct
    /// from `RetryTake`. Dispatches to `new_take_impl`. Unit variant `new-take`.
    NewTake,
    /// End the current take, start a NEW segment. `insert_at` places the new segment immediately
    /// Before/After the segment the marker fired in (dispatch repositions it post-create via
    /// `move_segment_to_impl` — `create_segment_impl` itself always appends at the project's
    /// bottom, matching the New-Segment ActionBar verb's default).
    #[serde(rename_all = "camelCase")]
    CreateSegment { insert_at: InsertAt },
    /// Change a take's keep-status. Dispatches to `set_take_state_impl`, which already carries
    /// the "discarding/demoting the RECORDING take stops recording into it" invariant (a fresh
    /// take starts on the next GOP). Canonical field is `TakeState`, not a stringly-typed value —
    /// see the legacy enum's `SetTakeState { state: String }` for why that one still stores a
    /// string (parsed at the `segment::TakeState::from_str` boundary of the OLD model).
    #[serde(rename_all = "camelCase")]
    SetTakeState { state: TakeState },
    /// Toggle whether this marker also becomes an Export-Prep chapter. Dispatches to
    /// `toggle_promote_impl`, which needs the firing marker's own id that this variant does not
    /// carry (a marker's `behavior` field is nested inside the `Marker` that already has an `id`),
    /// so `execute_marker_behavior_impl` takes an explicit `marker_id: Option<u64>` alongside the
    /// behavior and no-ops when it is not supplied.
    PromoteToChapter,
    /// Anchor a marker to a Note. The Project model already stores `Note`s directly on
    /// `Segment`/`Take` (addressable by `note_id` without any extra pointer) — there's no
    /// additional Project-model state this behavior would set, so dispatch no-ops today. A future
    /// UI might scroll/focus on `note_id` — that's frontend-only and needs no backend action.
    #[serde(rename_all = "camelCase")]
    NoteAnchor { note_id: NoteId },
    /// Set the label on a segment. Dispatches to `rename_segment_impl` against the segment the
    /// marker fired in, supporting the "Chapter 1"-style labeling flow.
    LabelSegment { label: String },
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "lowercase")]
pub enum InsertAt {
    Before,
    After,
}

// ============================================================================
// Tag / TagLibrary
// ============================================================================

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Tag {
    pub id: TagId,
    pub label: String,
    pub color: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub created_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TagLibrary {
    pub workspace_id: WorkspaceId,
    pub tags: Vec<Tag>,
    pub builtins: Vec<TagId>,
}

// ============================================================================
// Note (dual-target; curator-only by default)
// ============================================================================

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub id: NoteId,
    pub target: NoteTarget,
    pub body: String,
    pub include_in_output: bool,
    pub created_at: String,
    pub modified_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum NoteTarget {
    Segment {
        #[serde(rename = "ref")]
        reference: SegmentRef,
    },
    Take {
        #[serde(rename = "ref")]
        reference: TakeRef,
    },
}

// ============================================================================
// Settings + Scope (3-tier: global -> workspace -> project)
// TS `Partial<SettingsValues>` is shallow => each tier is a patch where the
// top-level groups are optional (SettingsPatch).
// ============================================================================

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ViewportSettings {
    pub size: String,         // "s" | "m" | "l"
    pub force_aspect: String, // "auto" | "16-9" | "9-16" | "1-1"
    pub stats_overlay: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LayoutSettings {
    pub force2_col: bool,
    pub theme: String, // "dark" | "light" | "system"
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BufferSettings {
    pub size_seconds: u32,
    pub non_destructive: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CustomMarkerType {
    pub id: String,
    pub label: String,
    pub color: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct MarkerSettings {
    /// Keyed by marker-type string (mirrors TS `Record<MarkerType, string>`).
    pub default_color: HashMap<String, String>,
    pub custom_types: Vec<CustomMarkerType>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SplitSettings {
    pub default_note_propagation: String,  // both|first|second|clear
    pub default_state_propagation: String, // inherit|first-alt|second-alt|both-active
    pub skip_confirm_modal: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ObsSettings {
    pub websocket_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub websocket_password: Option<String>,
    pub auto_connect: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SettingsValues {
    pub viewport: ViewportSettings,
    pub layout: LayoutSettings,
    pub buffer: BufferSettings,
    pub markers: MarkerSettings,
    pub split: SplitSettings,
    pub obs: ObsSettings,
    pub hotkeys: HashMap<String, String>,
}

/// A per-tier patch: every group optional (TS `Partial<SettingsValues>`).
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub viewport: Option<ViewportSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<LayoutSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub buffer: Option<BufferSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub markers: Option<MarkerSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split: Option<SplitSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub obs: Option<ObsSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hotkeys: Option<HashMap<String, String>>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScopedSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub global: Option<SettingsPatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<SettingsPatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<SettingsPatch>,
}

// ============================================================================
// EDL: derived, never persisted (types only; `derive_edl` lives in the `edl` module)
// ============================================================================

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Edl {
    pub project_id: ProjectId,
    pub entries: Vec<EdlEntry>,
    pub chapters: Vec<EdlChapter>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct EdlEntry {
    pub segment_ref: SegmentRef,
    pub take_ref: TakeRef,
    pub in_ms: u64,
    pub out_ms: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct EdlChapter {
    pub position_ms: u64,
    pub label: String,
    pub source: ChapterSource,
}

/// Chapter origin: segment-start (default "S" chapter) or promoted marker.
/// Mirrors `ChapterSource` in `src/types/primitives.ts`.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ChapterSource {
    Segment {
        #[serde(rename = "ref")]
        reference: SegmentRef,
    },
    Marker {
        #[serde(rename = "ref")]
        reference: MarkerRef,
    },
}

// ============================================================================
// Export targets
// ============================================================================

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ExportTarget {
    pub id: u64,
    pub format: ExportFormat,
    pub mode: ExportMode,
    pub output_path: String,
    pub edl_snapshot: Edl,
    pub started_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    pub status: ExportStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    Mp4,
    Flv,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "kebab-case")]
pub enum ExportMode {
    CodecCopy,
    ReEncode,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "lowercase")]
pub enum ExportStatus {
    Queued,
    Running,
    Done,
    Failed,
}

#[cfg(test)]
mod marker_behavior_tests {
    use super::*;

    /// Every canonical variant serializes/deserializes to itself, including `None` and
    /// `LabelSegment`.
    #[test]
    fn every_variant_round_trips() {
        let cases = vec![
            MarkerBehavior::None,
            MarkerBehavior::RetryTake {
                rewind_to_marker: 7,
            },
            MarkerBehavior::NewTake,
            MarkerBehavior::CreateSegment {
                insert_at: InsertAt::Before,
            },
            MarkerBehavior::CreateSegment {
                insert_at: InsertAt::After,
            },
            MarkerBehavior::SetTakeState {
                state: TakeState::Discarded,
            },
            MarkerBehavior::PromoteToChapter,
            MarkerBehavior::NoteAnchor { note_id: 3 },
            MarkerBehavior::LabelSegment {
                label: "Chapter 1".into(),
            },
        ];
        for behavior in cases {
            let json = serde_json::to_string(&behavior).unwrap();
            let parsed: MarkerBehavior = serde_json::from_str(&json).unwrap();
            let json2 = serde_json::to_string(&parsed).unwrap();
            assert_eq!(json, json2, "round-trip identity for {json}");
        }
    }

    /// The new variants use the SAME `kind`/kebab-case tagging convention as the pre-existing
    /// ones (not a divergent shape) — spot-check the wire tags.
    #[test]
    fn new_variants_use_the_established_kind_tag_convention() {
        assert_eq!(
            serde_json::to_string(&MarkerBehavior::None).unwrap(),
            r#"{"kind":"none"}"#
        );
        assert_eq!(
            serde_json::to_string(&MarkerBehavior::LabelSegment {
                label: "Intro".into()
            })
            .unwrap(),
            r#"{"kind":"label-segment","label":"Intro"}"#
        );
    }

    /// Backward compatibility: a `Marker` JSON blob written with only the original variants (no
    /// `None`/`LabelSegment` on the wire) must still deserialize unchanged, because adding
    /// variants to a serde-tagged enum must never break existing project files.
    /// break old data on disk.
    #[test]
    fn pre_existing_variant_shapes_still_deserialize() {
        let retry = r#"{"kind":"retry-take","rewindToMarker":5}"#;
        assert!(matches!(
            serde_json::from_str::<MarkerBehavior>(retry).unwrap(),
            MarkerBehavior::RetryTake {
                rewind_to_marker: 5
            }
        ));

        let new_take = r#"{"kind":"new-take"}"#;
        assert!(matches!(
            serde_json::from_str::<MarkerBehavior>(new_take).unwrap(),
            MarkerBehavior::NewTake
        ));

        let create_segment = r#"{"kind":"create-segment","insertAt":"after"}"#;
        assert!(matches!(
            serde_json::from_str::<MarkerBehavior>(create_segment).unwrap(),
            MarkerBehavior::CreateSegment {
                insert_at: InsertAt::After
            }
        ));

        let set_state = r#"{"kind":"set-take-state","state":"discarded"}"#;
        assert!(matches!(
            serde_json::from_str::<MarkerBehavior>(set_state).unwrap(),
            MarkerBehavior::SetTakeState {
                state: TakeState::Discarded
            }
        ));

        let promote = r#"{"kind":"promote-to-chapter"}"#;
        assert!(matches!(
            serde_json::from_str::<MarkerBehavior>(promote).unwrap(),
            MarkerBehavior::PromoteToChapter
        ));

        let note_anchor = r#"{"kind":"note-anchor","noteId":9}"#;
        assert!(matches!(
            serde_json::from_str::<MarkerBehavior>(note_anchor).unwrap(),
            MarkerBehavior::NoteAnchor { note_id: 9 }
        ));
    }

    /// A full `Marker` carrying `behavior: None` (the new variant, distinct from the field being
    /// absent) round-trips through the `Option<MarkerBehavior>` wrapper it's actually stored in.
    #[test]
    fn marker_with_explicit_none_behavior_round_trips_through_option_wrapper() {
        let m = Marker {
            id: 1,
            take_id: 1,
            position_ms: 0,
            marker_type: MarkerType::Flag,
            label: "bookmark".into(),
            behavior: Some(MarkerBehavior::None),
            color: None,
            created_at: "2026-05-26T00:00:00.000Z".into(),
            modified_at: "2026-05-26T00:00:00.000Z".into(),
        };
        let json = serde_json::to_string(&m).unwrap();
        let back: Marker = serde_json::from_str(&json).unwrap();
        assert!(matches!(back.behavior, Some(MarkerBehavior::None)));
    }
}
