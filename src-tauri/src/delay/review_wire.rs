//! Private Review v1. A Take ID is not authority to read media.
use super::{save_wire::Disabled, wire};
use crate::rtmp::dvr::AudioOrigin;
use serde::{Deserialize, Serialize};

pub const MIN_TRIM_MS: u64 = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    remote = "Self",
    tag = "op",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Request {
    Describe {},
    List {},
    OpenMedia {
        #[serde(deserialize_with = "wire::session")]
        take_id: String,
    },
    CloseMedia {},
    SetTrim {
        #[serde(deserialize_with = "wire::session")]
        take_id: String,
        #[serde(with = "wire::decimal")]
        expected_revision: u64,
        #[serde(deserialize_with = "wire::ms")]
        trim_start_ms: u64,
        #[serde(deserialize_with = "wire::ms")]
        trim_end_ms: u64,
    },
    ResetTrim {
        #[serde(deserialize_with = "wire::session")]
        take_id: String,
        #[serde(with = "wire::decimal")]
        expected_revision: u64,
    },
    PrepareExport {
        #[serde(deserialize_with = "wire::session")]
        take_id: String,
        #[serde(with = "wire::decimal")]
        expected_revision: u64,
    },
    ConfirmExport {
        #[serde(deserialize_with = "wire::session")]
        release_token: String,
        #[serde(deserialize_with = "wire::session")]
        take_id: String,
        #[serde(with = "wire::decimal")]
        expected_revision: u64,
        consent_confirmed: bool,
    },
    CancelExport {},
    OpenExportFolder {},
}
wire::object_only!(Request);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockCode {
    MirroredDisplay,
    TvOnlyScreen,
    PlaybackActive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    MirroredDisplay,
    TvOnlyScreen,
    PlaybackActive,
    NotReady,
    NotFound,
    InvalidRange,
    StaleRevision,
    Busy,
    DiskFull,
    StorageError,
    Denied,
    ConsentRequired,
    StaleRelease,
    ExportUnavailable,
    ExportUncertain,
}

impl Code {
    fn message(self) -> String {
        match self {
            Self::MirroredDisplay => "Private review is unavailable on the mirrored display.",
            Self::TvOnlyScreen => {
                "Saved clips are closed because a TV is the only screen of this computer."
            }
            Self::PlaybackActive => "Stop playback before opening private review.",
            Self::NotReady => "The local library is starting up.",
            Self::NotFound => "This Take was not found.",
            Self::InvalidRange => "Keep at least 500 ms within the original Take.",
            Self::StaleRevision => "This trim has changed. Reload the Take and try again.",
            Self::Busy => "Review is busy. Try again shortly.",
            Self::DiskFull => "The drive is full. Free up space and try again.",
            Self::StorageError => "The local library could not verify or save this Take.",
            Self::ConsentRequired => {
                "Confirm that you want to export a copy before releasing this Take."
            }
            Self::StaleRelease => {
                "This export confirmation expired or changed. Start export again."
            }
            Self::ExportUnavailable => "The local export folder is unavailable on this computer.",
            Self::ExportUncertain => {
                "A copy may already exist in the exports folder. Check there before exporting again."
            }
            Self::Denied => "Private review is not available in this window.",
        }
        .into()
    }
    pub fn reject(self) -> Reply {
        tracing::warn!(name: "rf.review_refused", code=?self);
        Reply::Rejected {
            code: self,
            message: self.message(),
        }
    }
    pub fn refuse_describe(self, only_tv: bool) -> Reply {
        let code = match self {
            Self::MirroredDisplay => BlockCode::MirroredDisplay,
            Self::TvOnlyScreen => BlockCode::TvOnlyScreen,
            Self::PlaybackActive => BlockCode::PlaybackActive,
            _ => return self.reject(),
        };
        Reply::Blocked {
            code,
            message: self.message(),
            only_tv,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipProblem {
    Missing,
    Damaged,
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct BrokenTakeDto {
    #[serde(deserialize_with = "wire::session")]
    pub take_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at_utc: Option<String>,
    pub problem: ClipProblem,
}
wire::object_only!(BrokenTakeDto);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct ReviewTakeDto {
    #[serde(deserialize_with = "wire::session")]
    pub take_id: String,
    pub created_at_utc: String,
    #[serde(deserialize_with = "wire::ms")]
    pub duration_ms: u64,
    #[serde(with = "wire::decimal")]
    pub bytes: u64,
    pub audio_origin: AudioOrigin,
    #[serde(deserialize_with = "wire::ms")]
    pub trim_start_ms: u64,
    #[serde(deserialize_with = "wire::ms")]
    pub trim_end_ms: u64,
    pub trimmed: bool,
    #[serde(with = "wire::decimal")]
    pub trim_revision: u64,
    pub release_authorized: bool,
    pub release_count: u32,
}
wire::object_only!(ReviewTakeDto);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    remote = "Self",
    tag = "kind",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Reply {
    Disabled {
        reason: Disabled,
        only_tv: bool,
    },
    Blocked {
        code: BlockCode,
        message: String,
        /// A TV is the only screen, whatever else blocks the clips.
        only_tv: bool,
    },
    Ready {
        saved_count: u32,
        #[serde(deserialize_with = "wire::ms")]
        min_trim_ms: u64,
        library_ready: bool,
        only_tv: bool,
    },
    Takes {
        takes: Vec<ReviewTakeDto>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        broken: Vec<BrokenTakeDto>,
    },
    MediaGrant {
        #[serde(deserialize_with = "wire::session")]
        take_id: String,
        #[serde(deserialize_with = "wire::session")]
        media_token: String,
        #[serde(with = "wire::decimal")]
        bytes: u64,
        #[serde(deserialize_with = "wire::ms")]
        duration_ms: u64,
    },
    Closed {},
    Trimmed {
        take: ReviewTakeDto,
    },
    ExportPrepared {
        #[serde(deserialize_with = "wire::session")]
        release_token: String,
        #[serde(deserialize_with = "wire::session")]
        take_id: String,
        #[serde(with = "wire::decimal")]
        trim_revision: u64,
        #[serde(deserialize_with = "wire::ms")]
        trim_start_ms: u64,
        #[serde(deserialize_with = "wire::ms")]
        trim_end_ms: u64,
        #[serde(deserialize_with = "wire::ms")]
        duration_ms: u64,
        #[serde(deserialize_with = "wire::ms")]
        original_duration_ms: u64,
        trimmed: bool,
        audio_origin: AudioOrigin,
        suggested_filename: String,
        export_location: String,
    },
    Exported {
        #[serde(deserialize_with = "wire::session")]
        release_id: String,
        take: ReviewTakeDto,
        filename: String,
        #[serde(with = "wire::decimal")]
        exported_bytes: u64,
        #[serde(deserialize_with = "wire::ms")]
        exported_duration_ms: u64,
        #[serde(deserialize_with = "wire::ms")]
        trim_start_ms: u64,
        #[serde(deserialize_with = "wire::ms")]
        trim_end_ms: u64,
        confirmed_at_utc: String,
    },
    ExportCancelled {},
    ExportFolderOpened {},
    Rejected {
        code: Code,
        message: String,
    },
}
wire::object_only!(Reply);
