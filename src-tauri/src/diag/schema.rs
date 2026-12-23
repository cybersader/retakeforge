use serde::{Deserialize, Serialize};

pub const DIAG_SCHEMA_VERSION: u32 = 1;
pub const CATEGORY_COUNT: usize = 11;
pub const MAX_WATCHED_TARGETS: usize = 16;
pub const MAX_FE_EVENTS_PER_BUNDLE: usize = 20_480;
pub const MAX_FE_RECTS_PER_BUNDLE: usize = 8_192;
pub const MAX_SYMPTOM_TAGS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum DiagLane {
    Sticky = 0,
    Stream = 1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum DiagCategory {
    RsGop = 0,
    RsDelay = 1,
    RsSave = 2,
    RsDisplay = 3,
    IpcDelay = 4,
    StateTransition = 5,
    UiAction = 6,
    FrameStrip = 7,
    LayoutRect = 8,
    InputPointer = 9,
    DiagMeta = 10,
}

impl DiagCategory {
    pub const ALL: [Self; CATEGORY_COUNT] = [
        Self::RsGop,
        Self::RsDelay,
        Self::RsSave,
        Self::RsDisplay,
        Self::IpcDelay,
        Self::StateTransition,
        Self::UiAction,
        Self::FrameStrip,
        Self::LayoutRect,
        Self::InputPointer,
        Self::DiagMeta,
    ];

    pub const fn as_index(self) -> usize {
        self as usize
    }

    pub const fn as_key(self) -> &'static str {
        match self {
            Self::RsGop => "rs/gop",
            Self::RsDelay => "rs/delay",
            Self::RsSave => "rs/save",
            Self::RsDisplay => "rs/display",
            Self::IpcDelay => "ipc/delay",
            Self::StateTransition => "state/transition",
            Self::UiAction => "ui/action",
            Self::FrameStrip => "frame/strip",
            Self::LayoutRect => "layout/rect",
            Self::InputPointer => "input/pointer",
            Self::DiagMeta => "diag/meta",
        }
    }

    pub const fn default_lane(self) -> DiagLane {
        match self {
            Self::RsSave
            | Self::RsDisplay
            | Self::StateTransition
            | Self::UiAction
            | Self::DiagMeta => DiagLane::Sticky,
            Self::RsGop
            | Self::RsDelay
            | Self::IpcDelay
            | Self::FrameStrip
            | Self::LayoutRect
            | Self::InputPointer => DiagLane::Stream,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum LauncherKind {
    Studio = 0,
    Replay = 1,
    BrowserSandbox = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum PlatformKind {
    Linux = 0,
    Windows = 1,
    Macos = 2,
    Other = 3,
}

impl PlatformKind {
    pub const fn current() -> Self {
        if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Macos
        } else {
            Self::Other
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum ArchKind {
    X86_64 = 0,
    Aarch64 = 1,
    Other = 2,
}

impl ArchKind {
    pub const fn current() -> Self {
        if cfg!(target_arch = "x86_64") {
            Self::X86_64
        } else if cfg!(target_arch = "aarch64") {
            Self::Aarch64
        } else {
            Self::Other
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum DiagEventKind {
    GopPushed = 0,
    GopDropped = 1,
    GopLag = 2,
    StreamStarted = 3,
    StreamStopped = 4,
    DelayTick = 5,
    DelayUnderrun = 6,
    DelayResync = 7,
    DelayModeChanged = 8,
    SaveRequested = 9,
    SaveCommitted = 10,
    SaveRetry = 11,
    SaveFailed = 12,
    DisplayVerifiedDesk = 13,
    DisplayMirrored = 14,
    DisplayRevoked = 15,
    IpcStep = 16,
    IpcRejected = 17,
    PressureShed = 18,
    FreezeTaken = 19,
    BundleExported = 20,
    PanicRecorded = 21,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum DiagOutcome {
    Ok = 0,
    Warn = 1,
    Rejected = 2,
    Error = 3,
    Shed = 4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum IdDomain {
    None = 0,
    Session = 1,
    Take = 2,
    Reader = 3,
    Source = 4,
}

impl IdDomain {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Session => "session",
            Self::Take => "take",
            Self::Reader => "reader",
            Self::Source => "source",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiagEvent {
    pub node_us: u64,
    pub entity_raw_id: u64,
    pub metric_a: i64,
    pub metric_b: i64,
    pub metric_c: u32,
    pub flags: u32,
    pub category: DiagCategory,
    pub lane: DiagLane,
    pub kind: DiagEventKind,
    pub outcome: DiagOutcome,
    pub entity_domain: IdDomain,
}

const _: () = assert!(std::mem::size_of::<DiagEvent>() <= 64);

impl DiagEvent {
    pub const fn new(category: DiagCategory, kind: DiagEventKind) -> Self {
        Self {
            node_us: 0,
            entity_raw_id: 0,
            metric_a: 0,
            metric_b: 0,
            metric_c: 0,
            flags: 0,
            category,
            lane: category.default_lane(),
            kind,
            outcome: DiagOutcome::Ok,
            entity_domain: IdDomain::None,
        }
    }

    pub const fn with_lane(mut self, lane: DiagLane) -> Self {
        self.lane = lane;
        self
    }

    pub const fn with_outcome(mut self, outcome: DiagOutcome) -> Self {
        self.outcome = outcome;
        if matches!(outcome, DiagOutcome::Error | DiagOutcome::Rejected) {
            self.lane = DiagLane::Sticky;
        }
        self
    }

    pub const fn with_entity(mut self, domain: IdDomain, raw_id: u64) -> Self {
        self.entity_domain = domain;
        self.entity_raw_id = raw_id;
        self
    }

    pub const fn with_metrics(mut self, a: i64, b: i64, c: u32) -> Self {
        self.metric_a = a;
        self.metric_b = b;
        self.metric_c = c;
        self
    }

    pub const fn with_flags(mut self, flags: u32) -> Self {
        self.flags = flags;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SymptomTag {
    DockShift,
    RulerJolt,
    PlaybackStutter,
    SaveFailed,
    CameraLost,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WatchTarget {
    LbDock,
    LbSave,
    StripCanvas,
    LbBadge,
    RfLiveInset,
    LbTray,
    LbDrawer,
    RfSaveReceipt,
    RfCaptureSlate,
    LibraryHeader,
    StudioTopbar,
    StudioStage,
    StudioBanner,
    IssueSheet,
    Viewport,
    OtherWatched,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomRole {
    Region,
    Group,
    Button,
    Slider,
    Canvas,
    Status,
    Dialog,
    Alert,
    Main,
    Aside,
    Header,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeEventKind {
    StripFrame,
    WallObserve,
    PointerDown,
    PointerMove,
    PointerUp,
    WheelScrub,
    KeyAction,
    UiClick,
    ModeTransition,
    StatusTransition,
    IpcRequest,
    IpcReply,
    IpcError,
    ClockSync,
    SurfaceChange,
    SheetOpened,
    SheetRevoked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClockSyncMode {
    TauriMinRtt,
    BrowserLocal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeClockSyncSummary {
    pub mode: ClockSyncMode,
    pub offset_us: i64,
    pub min_rtt_us: u64,
    pub sample_count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeEventRecord {
    pub node_us: u64,
    pub lane: DiagLane,
    pub category: DiagCategory,
    pub kind: FeEventKind,
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub flags: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeRectRecord {
    pub node_us: u64,
    pub target: WatchTarget,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub dx: f32,
    pub dy: f32,
    pub dpr_x100: u16,
    pub visible: bool,
    pub inert: bool,
    pub shifted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DomSkeletonNode {
    pub target: WatchTarget,
    pub role: DomRole,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub visible: bool,
    pub inert: bool,
    pub clipped: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DomSkeletonPayload {
    pub viewport_w: u32,
    pub viewport_h: u32,
    pub dpr_x100: u16,
    pub captured_node_us: u64,
    pub nodes: Vec<DomSkeletonNode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeDroppedCounts {
    pub frame_strip: u64,
    pub layout_rect: u64,
    pub input_pointer: u64,
    pub ui_action: u64,
    pub state_transition: u64,
    pub ipc_delay: u64,
    pub diag_meta: u64,
}

impl Default for FeDroppedCounts {
    fn default() -> Self {
        Self {
            frame_strip: 0,
            layout_rect: 0,
            input_pointer: 0,
            ui_action: 0,
            state_transition: 0,
            ipc_delay: 0,
            diag_meta: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeBundleInput {
    pub clock_sync: FeClockSyncSummary,
    pub events: Vec<FeEventRecord>,
    pub rects: Vec<FeRectRecord>,
    pub skeleton: DomSkeletonPayload,
    pub symptoms: Vec<SymptomTag>,
    #[serde(default)]
    pub dropped: FeDroppedCounts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagBlockReason {
    MirroredDisplay,
    Denied,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DiagFreezeReply {
    Frozen {
        freeze_id: u64,
        launcher: LauncherKind,
        platform: PlatformKind,
        arch: ArchKind,
        app_version: String,
        captured_day: String,
        captured_node_us: u64,
        window_ms: u64,
        rust_event_count: usize,
        rust_sticky_count: usize,
        rust_stream_count: usize,
        rust_ndjson: String,
        rust_bytes: usize,
        dropped_total: u64,
        dropped_by_category: std::collections::BTreeMap<String, u64>,
        stream_shed_active: bool,
        recovered_mirrored: bool,
    },
    Blocked {
        reason: DiagBlockReason,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DiagExportReply {
    Exported {
        bundle_name: String,
        relative_path: String,
        total_events: usize,
        total_bytes: usize,
        file_count: usize,
    },
    Blocked {
        reason: DiagBlockReason,
    },
    Error {
        code: DiagExportErrorCode,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagExportErrorCode {
    InvalidFreezeId,
    ValidationFailed,
    IoFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagClockReply {
    pub node_us: u64,
    pub clock_epoch_id: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diag_event_fits_in_64_bytes_and_is_copy() {
        fn assert_copy<T: Copy>() {}
        assert_copy::<DiagEvent>();
        assert!(std::mem::size_of::<DiagEvent>() <= 64);
    }

    #[test]
    fn fe_bundle_input_rejects_unknown_fields_at_deserialization() {
        let malicious = serde_json::json!({
            "clock_sync": { "mode": "tauri_min_rtt", "offset_us": 0, "min_rtt_us": 100, "sample_count": 5 },
            "events": [{
                "node_us": 1000,
                "lane": "stream",
                "category": "ui_action",
                "kind": "ui_click",
                "a": 1, "b": 0, "c": 0, "d": 0, "flags": 0,
                "raw_note": "105B by alice_diver /home/alice/Videos/dive.mp4"
            }],
            "rects": [],
            "skeleton": { "viewport_w": 1920, "viewport_h": 1080, "dpr_x100": 100, "captured_node_us": 1000, "nodes": [] },
            "symptoms": []
        });
        let parsed: Result<FeBundleInput, _> = serde_json::from_value(malicious);
        assert!(parsed.is_err());
    }
}
