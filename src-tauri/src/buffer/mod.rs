//! Ring Buffer Module
//!
//! Provides a bounded ring buffer for storing H.264 GOPs (Group of Pictures).
//! The buffer automatically discards old GOPs when full, maintaining a sliding
//! window of the most recent video data.

mod ring_buffer;

pub use ring_buffer::RingBuffer;

use crate::video::Gop;
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

/// Configuration for the ring buffer
#[derive(Debug, Clone)]
pub struct BufferConfig {
    /// Maximum duration to keep in buffer
    pub max_duration: Duration,

    /// Maximum memory usage in bytes
    pub max_memory_bytes: usize,
}

impl Default for BufferConfig {
    fn default() -> Self {
        Self {
            max_duration: Duration::from_secs(30),
            max_memory_bytes: 100 * 1024 * 1024, // 100 MB
        }
    }
}

/// Summary of a single GOP for timeline display (no frame data cloned)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GopSummary {
    pub index: usize,
    /// Immutable global ingest identity. Unlike `index`, this survives front eviction.
    #[serde(default)]
    pub seq: u64,
    pub pts_ms: u64,
    pub duration_ms: u64,
    pub size_bytes: usize,
    pub video_frames: usize,
    pub audio_frames: usize,
    /// Whether this segment is excluded by the edit decision list
    #[serde(default)]
    pub is_excluded: bool,
}

/// Ingest-time codec evidence for one finalized AVC/AAC pair state.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CodecEpoch {
    pub epoch_id: u32,
    pub avc_sha256: Option<String>,
    pub aac_sha256: Option<String>,
    pub avc_b64: Option<String>,
    pub aac_b64: Option<String>,
    pub pair_sha256: String,
}

impl CodecEpoch {
    pub fn from_headers(epoch_id: u32, avc: Option<&[u8]>, aac: Option<&[u8]>) -> Self {
        fn member_hash(bytes: Option<&[u8]>) -> Option<String> {
            bytes.map(|value| format!("{:x}", Sha256::digest(value)))
        }

        fn update_pair(hasher: &mut Sha256, tag: &[u8], bytes: Option<&[u8]>) {
            hasher.update((tag.len() as u32).to_le_bytes());
            hasher.update(tag);
            match bytes {
                Some(value) => {
                    hasher.update([1]);
                    hasher.update((value.len() as u64).to_le_bytes());
                    hasher.update(value);
                }
                None => hasher.update([0]),
            }
        }

        let mut pair = Sha256::new();
        pair.update(b"retakeforge-codec-epoch-v1");
        update_pair(&mut pair, b"avc", avc);
        update_pair(&mut pair, b"aac", aac);
        let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);

        Self {
            epoch_id,
            avc_sha256: member_hash(avc),
            aac_sha256: member_hash(aac),
            avc_b64: avc.map(encode),
            aac_b64: aac.map(encode),
            pair_sha256: format!("{:x}", pair.finalize()),
        }
    }

    pub fn header_bytes(&self) -> Option<(Option<Vec<u8>>, Option<Vec<u8>>)> {
        let decode = |encoded: &Option<String>| {
            encoded
                .as_ref()
                .and_then(|value| base64::engine::general_purpose::STANDARD.decode(value).ok())
        };
        let avc = decode(&self.avc_b64);
        let aac = decode(&self.aac_b64);
        let rebuilt = Self::from_headers(self.epoch_id, avc.as_deref(), aac.as_deref());
        (rebuilt == *self).then_some((avc, aac))
    }
}

/// Persistent identity of one media source session.
///
/// Minted once per process from OS entropy and stamped on every ring row, every pushed-GOP
/// event, and the spool sidecar written by that process. A `Seq` only names a position inside
/// one source; after a restart the numeric seq space restarts while the source id does not, so a
/// take bound to `(source_id, seq range)` can never be served by a later session's media even
/// when codec headers and PTS coincide. This is distinct from `TakeMediaRevision.media_generation`
/// (a per-take ownership revision) and from the runtime-only ring clear-buffer generation counter.
///
/// Zero is reserved as "no identity" and is never minted or accepted on the wire.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceId(u128);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceIdError {
    /// The OS entropy source failed. Callers must fail rather than fall back to a default or
    /// reused id: a colliding identity would silently authorize the wrong media.
    EntropyUnavailable(String),
    /// A persisted id string is not 32 lowercase hex digits or decodes to the reserved zero.
    Malformed(String),
}

impl std::fmt::Display for SourceIdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EntropyUnavailable(message) => {
                write!(
                    f,
                    "OS entropy unavailable for media source identity: {message}"
                )
            }
            Self::Malformed(value) => write!(f, "malformed media source id {value:?}"),
        }
    }
}

impl std::error::Error for SourceIdError {}

impl SourceId {
    /// The reserved zero identity. It is never minted, never persisted as a binding, and never
    /// matches any real row; it exists only so a comparison against "no proven source" can be
    /// expressed as a value that always fails.
    pub const UNPROVEN: SourceId = SourceId(0);

    /// Mint a fresh identity from OS entropy. Fails explicitly; never returns a default.
    pub fn mint() -> Result<Self, SourceIdError> {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes)
            .map_err(|error| SourceIdError::EntropyUnavailable(error.to_string()))?;
        let value = u128::from_be_bytes(bytes);
        if value == 0 {
            // Probability 2^-128, but a zero would alias "no identity". Fail rather than retry
            // silently so the failure mode stays observable.
            return Err(SourceIdError::EntropyUnavailable(
                "entropy returned the reserved zero identity".into(),
            ));
        }
        Ok(Self(value))
    }

    /// Test/fixture constructor. `value` must be nonzero.
    pub const fn from_u128(value: u128) -> Option<Self> {
        if value == 0 {
            None
        } else {
            Some(Self(value))
        }
    }

    /// Wire form: 32 lowercase hex digits.
    pub fn to_hex(self) -> String {
        format!("{:032x}", self.0)
    }

    pub fn parse_hex(value: &str) -> Result<Self, SourceIdError> {
        let malformed = || SourceIdError::Malformed(value.to_string());
        if value.len() != 32 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(malformed());
        }
        let parsed = u128::from_str_radix(value, 16).map_err(|_| malformed())?;
        Self::from_u128(parsed).ok_or_else(malformed)
    }
}

impl std::fmt::Debug for SourceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SourceId({})", self.to_hex())
    }
}

impl std::fmt::Display for SourceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl Serialize for SourceId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for SourceId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Self::parse_hex(&value).map_err(serde::de::Error::custom)
    }
}

/// Raw first/last frame timestamps (any frame kind) actually present in one GOP payload.
///
/// This is measured frame evidence, not `Gop.duration` arithmetic: `Gop.duration` also counts the
/// length of the last frame, while these bounds are the times at which frames begin, audio
/// included. `None` means the GOP holds no frames at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameBounds {
    pub first_ms: u32,
    pub last_ms: u32,
    /// Where the last picture and the last sound end, going by the frames before them. Without a
    /// frame to compare with, this is where they begin.
    pub picture_end_ms: u32,
    pub sound_end_ms: u32,
}

/// Collects `FrameBounds` frame by frame, so a reader can skip the payloads.
#[derive(Debug, Default)]
pub struct FrameBoundsMeter {
    span: Option<(u32, u32)>,
    /// First, last, last step and number of steps, for pictures and for sound.
    tracks: [Option<(u32, u32, u32, u32)>; 2],
}

impl FrameBoundsMeter {
    /// `payload` may be cut after two bytes. Only pictures and sound count.
    pub fn add(&mut self, is_video: bool, at: u32, payload: &[u8]) {
        if !crate::video::is_media_packet(is_video, payload) {
            return;
        }
        let (first, last) = self.span.unwrap_or((at, at));
        self.span = Some((first.min(at), last.max(at)));
        let track = &mut self.tracks[usize::from(!is_video)];
        *track = Some(match *track {
            None => (at, at, 0, 0),
            Some((first, last, _, steps)) => {
                (first, last.max(at), at.saturating_sub(last), steps + 1)
            }
        });
    }

    pub fn finish(self) -> Option<FrameBounds> {
        let (first_ms, last_ms) = self.span?;
        let [picture_end_ms, sound_end_ms] = self.tracks.map(|track| match track {
            None => first_ms,
            Some((_, last, _, 0)) => last,
            Some((first, last, step, steps)) => {
                let mean = (last.saturating_sub(first) + steps / 2) / steps;
                last.saturating_add(step.min(mean))
            }
        });
        Some(FrameBounds {
            first_ms,
            last_ms,
            picture_end_ms,
            sound_end_ms,
        })
    }
}

impl FrameBounds {
    pub fn of(gop: &Gop) -> Option<Self> {
        let mut meter = FrameBoundsMeter::default();
        for frame in &gop.frames {
            meter.add(frame.is_video, frame.timestamp_ms, &frame.data);
        }
        meter.finish()
    }
}

/// Evidence captured atomically with a ring insertion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GopIngestEvidence {
    pub generation: u64,
    pub epoch_id: u32,
}

/// Immutable publication evidence returned by the ring insertion critical section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PushedGop {
    pub seq: u64,
    pub generation: u64,
    pub epoch_id: u32,
    /// Source identity the row was committed under. Consumers bind takes from THIS value,
    /// never from whichever ring/spool happens to be active when the event is dequeued.
    pub source_id: SourceId,
}

/// A GOP paired with its immutable global ingest identity and evidence.
#[derive(Debug, Clone)]
pub struct SequencedGop {
    pub seq: u64,
    pub generation: u64,
    pub epoch_id: u32,
    pub source_id: SourceId,
    pub gop: Gop,
}

/// Timing and ingest evidence copied from one ring item without cloning media payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RingSnapshotEntry {
    pub seq: u64,
    pub generation: u64,
    pub epoch_id: u32,
    pub source_id: SourceId,
    pub pts: Duration,
    pub duration: Duration,
    /// Measured raw frame coverage (F3); `None` when the stored GOP has no frames.
    pub frame_bounds: Option<FrameBounds>,
}

/// One ring row observed under ONE read guard: identity, fence, timing, and the payload
/// projection requested by the caller all come from the same lock observation, so a
/// clear-and-reseed cannot interleave between the fence check and the payload copy (avoiding TOCTOU).
#[derive(Debug, Clone)]
pub struct RingObservation<T> {
    pub seq: u64,
    pub generation: u64,
    pub epoch_id: u32,
    pub source_id: SourceId,
    pub pts: Duration,
    pub duration: Duration,
    pub frame_bounds: Option<FrameBounds>,
    pub payload: T,
}

/// Exact ring evidence copied under one brief read lock.
///
/// Timing rows and the codec registry entries that prove their epochs must come from the same lock
/// snapshot. Looking up headers later could attach evidence from a different ingest state.
#[derive(Debug, Clone)]
pub struct RingRangeSnapshot {
    pub entries: Vec<RingSnapshotEntry>,
    pub codec_epochs: Vec<CodecEpoch>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RingSnapshotLockPoisoned;

/// Trait for buffer operations
pub trait GopBuffer: Send + Sync {
    /// Allocate the next global identity and return publication evidence from the same write lock.
    fn push_next(&self, gop: Gop) -> PushedGop {
        self.push_shared(gop).0
    }

    /// `push_next`, and the stored group itself. It is shared with the buffer, not copied.
    fn push_shared(&self, gop: Gop) -> (PushedGop, Arc<SequencedGop>);

    /// Return the generation and codec epoch stored at the push site.
    fn ingest_evidence(&self, seq: u64) -> Option<GopIngestEvidence>;

    /// Current clear-buffer generation.
    fn ingest_generation(&self) -> u64;

    /// Get current buffer duration
    fn duration(&self) -> Duration;

    /// Get number of GOPs in buffer
    fn len(&self) -> usize;

    /// Check if buffer is empty
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Rewind by specified duration, returning actual rewind amount
    fn rewind(&self, duration: Duration) -> Duration;

    /// Get all GOPs that should be kept (after any rewind)
    fn get_kept_gops(&self) -> Vec<Gop>;

    /// Clear the buffer
    fn clear(&self);

    /// Get memory usage in bytes
    fn memory_usage(&self) -> usize;

    /// Get summaries of all GOPs (metadata only, no frame data cloned)
    fn get_gop_summaries(&self) -> Vec<GopSummary>;

    /// Truncate buffer to keep only the first `keep_count` GOPs.
    /// Returns the total duration of removed GOPs.
    fn rewind_to_index(&self, keep_count: usize) -> Duration;

    /// Get GOPs for export, filtering out excluded segments
    fn get_exportable_gops(&self, excluded: &HashSet<u64>) -> Vec<Gop>;

    /// Get the first video frame (keyframe) data for a GOP identified by pts_ms.
    /// Returns None if no GOP with that PTS exists or has no video frames.
    fn get_keyframe_data(&self, pts_ms: u64) -> Option<Vec<u8>>;

    /// Store the AVC sequence header (SPS/PPS) for later use
    /// This header is needed for decoding and must be preserved even after rewind
    fn set_avc_sequence_header(&self, header: Vec<u8>);

    /// Get the stored AVC sequence header
    fn get_avc_sequence_header(&self) -> Option<Vec<u8>>;

    /// Store the AAC sequence header for later use
    fn set_aac_sequence_header(&self, header: Vec<u8>);

    /// Get the stored AAC sequence header
    fn get_aac_sequence_header(&self) -> Option<Vec<u8>>;
}
