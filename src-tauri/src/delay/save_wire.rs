//! Save v1. The intent is stable across plan renewals and client retries.
use super::wire;
use crate::rtmp::dvr::AudioOrigin;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAX_DURATION_MS: u64 = 12_000;
pub const MAX_CONCURRENT: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceMode {
    LiveDelay,
    LookBack,
}

// A nonce or a padded plan counter is not a SourceId (zero is valid hex).
fn hex32<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    if s.len() != 32
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        return Err(serde::de::Error::custom("invalid hex identifier"));
    }
    Ok(s)
}

/// `ContinuityFence::run` as text: three canonical numbers.
pub(super) fn run<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    let canonical = |part: &str| part.parse::<u64>().is_ok_and(|n| n.to_string() == part);
    if s.split(':').count() != 3 || !s.split(':').all(canonical) {
        return Err(serde::de::Error::custom("invalid stream run"));
    }
    Ok(s)
}
pub(super) fn some_run<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    run(d).map(Some)
}

/// The identity of one press. A Save that names its run of the stream has its own recipe, so the run
/// cannot be changed or left out later.
pub(super) fn operation_id(
    nonce: &str,
    station_id: &str,
    session_id: &str,
    source_id: &str,
    run: Option<&str>,
    start_ms: u64,
    end_ms: u64,
) -> String {
    let (version, run) = run.map_or((1, String::new()), |run| (2, format!("{run}\n")));
    let preimage = format!(
        "retakeforge.save.v{version}\n{nonce}\n{station_id}\n{session_id}\n{source_id}\n{run}{start_ms}\n{end_ms}\n"
    );
    format!("{:x}", Sha256::digest(preimage.as_bytes()))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct Intent {
    #[serde(deserialize_with = "wire::digest")]
    pub operation_id: String,
    #[serde(deserialize_with = "hex32")]
    pub nonce: String,
    #[serde(deserialize_with = "wire::station")]
    pub station_id: String,
    #[serde(deserialize_with = "wire::session")]
    pub session_id: String,
    #[serde(deserialize_with = "wire::session")]
    pub source_id: String,
    /// Set for a Save from a phone, which can arrive after the stream has started again.
    #[serde(
        default,
        deserialize_with = "some_run",
        skip_serializing_if = "Option::is_none"
    )]
    pub run: Option<String>,
    #[serde(deserialize_with = "wire::ms")]
    pub start_ms: u64,
    #[serde(deserialize_with = "wire::ms")]
    pub end_ms: u64,
    pub source_mode: SourceMode,
    #[serde(with = "wire::decimal")]
    pub revision: u64,
    #[serde(deserialize_with = "wire::session")]
    pub plan_id: String,
}
wire::object_only!(Intent);

impl Intent {
    pub fn canonical_id(&self) -> String {
        operation_id(
            &self.nonce,
            &self.station_id,
            &self.session_id,
            &self.source_id,
            self.run.as_deref(),
            self.start_ms,
            self.end_ms,
        )
    }
    pub fn valid(&self) -> bool {
        (1_000..=MAX_DURATION_MS).contains(&self.end_ms.saturating_sub(self.start_ms))
            && self.canonical_id() == self.operation_id
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    remote = "Self",
    tag = "op",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Request {
    Describe {},
    Save(Intent),
    Status {
        #[serde(deserialize_with = "wire::digest")]
        operation_id: String,
    },
}
wire::object_only!(Request);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Disabled {
    NotPilot,
    LibraryUnconfigured,
    LibraryInvalid,
    LibraryTemporary,
    LibraryLinked,
    LibrarySynced,
    LibraryInUse,
    PlatformUnsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    Expired,
    NotReady,
    Busy,
    InvalidRange,
    StaleSession,
    DiskFull,
    StorageError,
    AudioUnsupported,
    TimingUnsupported,
}
impl Code {
    pub fn reject(self) -> Reply {
        self.bounds(None, None)
    }
    pub fn bounds(self, earliest_ms: Option<u64>, wall_ms: Option<u64>) -> Reply {
        use Code::*;
        let message = match self {
            Expired => "That range has left the delay buffer.",
            NotReady => "Both tracks must clear the delay boundary first.",
            Busy => "Save is busy. Retry the same request.",
            InvalidRange => "The Save range or operation ID is invalid.",
            StaleSession => "The source or playback plan changed.",
            DiskFull => "Nothing was saved because the drive is full. Free up space and try again.",
            StorageError => "The local library could not verify this Save.",
            AudioUnsupported => "Save requires paired 48 kHz stereo AAC-LC.",
            TimingUnsupported => "This media cannot be copied with verified timing.",
        };
        Reply::Rejected {
            code: self,
            message: message.into(),
            earliest_ms,
            wall_ms,
        }
    }
}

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
    },
    Ready {
        #[serde(deserialize_with = "wire::ms")]
        default_duration_ms: u64,
        #[serde(deserialize_with = "wire::ms")]
        max_duration_ms: u64,
        max_concurrent: u32,
        active_saves: u32,
        library_ready: bool,
    },
    Saved {
        #[serde(deserialize_with = "wire::digest")]
        operation_id: String,
        #[serde(deserialize_with = "hex32")]
        take_id: String,
        #[serde(deserialize_with = "wire::digest")]
        object_sha256: String,
        #[serde(deserialize_with = "wire::ms")]
        requested_start_ms: u64,
        #[serde(deserialize_with = "wire::ms")]
        requested_end_ms: u64,
        #[serde(deserialize_with = "wire::ms")]
        actual_start_ms: u64,
        #[serde(deserialize_with = "wire::ms")]
        actual_end_ms: u64,
        #[serde(deserialize_with = "wire::ms")]
        duration_ms: u64,
        #[serde(with = "wire::decimal")]
        bytes: u64,
        audio_origin: AudioOrigin,
        reused: bool,
    },
    InProgress {
        #[serde(deserialize_with = "wire::digest")]
        operation_id: String,
    },
    NotFound {
        #[serde(deserialize_with = "wire::digest")]
        operation_id: String,
    },
    Rejected {
        code: Code,
        message: String,
        #[serde(deserialize_with = "wire::nullable_ms")]
        earliest_ms: Option<u64>,
        #[serde(deserialize_with = "wire::nullable_ms")]
        wall_ms: Option<u64>,
    },
}
wire::object_only!(Reply);
