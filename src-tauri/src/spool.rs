//! GOP disk spool providing full-recording retention for project export.
//!
//! The binary payload remains the original backward-compatible v1 format:
//!   [u64 seq][u64 pts_us][u64 dts_us][u64 duration_us][u32 nframes]
//!   then per frame: [u8 is_video][u32 timestamp_ms][u32 len][len bytes]
//!
//! Codec epoch evidence is stored in the versioned `<spool>.codec.json` side index instead of
//! changing payload framing. A v1 payload with no v2 assignment reads with epoch `None`; existing
//! files are never rewritten.

use crate::buffer::{CodecEpoch, FrameBounds, FrameBoundsMeter, SourceId};
use crate::video::{Gop, MediaFrame};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Cooperative interruption poll threaded through snapshot reads. Returning an error
/// (conventionally `io::ErrorKind::Interrupted`) aborts the read at the next record or frame-batch
/// boundary; every handle and gate is released by RAII on the way out.
pub type ReadCheckpoint<'a> = &'a dyn Fn() -> io::Result<()>;

/// Checkpoint that never interrupts (existing callers that have no cancellation source).
pub fn no_checkpoint() -> io::Result<()> {
    Ok(())
}

/// Frames scanned between two checkpoint polls inside one record, so a very large record still
/// observes cancellation at a bounded interval.
const CHECKPOINT_FRAME_INTERVAL: u64 = 256;

/// Bounded attempts at a unique session file name when the same source identity creates more
/// than one session inside one second.
const SESSION_NAME_ATTEMPTS: u32 = 64;

/// Positioned read that neither uses nor moves the handle's shared file offset. The snapshot
/// handle is a duplicate of the writer's descriptor (same inode by construction), so the writer's
/// append position must never be disturbed by a reader.
fn read_at(file: &File, offset: u64, buf: &mut [u8]) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_exact_at(buf, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut filled = 0usize;
        while filled < buf.len() {
            let position = offset.checked_add(filled as u64).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "read offset overflow")
            })?;
            let n = file.seek_read(&mut buf[filled..], position)?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "spool payload ended before the captured record boundary",
                ));
            }
            filled += n;
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (file, offset, buf);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "positioned spool reads are implemented for unix and windows only",
        ))
    }
}

fn write_at(file: &File, offset: u64, bytes: &[u8]) -> io::Result<usize> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::write_at(file, bytes, offset);
    #[cfg(windows)]
    return std::os::windows::fs::FileExt::seek_write(file, bytes, offset);
    #[cfg(not(any(unix, windows)))]
    {
        let mut file = file;
        file.seek(SeekFrom::Start(offset))?;
        file.write(bytes)
    }
}

const CODEC_SIDECAR_VERSION: u32 = 2;
const SWEEP_TOMBSTONE_FILE: &str = "swept-spools.json";
const MAX_SWEEP_TOMBSTONES: usize = 200;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SeqRange {
    pub first_seq: u64,
    pub last_seq: u64,
}

impl SeqRange {
    pub fn new(first_seq: u64, last_seq: u64) -> Option<Self> {
        (first_seq <= last_seq).then_some(Self {
            first_seq,
            last_seq,
        })
    }

    pub fn intersects(self, other: Self) -> bool {
        self.first_seq <= other.last_seq && other.first_seq <= self.last_seq
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        Self::new(
            self.first_seq.max(other.first_seq),
            self.last_seq.min(other.last_seq),
        )
    }
}

pub fn merge_seq_ranges(mut ranges: Vec<SeqRange>) -> Vec<SeqRange> {
    ranges.sort_by_key(|range| (range.first_seq, range.last_seq));
    let mut merged: Vec<SeqRange> = Vec::with_capacity(ranges.len());
    for range in ranges {
        if let Some(last) = merged.last_mut() {
            if range.first_seq <= last.last_seq.saturating_add(1) {
                last.last_seq = last.last_seq.max(range.last_seq);
                continue;
            }
        }
        merged.push(range);
    }
    merged
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct SweptSpoolTombstone {
    spool_identity: String,
    deleted_at_epoch_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    known_seq_coverage: Option<Vec<SeqRange>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweptSpoolEvidence {
    pub spool_identity: String,
    pub covered_ranges: Vec<SeqRange>,
}

/// Codec assignments are checkpointed coarsely so steady-state GOP append remains O(1).
/// A crash before the next checkpoint leaves the end of the payload without a range. Which epoch it
/// belongs to is known from `CodecSidecarV2::follows`.
const SIDECAR_CHECKPOINT_GOPS: u64 = 64;
const SIDECAR_CHECKPOINT_INTERVAL: Duration = Duration::from_secs(30);
/// So many changes of the settings between two checkpoints are written at once. An encoder that changes
/// them with every group must not cost a write for each.
const CHANGES_AT_ONCE: u32 = 3;
const CODEC_EPOCH_WARNING_THRESHOLD: usize = 256;

#[derive(Debug, Clone)]
struct SpoolIndexEntry {
    seq: u64,
    offset: u64,
    epoch_id: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SpoolSnapshotEntry {
    seq: u64,
    offset: u64,
    end_offset: u64,
    epoch_id: Option<u32>,
}

/// Immutable read authority captured while the owning spool mutex is held briefly.
///
/// Every record end is capped by `committed_len`. A later append can grow the file but cannot make
/// this snapshot authorize reads from the new tail.
///
/// Payload binding: the snapshot carries a duplicate of the writer's own open descriptor,
/// taken at capture time. Reads go through that handle with positioned I/O and never reopen the
/// path, so replacing, renaming, or recreating the path after capture cannot substitute foreign
/// bytes: the handle keeps naming the inode that held the captured records. The residual exposure
/// is a foreign writer truncating or overwriting that same inode in place, which RetakeForge never
/// does (creation is exclusive, existing records are immutable, only append is allowed); an
/// in-place shrink is caught by the length check at `open_reader`, and an in-place overwrite is
/// caught by the seq header + record bounds checks of each read.
#[derive(Debug, Clone)]
pub struct SpoolReadSnapshot {
    path: PathBuf,
    /// Duplicate of the owning spool's payload descriptor (see the type docs).
    payload: Arc<File>,
    committed_len: u64,
    entries: Vec<SpoolSnapshotEntry>,
    /// Seq to `entries` position, so per-seq lookups in a loop stay O(1) instead of O(n^2) over
    /// the captured range. First occurrence wins, matching the scan it replaced.
    index_by_seq: HashMap<u64, usize>,
    codec_epochs: Vec<CodecEpoch>,
    /// Persisted source-session identity from the sidecar. `None` indicates a legacy spool
    /// with no provenance proof, so takes cannot be authorized against it.
    source_id: Option<SourceId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpoolGopTiming {
    pub seq: u64,
    pub epoch_id: Option<u32>,
    pub pts: Duration,
    pub duration: Duration,
    /// Measured first/last frame timestamps actually stored in the record (F3 raw coverage);
    /// `None` when the record holds no frames.
    pub frame_bounds: Option<FrameBounds>,
}

/// Audio-only projection of one spool record: video payloads are skipped on disk, never read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpoolAudioRecord {
    pub timing: SpoolGopTiming,
    pub audio_frames: Vec<MediaFrame>,
}

pub struct GopSpool {
    path: PathBuf,
    file: File,
    /// Duplicate of the writer's descriptor (same inode), handed to every `SpoolReadSnapshot` so
    /// snapshot reads are bound to the payload that was actually written, not to the path.
    payload: Arc<File>,
    /// New records must append strictly increasing.
    index: Vec<SpoolIndexEntry>,
    /// False when `open` discovers a legacy malformed ordering. Reads remain available so callers
    /// can recover the numeric high-water mark, but further appends are rejected.
    append_order_valid: bool,
    /// A write failed part way, or `open` found the rest of such a write. What is in the index stays
    /// readable, and nothing is ever written behind it: recording goes on in a new file.
    append_closed: bool,
    /// The highest group that the payload or the sidecar names, also behind a damaged place.
    highest_known: Option<u64>,
    bytes: u64,
    /// Memoized validated sidecar. Per-GOP assignment mutates only its tail range in memory.
    codec_memo: Option<CodecSidecarV2>,
    sidecar_dirty: bool,
    /// Whether this spool has completed its first durable sidecar snapshot.
    sidecar_persisted: bool,
    /// A failed checkpoint is retried at the next persistence opportunity.
    checkpoint_retry_pending: bool,
    gops_since_sidecar_checkpoint: u64,
    changes_since_checkpoint: u32,
    last_sidecar_checkpoint: Instant,
    /// Suppresses repeated diagnostics for pathological codec-header churn.
    large_registry_warned: bool,
    /// True only when the sidecar read at `open` was a pre-v2 document. See
    /// `sidecar_document_is_legacy`: it is the sole proof that lets an unassigned record resolve
    /// to epoch zero. A spool created by this build is never legacy.
    legacy_epoch_zero_authorized: bool,
    /// Source-session identity this spool accepts payloads from. Minted and persisted durably at
    /// `create` BEFORE any payload; read back from the sidecar at `open`. `None` only for legacy
    /// spools, which therefore reject evidenced appends and can never prove a take's media.
    source_id: Option<SourceId>,
    #[cfg(test)]
    sidecar_operations: SidecarOperationCounts,
    /// Tests: the disk is full after this many more payload bytes.
    #[cfg(test)]
    pub(crate) room: Option<usize>,
}

/// Writes one record at the place where the index expects it. Readers share the handle, and on
/// Windows a read at an offset moves its position, so the position of the handle means nothing.
struct RecordSink<'a> {
    file: &'a File,
    offset: u64,
    /// Tests: a full disk takes a part of a write and refuses the rest.
    #[cfg(test)]
    room: &'a mut Option<usize>,
}

impl Write for RecordSink<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        #[cfg(test)]
        let bytes = match self.room.as_ref() {
            Some(0) if !bytes.is_empty() => {
                return Err(io::Error::from_raw_os_error(crate::recording::DISK_FULL));
            }
            Some(room) => &bytes[..bytes.len().min(*room)],
            None => bytes,
        };
        let written = write_at(self.file, self.offset, bytes)?;
        self.offset += written as u64;
        #[cfg(test)]
        if let Some(room) = self.room.as_mut() {
            *room -= written;
        }
        Ok(written)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct SidecarOperationCounts {
    epoch_slot_lookups: u64,
    range_tail_checks: u64,
    checkpoint_checks: u64,
    checkpoint_writes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct CodecEpochRange {
    first_seq: u64,
    last_seq: u64,
    epoch_id: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct CodecSidecarV2 {
    version: u32,
    /// Rollback bridge for the pre-v2 parser. These mirror epoch zero on every write.
    #[serde(rename = "avc_seq_b64", default)]
    avc_seq_b64: Option<String>,
    #[serde(rename = "aac_seq_b64", default)]
    aac_seq_b64: Option<String>,
    epochs: Vec<CodecEpoch>,
    #[serde(default)]
    ranges: Vec<CodecEpochRange>,
    /// Source-session identity. Additive: older sidecars without it read back as `None`
    /// and remain unproven, while a malformed value fails the sidecar read fail-closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_session_id: Option<SourceId>,
    /// Every group from here on belongs to this epoch, until a range says otherwise. It is written
    /// before the first group of an epoch, so a crash cannot leave a group that nobody can assign.
    /// Older sidecars do not have it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    follows: Option<FollowingEpoch>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct FollowingEpoch {
    from_seq: u64,
    epoch_id: u32,
}

impl CodecSidecarV2 {
    fn empty() -> Self {
        Self {
            version: CODEC_SIDECAR_VERSION,
            avc_seq_b64: None,
            aac_seq_b64: None,
            epochs: Vec::new(),
            ranges: Vec::new(),
            source_session_id: None,
            follows: None,
        }
    }

    fn refresh_legacy_epoch_zero(&mut self) {
        let epoch_zero = self.epochs.first();
        self.avc_seq_b64 = epoch_zero.and_then(|epoch| epoch.avc_b64.clone());
        self.aac_seq_b64 = epoch_zero.and_then(|epoch| epoch.aac_b64.clone());
    }

    fn validate(&self) -> io::Result<()> {
        if self.version != CODEC_SIDECAR_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported codec sidecar version {}", self.version),
            ));
        }
        for (index, epoch) in self.epochs.iter().enumerate() {
            if epoch.epoch_id != index as u32 || epoch.header_bytes().is_none() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid codec epoch at registry position {index}"),
                ));
            }
        }
        let expected_avc = self.epochs.first().and_then(|epoch| epoch.avc_b64.as_ref());
        let expected_aac = self.epochs.first().and_then(|epoch| epoch.aac_b64.as_ref());
        if self.avc_seq_b64.as_ref() != expected_avc || self.aac_seq_b64.as_ref() != expected_aac {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "legacy codec fields do not match epoch zero",
            ));
        }
        let mut previous_last = None;
        for range in &self.ranges {
            if range.first_seq > range.last_seq
                || previous_last.is_some_and(|last| range.first_seq <= last)
                || self
                    .epochs
                    .get(range.epoch_id as usize)
                    .is_none_or(|epoch| epoch.epoch_id != range.epoch_id)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid or overlapping codec epoch range",
                ));
            }
            previous_last = Some(range.last_seq);
        }
        Ok(())
    }

    /// Merge one exact epoch using its ID as a vector slot. Returns whether durable evidence changed.
    fn merge_epoch(&mut self, incoming: &CodecEpoch) -> io::Result<bool> {
        let (incoming_avc, incoming_aac) = incoming.header_bytes().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "incoming codec epoch hash mismatch",
            )
        })?;
        let slot = incoming.epoch_id as usize;
        let epoch_count = self.epochs.len();
        let changed = match self.epochs.get_mut(slot) {
            Some(existing) if existing.epoch_id == incoming.epoch_id => {
                let (existing_avc, existing_aac) = existing.header_bytes().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "stored codec epoch hash mismatch",
                    )
                })?;
                let merge_member = |name: &str,
                                    established: Option<Vec<u8>>,
                                    proposed: Option<Vec<u8>>|
                 -> io::Result<Option<Vec<u8>>> {
                    match (established, proposed) {
                        (Some(old), Some(new)) if old != new => Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!(
                                "codec epoch {} {name} bytes are already established",
                                incoming.epoch_id
                            ),
                        )),
                        (Some(old), _) => Ok(Some(old)),
                        (None, proposed) => Ok(proposed),
                    }
                };
                let avc = merge_member("AVC", existing_avc, incoming_avc)?;
                let aac = merge_member("AAC", existing_aac, incoming_aac)?;
                let merged =
                    CodecEpoch::from_headers(incoming.epoch_id, avc.as_deref(), aac.as_deref());
                let changed = *existing != merged;
                *existing = merged;
                changed
            }
            Some(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "codec epoch slot {} has mismatched identity",
                        incoming.epoch_id
                    ),
                ));
            }
            None if slot == epoch_count => {
                self.epochs.push(incoming.clone());
                true
            }
            None => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "codec epoch IDs must be sequential: expected {}, got {}",
                        epoch_count, incoming.epoch_id
                    ),
                ));
            }
        };
        if changed && incoming.epoch_id == 0 {
            self.refresh_legacy_epoch_zero();
        }
        Ok(changed)
    }

    fn merge_epochs(&mut self, incoming: &[CodecEpoch]) -> io::Result<bool> {
        let mut changed = false;
        for epoch in incoming {
            changed |= self.merge_epoch(epoch)?;
        }
        Ok(changed)
    }

    fn assign(&mut self, seq: u64, epoch_id: u32) -> io::Result<()> {
        if self
            .epochs
            .get(epoch_id as usize)
            .is_none_or(|epoch| epoch.epoch_id != epoch_id)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("codec epoch {epoch_id} is not registered"),
            ));
        }
        if let Some(last) = self.ranges.last_mut() {
            if seq <= last.last_seq {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("codec epoch assignment regressed at seq {seq}"),
                ));
            }
            if last.epoch_id == epoch_id && last.last_seq.checked_add(1) == Some(seq) {
                last.last_seq = seq;
                return Ok(());
            }
        }
        self.ranges.push(CodecEpochRange {
            first_seq: seq,
            last_seq: seq,
            epoch_id,
        });
        Ok(())
    }

    fn prune_to_payload_max(&mut self, payload_max: Option<u64>) -> bool {
        let before = self.ranges.clone();
        match payload_max {
            None => self.ranges.clear(),
            Some(max_seq) => {
                self.ranges.retain(|range| range.first_seq <= max_seq);
                if let Some(last) = self.ranges.last_mut() {
                    last.last_seq = last.last_seq.min(max_seq);
                }
            }
        }
        self.ranges != before
    }

    fn epoch_for_seq(&self, seq: u64) -> Option<u32> {
        let index = self.ranges.partition_point(|range| range.last_seq < seq);
        self.ranges
            .get(index)
            .filter(|range| seq >= range.first_seq)
            .map(|range| range.epoch_id)
    }
}

#[derive(Deserialize)]
struct LegacyCodecSidecar {
    avc_seq_b64: Option<String>,
    aac_seq_b64: Option<String>,
}

enum SeqCoverageEvidence {
    NativeV2(Vec<SeqRange>),
    LegacyOrAbsent,
}

pub(crate) fn sidecar_path(spool: &Path) -> PathBuf {
    let mut value = spool.as_os_str().to_owned();
    value.push(".codec.json");
    PathBuf::from(value)
}

/// Whether the sidecar ON DISK is a pre-v2 document (no `version` key). This is the ONLY
/// positively justified licence to treat unassigned records as epoch zero: the pre-v2 writer had
/// no assignment concept at all and recorded exactly one configuration for the whole payload, so
/// epoch-zero ownership is provable from the document shape. A v2 document is NOT covered: its
/// writer assigns on every evidenced append, so a record it left unassigned is genuinely unknown
/// (a lost checkpoint can drop a new epoch definition and its assignment together). Absent or
/// unreadable evidence is not legacy proof either, so it returns false and fails closed.
///
/// A missing `version` key alone is NOT accepted: the document must pass the same strict pre-v2
/// shape check the retention reader already applies (`validate_versionless_sidecar`), so an
/// arbitrary versionless JSON object can never license epoch-zero ownership.
fn sidecar_document_is_legacy(path: &Path) -> bool {
    let Ok(bytes) = fs::read(sidecar_path(path)) else {
        return false;
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    if value.get("version").is_some() {
        return false;
    }
    validate_versionless_sidecar(&value).is_ok()
}

/// The strict shape a versionless (pre-v2) codec sidecar must have to be recognised at all: a JSON
/// OBJECT carrying only the two legacy header keys, at least one of them present, and every
/// present one base64-decodable. Anything else is unrecognised data, not legacy evidence.
///
/// One definition serves both readers: retention's `read_seq_coverage_evidence` and the
/// epoch-zero authorization above, so they can never drift apart.
fn validate_versionless_sidecar(value: &serde_json::Value) -> io::Result<()> {
    const LEGACY_KEYS: [&str; 2] = ["avc_seq_b64", "aac_seq_b64"];
    let unrecognized = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "unrecognized versionless codec sidecar",
        )
    };
    let object = value.as_object().ok_or_else(unrecognized)?;
    if object.is_empty()
        || object
            .keys()
            .any(|key| !LEGACY_KEYS.contains(&key.as_str()))
    {
        return Err(unrecognized());
    }
    let legacy =
        serde_json::from_value::<LegacyCodecSidecar>(value.clone()).map_err(io::Error::other)?;
    let encoded_headers = [legacy.avc_seq_b64, legacy.aac_seq_b64];
    if encoded_headers.iter().all(Option::is_none) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "versionless codec sidecar has no encoded legacy header",
        ));
    }
    for encoded in encoded_headers.into_iter().flatten() {
        base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(io::Error::other)?;
    }
    Ok(())
}

/// Why one codec epoch's definition could or could not be produced. The two failures are NOT
/// interchangeable: `Absent` is settled evidence that a retry will read identically, while
/// `Unreadable` says nothing about ownership at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecEpochEvidence {
    /// The registry was read and this epoch is defined with headers that verify.
    Found((Option<Vec<u8>>, Option<Vec<u8>>)),
    /// The registry was READ SUCCESSFULLY and yields no usable definition for this epoch: either
    /// no such epoch, or a stored definition whose recorded digests do not verify.
    Absent,
    /// The registry could NOT be read (IO failure, malformed document). Transient with respect to
    /// this verdict.
    Unreadable,
}

fn read_sidecar(path: &Path) -> io::Result<Option<CodecSidecarV2>> {
    let path = sidecar_path(path);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    let mut sidecar = if value.get("version").is_some() {
        serde_json::from_value::<CodecSidecarV2>(value).map_err(io::Error::other)?
    } else {
        let legacy =
            serde_json::from_value::<LegacyCodecSidecar>(value).map_err(io::Error::other)?;
        let decode = |encoded: Option<String>| -> io::Result<Option<Vec<u8>>> {
            encoded
                .map(|text| {
                    base64::engine::general_purpose::STANDARD
                        .decode(text)
                        .map_err(io::Error::other)
                })
                .transpose()
        };
        let avc = decode(legacy.avc_seq_b64)?;
        let aac = decode(legacy.aac_seq_b64)?;
        CodecSidecarV2 {
            version: CODEC_SIDECAR_VERSION,
            avc_seq_b64: None,
            aac_seq_b64: None,
            epochs: vec![CodecEpoch::from_headers(0, avc.as_deref(), aac.as_deref())],
            ranges: Vec::new(),
            source_session_id: None,
            follows: None,
        }
    };
    // Early v2 builds omitted the rollback fields. Derive them from canonical epoch zero on read.
    sidecar.refresh_legacy_epoch_zero();
    sidecar.validate()?;
    Ok(Some(sidecar))
}

/// Distinguish proven native-v2 coverage, genuine legacy/absence, and evidence read errors.
/// Scanning payload bounds requires walking every variable-length record, so retention does not do it.
fn read_seq_coverage_evidence(path: &Path) -> io::Result<SeqCoverageEvidence> {
    let bytes = match fs::read(sidecar_path(path)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(SeqCoverageEvidence::LegacyOrAbsent);
        }
        Err(error) => return Err(error),
    };
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    let Some(version_value) = value.get("version") else {
        validate_versionless_sidecar(&value)?;
        return Ok(SeqCoverageEvidence::LegacyOrAbsent);
    };
    let version = version_value.as_u64().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "codec sidecar version is not an unsigned integer",
        )
    })?;
    if version != CODEC_SIDECAR_VERSION as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported codec sidecar version {version}"),
        ));
    }

    let mut sidecar = serde_json::from_value::<CodecSidecarV2>(value).map_err(io::Error::other)?;
    sidecar.refresh_legacy_epoch_zero();
    sidecar.validate()?;
    let coverage = merge_seq_ranges(
        sidecar
            .ranges
            .into_iter()
            .map(|range| SeqRange {
                first_seq: range.first_seq,
                last_seq: range.last_seq,
            })
            .collect(),
    );
    Ok(SeqCoverageEvidence::NativeV2(coverage))
}

/// The parts of `wanted` that no range of `known` covers.
fn not_covered(wanted: &[SeqRange], mut known: Vec<SeqRange>) -> Vec<SeqRange> {
    known.sort_by_key(|range| range.first_seq);
    let mut open = Vec::new();
    for range in wanted {
        let mut from = range.first_seq;
        for have in &known {
            if have.last_seq < from || have.first_seq > range.last_seq {
                continue;
            }
            if have.first_seq > from {
                open.extend(SeqRange::new(from, have.first_seq - 1));
            }
            from = have.last_seq.saturating_add(1);
        }
        open.extend(SeqRange::new(from, range.last_seq));
    }
    open
}

/// A group number this high is damage. It must not hide the true highest number beside it.
pub fn is_plausible(seq: &u64) -> bool {
    *seq < 1 << 40
}

/// The highest group that the sidecar of a file names, even if the file itself cannot be opened.
pub fn highest_assigned(path: &Path) -> Option<u64> {
    match read_seq_coverage_evidence(path) {
        Ok(SeqCoverageEvidence::NativeV2(ranges)) => {
            ranges.iter().map(|r| r.last_seq).filter(is_plausible).max()
        }
        _ => None,
    }
}

fn tombstone_path(data_dir: &Path) -> PathBuf {
    data_dir.join(SWEEP_TOMBSTONE_FILE)
}

fn read_sweep_tombstones(data_dir: &Path) -> io::Result<Vec<SweptSpoolTombstone>> {
    match fs::read(tombstone_path(data_dir)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

fn append_sweep_tombstone(
    data_dir: &Path,
    victim: &Path,
    known_seq_coverage: Option<Vec<SeqRange>>,
) -> io::Result<()> {
    let mut tombstones = read_sweep_tombstones(data_dir).unwrap_or_else(|error| {
        tracing::warn!(
            "Spool retention: could not read existing tombstones {:?}: {}",
            tombstone_path(data_dir),
            error
        );
        Vec::new()
    });
    let deleted_at_epoch_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0);
    tombstones.push(SweptSpoolTombstone {
        spool_identity: victim
            .file_name()
            .unwrap_or_else(|| victim.as_os_str())
            .to_string_lossy()
            .into_owned(),
        deleted_at_epoch_ms,
        known_seq_coverage,
    });
    if tombstones.len() > MAX_SWEEP_TOMBSTONES {
        tombstones.drain(..tombstones.len() - MAX_SWEEP_TOMBSTONES);
    }
    fs::create_dir_all(data_dir)?;
    let bytes = serde_json::to_vec_pretty(&tombstones).map_err(io::Error::other)?;
    fs::write(tombstone_path(data_dir), bytes)
}

/// Return retention tombstones with proven coverage inside an inclusive query range.
///
/// An unreadable tombstone file is an error, never an empty result: a caller that is deciding
/// whether a coverage gap was caused by retention must not be told "no retention evidence" when
/// the evidence simply could not be read.
pub fn swept_spool_evidence_for_range(
    data_dir: &Path,
    first_seq: u64,
    last_seq: u64,
) -> io::Result<Vec<SweptSpoolEvidence>> {
    let Some(query) = SeqRange::new(first_seq, last_seq) else {
        return Ok(Vec::new());
    };
    let tombstones = read_sweep_tombstones(data_dir)?;

    Ok(tombstones
        .into_iter()
        .rev()
        .filter_map(|tombstone| {
            let covered_ranges = tombstone
                .known_seq_coverage?
                .into_iter()
                .filter_map(|range| range.intersection(query))
                .collect::<Vec<_>>();
            (!covered_ranges.is_empty()).then_some(SweptSpoolEvidence {
                spool_identity: tombstone.spool_identity,
                covered_ranges,
            })
        })
        .collect())
}

/// Find the newest retention tombstone whose proven coverage intersects an inclusive seq range.
///
/// Advisory: an unreadable tombstone file is logged and reported as "no known identity". Callers
/// that must fail closed on unreadable retention evidence use `swept_spool_evidence_for_range`.
pub fn swept_spool_identity_for_range(
    data_dir: &Path,
    first_seq: u64,
    last_seq: u64,
) -> Option<String> {
    match swept_spool_evidence_for_range(data_dir, first_seq, last_seq) {
        Ok(evidence) => evidence
            .into_iter()
            .next()
            .map(|evidence| evidence.spool_identity),
        Err(error) => {
            tracing::warn!(
                "Spool retention: could not consult tombstones {:?}: {}",
                tombstone_path(data_dir),
                error
            );
            None
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn replace_file(temp: &Path, target: &Path) -> io::Result<()> {
    // POSIX rename replaces an existing target atomically.
    fs::rename(temp, target)
}

#[cfg(target_os = "windows")]
fn replace_file(temp: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
    #[link(name = "Kernel32")]
    extern "system" {
        fn MoveFileExW(existing: *const u16, replacement: *const u16, flags: u32) -> i32;
    }

    let existing = temp
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let replacement = target
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    // SAFETY: both paths are NUL-terminated and live for the duration of the call.
    let replaced = unsafe {
        MoveFileExW(
            existing.as_ptr(),
            replacement.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if replaced == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(unix)]
fn sync_parent_directory(target: &Path) -> io::Result<()> {
    let parent = target
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    File::open(parent)?.sync_all()
}

#[cfg(not(unix))]
fn sync_parent_directory(_target: &Path) -> io::Result<()> {
    // MoveFileExW uses WRITE_THROUGH above. std does not expose portable directory fsync here.
    Ok(())
}

fn write_sidecar(path: &Path, sidecar: &CodecSidecarV2) -> io::Result<()> {
    sidecar.validate()?;
    let target = sidecar_path(path);
    let temp = target.with_extension(format!("json.tmp-{}", std::process::id()));
    let bytes = serde_json::to_vec_pretty(sidecar).map_err(io::Error::other)?;
    let written = File::create(&temp).and_then(|mut file| {
        file.write_all(&bytes)?;
        file.sync_all()
    });
    if let Err(error) = written.and_then(|()| replace_file(&temp, &target)) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    sync_parent_directory(&target)
}

fn w_u64(writer: &mut impl Write, value: u64) -> io::Result<()> {
    writer.write_all(&value.to_le_bytes())
}
fn w_u32(writer: &mut impl Write, value: u32) -> io::Result<()> {
    writer.write_all(&value.to_le_bytes())
}
fn r_u64(reader: &mut impl Read) -> io::Result<u64> {
    let mut bytes = [0u8; 8];
    reader.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}
fn r_u32(reader: &mut impl Read) -> io::Result<u32> {
    let mut bytes = [0u8; 4];
    reader.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}
/// Step over one v1 record without reading its frames. Returns its seq and its length.
fn skip_record(reader: &mut BufReader<File>) -> io::Result<(u64, u64)> {
    let seq = r_u64(reader)?;
    let _pts = r_u64(reader)?;
    let _dts = r_u64(reader)?;
    let _duration = r_u64(reader)?;
    let frame_count = r_u32(reader)?;
    let mut len = 8 * 4 + 4u64;
    for _ in 0..frame_count {
        if r_u8(reader)? > 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "spool frame has no valid kind",
            ));
        }
        let _timestamp = r_u32(reader)?;
        let frame = r_u32(reader)?;
        reader.seek_relative(i64::from(frame))?;
        len += 1 + 4 + 4 + u64::from(frame);
    }
    Ok((seq, len))
}
fn r_u8(reader: &mut impl Read) -> io::Result<u8> {
    let mut bytes = [0u8; 1];
    reader.read_exact(&mut bytes)?;
    Ok(bytes[0])
}

/// How much one read of the file fetches: usually a whole group with its payloads, or a packet of
/// sound and the start of the next picture where payloads are skipped. The window stays small enough
/// that a writer of the same file, which Windows makes wait for every read, never waits long.
const PAYLOAD_WINDOW: usize = 1 << 20;
const HEAD_WINDOW: usize = 1 << 12;

struct SnapshotRecordReader<'a> {
    file: &'a File,
    cursor: u64,
    end: u64,
    window: usize,
    /// Bytes of the file from `buffer_start` on.
    buffer: Vec<u8>,
    buffer_start: u64,
}

impl<'a> SnapshotRecordReader<'a> {
    fn new(
        file: &'a File,
        offset: u64,
        end: u64,
        committed_len: u64,
        window: usize,
    ) -> io::Result<Self> {
        if offset >= end || end > committed_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "spool snapshot record bounds {offset}..{end} exceed committed length {committed_len}"
                ),
            ));
        }
        Ok(Self {
            file,
            cursor: offset,
            end,
            window,
            buffer: Vec::new(),
            buffer_start: offset,
        })
    }

    fn read_exact(&mut self, bytes: &mut [u8]) -> io::Result<()> {
        let next = self
            .cursor
            .checked_add(bytes.len() as u64)
            .filter(|next| *next <= self.end)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "spool record exceeds captured snapshot boundary",
                )
            })?;
        let mut filled = 0;
        while filled < bytes.len() {
            // `cursor` is never in front of the buffer, because a record is read forward only.
            let at = usize::try_from(self.cursor - self.buffer_start).unwrap_or(usize::MAX);
            let ready = self.buffer.get(at..).unwrap_or_default();
            let missing = &mut bytes[filled..];
            if ready.is_empty() {
                if missing.len() >= self.window {
                    read_at(self.file, self.cursor, missing)?;
                    break;
                }
                let len = (self.end - self.cursor).min(self.window as u64) as usize;
                self.buffer.resize(len, 0);
                self.buffer_start = self.cursor;
                if let Err(error) = read_at(self.file, self.cursor, &mut self.buffer) {
                    self.buffer.clear();
                    return Err(error);
                }
                continue;
            }
            let count = ready.len().min(missing.len());
            missing[..count].copy_from_slice(&ready[..count]);
            filled += count;
            self.cursor += count as u64;
        }
        self.cursor = next;
        Ok(())
    }

    fn u64(&mut self) -> io::Result<u64> {
        let mut bytes = [0u8; 8];
        self.read_exact(&mut bytes)?;
        Ok(u64::from_le_bytes(bytes))
    }

    fn u32(&mut self) -> io::Result<u32> {
        let mut bytes = [0u8; 4];
        self.read_exact(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn u8(&mut self) -> io::Result<u8> {
        let mut bytes = [0u8; 1];
        self.read_exact(&mut bytes)?;
        Ok(bytes[0])
    }

    fn skip(&mut self, bytes: u64) -> io::Result<()> {
        let next = self
            .cursor
            .checked_add(bytes)
            .filter(|next| *next <= self.end)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "spool frame payload exceeds captured snapshot boundary",
                )
            })?;
        self.cursor = next;
        Ok(())
    }

    /// Bounds-check a frame payload length against the captured record end BEFORE anything is
    /// allocated for it. A corrupt length that still sits inside `committed_len` could otherwise
    /// ask for up to 4 GiB before `read_exact` ever refused the read.
    fn checked_payload_len(&self, bytes: u64) -> io::Result<usize> {
        self.cursor
            .checked_add(bytes)
            .filter(|next| *next <= self.end)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "spool frame payload exceeds captured snapshot boundary",
                )
            })?;
        usize::try_from(bytes).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "spool frame payload length exceeds addressable memory",
            )
        })
    }

    fn finish(self) -> io::Result<()> {
        if self.cursor == self.end {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "spool record ended at {} but snapshot index ends at {}",
                    self.cursor, self.end
                ),
            ))
        }
    }
}

/// Reader over the snapshot's bound payload handle. Every read stays inside the snapshot's
/// committed boundary, so a concurrently growing spool can never leak its uncommitted tail here,
/// and every read is positioned on the handle captured at snapshot time, never on a fresh
/// `File::open` of the path.
pub struct SpoolSnapshotReader<'a> {
    snapshot: &'a SpoolReadSnapshot,
    file: Arc<File>,
}

struct SpoolRecordHeader {
    seq: u64,
    pts: Duration,
    dts: Duration,
    duration: Duration,
    frame_count: u64,
}

impl SpoolReadSnapshot {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn committed_len(&self) -> u64 {
        self.committed_len
    }

    /// Persisted source identity of the spool this snapshot was captured from; `None` = unproven.
    pub fn source_id(&self) -> Option<SourceId> {
        self.source_id
    }

    pub fn seqs(&self) -> impl Iterator<Item = u64> + '_ {
        self.entries.iter().map(|entry| entry.seq)
    }

    pub fn contains_seq(&self, seq: u64) -> bool {
        self.entry(seq).is_some()
    }

    /// Bytes of one captured record in the file.
    pub fn record_len(&self, seq: u64) -> Option<u64> {
        self.entry(seq).map(|entry| entry.end_offset - entry.offset)
    }

    /// Index-side epoch assignment for one captured record. `Some(None)` is a record whose epoch
    /// is explicitly unknown (legacy payload); `None` means the record is not in this snapshot.
    pub fn epoch_id_for_seq(&self, seq: u64) -> Option<Option<u32>> {
        self.entry(seq).map(|entry| entry.epoch_id)
    }

    pub fn codec_epoch(&self, epoch_id: u32) -> Option<&CodecEpoch> {
        self.codec_epochs
            .iter()
            .find(|epoch| epoch.epoch_id == epoch_id)
    }

    /// O(1) lookup through the captured seq index. Entries are stored in file-offset order, which
    /// is seq-ascending only while the owning spool's append order is intact, so identity lookup
    /// goes through the map instead of a scan or a binary search.
    fn entry(&self, seq: u64) -> Option<&SpoolSnapshotEntry> {
        self.index_by_seq
            .get(&seq)
            .and_then(|index| self.entries.get(*index))
    }

    /// Bind a reader to the captured payload handle. Fails when the inode behind the handle has
    /// shrunk below the captured committed length (the only in-place mutation the container
    /// contract does not rule out), which is the spool-loss signal callers surface as unavailable.
    /// The path is deliberately NOT reopened: see the type docs.
    ///
    /// Crate-internal on purpose: this and every reader method below touch spool files, so the
    /// caller must already hold the snapshot read gate (`take_media::SPOOL_READ_GATE`).
    pub(crate) fn open_reader(&self) -> io::Result<SpoolSnapshotReader<'_>> {
        let observed_len = self.payload.metadata()?.len();
        if observed_len < self.committed_len {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!(
                    "spool shrank to {observed_len} bytes below captured committed length {}",
                    self.committed_len
                ),
            ));
        }
        Ok(SpoolSnapshotReader {
            snapshot: self,
            file: Arc::clone(&self.payload),
        })
    }

    /// Every captured record's timing. Callers must hold the snapshot read gate.
    pub(crate) fn read_timing_rows(&self) -> io::Result<Vec<SpoolGopTiming>> {
        let seqs = self.seqs().collect::<Vec<_>>();
        self.read_timing_rows_for(&seqs, &no_checkpoint)
    }

    /// Read only records selected after higher-priority sources have been resolved. Callers must
    /// hold the snapshot read gate. `checkpoint` is polled before every record and every
    /// `CHECKPOINT_FRAME_INTERVAL` frames inside a record; its error aborts the scan.
    pub(crate) fn read_timing_rows_for(
        &self,
        seqs: &[u64],
        checkpoint: ReadCheckpoint<'_>,
    ) -> io::Result<Vec<SpoolGopTiming>> {
        if seqs.is_empty() {
            return Ok(Vec::new());
        }
        let requested: HashSet<_> = seqs.iter().copied().collect();
        let selected = self
            .entries
            .iter()
            .filter(|entry| requested.contains(&entry.seq))
            .map(|entry| entry.seq)
            .collect::<Vec<_>>();
        if selected.is_empty() {
            return Ok(Vec::new());
        }

        let mut reader = self.open_reader()?;
        let mut output = Vec::with_capacity(selected.len());
        for seq in selected {
            checkpoint()?;
            if let Some(row) = reader.read_timing_checked(seq, checkpoint)? {
                output.push(row);
            }
        }
        Ok(output)
    }
}

impl SpoolSnapshotReader<'_> {
    pub fn snapshot(&self) -> &SpoolReadSnapshot {
        self.snapshot
    }

    fn record_reader(
        &self,
        entry: &SpoolSnapshotEntry,
        window: usize,
    ) -> io::Result<SnapshotRecordReader<'_>> {
        SnapshotRecordReader::new(
            &self.file,
            entry.offset,
            entry.end_offset,
            self.snapshot.committed_len,
            window,
        )
    }

    fn read_header(
        reader: &mut SnapshotRecordReader<'_>,
        expected_seq: u64,
    ) -> io::Result<SpoolRecordHeader> {
        let seq = reader.u64()?;
        if seq != expected_seq {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("spool snapshot index expected seq {expected_seq}, found {seq}"),
            ));
        }
        let pts = Duration::from_micros(reader.u64()?);
        let dts = Duration::from_micros(reader.u64()?);
        let duration = Duration::from_micros(reader.u64()?);
        let frame_count = u64::from(reader.u32()?);
        let minimum_frame_bytes = frame_count.checked_mul(9).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "spool frame count overflows")
        })?;
        if minimum_frame_bytes > reader.end.saturating_sub(reader.cursor) {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "spool frame table exceeds captured record boundary",
            ));
        }
        Ok(SpoolRecordHeader {
            seq,
            pts,
            dts,
            duration,
            frame_count,
        })
    }

    /// Timing only: frame payloads are skipped, never copied.
    pub fn read_timing(&mut self, seq: u64) -> io::Result<Option<SpoolGopTiming>> {
        self.read_timing_checked(seq, &no_checkpoint)
    }

    /// `read_timing` with a cooperative interruption poll every `CHECKPOINT_FRAME_INTERVAL`
    /// frames of the record's frame table.
    pub(crate) fn read_timing_checked(
        &mut self,
        seq: u64,
        checkpoint: ReadCheckpoint<'_>,
    ) -> io::Result<Option<SpoolGopTiming>> {
        let Some(entry) = self.snapshot.entry(seq).cloned() else {
            return Ok(None);
        };
        let mut reader = self.record_reader(&entry, HEAD_WINDOW)?;
        let header = Self::read_header(&mut reader, entry.seq)?;
        let mut bounds = FrameBoundsMeter::default();
        for frame_index in 0..header.frame_count {
            if frame_index > 0 && frame_index % CHECKPOINT_FRAME_INTERVAL == 0 {
                checkpoint()?;
            }
            let is_video = reader.u8()? != 0;
            let timestamp_ms = reader.u32()?;
            let payload_len = u64::from(reader.u32()?);
            let mut head = [0u8; 2];
            let head = &mut head[..payload_len.min(2) as usize];
            reader.read_exact(head)?;
            reader.skip(payload_len - head.len() as u64)?;
            bounds.add(is_video, timestamp_ms, head);
        }
        reader.finish()?;
        Ok(Some(SpoolGopTiming {
            seq: header.seq,
            epoch_id: entry.epoch_id,
            pts: header.pts,
            duration: header.duration,
            frame_bounds: bounds.finish(),
        }))
    }

    /// Audio frames plus timing for one record. Video payloads are SKIPPED with a seek (never
    /// read or allocated); each audio payload length is bounds-checked against the captured record
    /// end before allocation, so a corrupt length is refused before any buffer exists. Callers
    /// must hold the snapshot read gate.
    pub fn read_audio(&mut self, seq: u64) -> io::Result<Option<SpoolAudioRecord>> {
        let Some(entry) = self.snapshot.entry(seq).cloned() else {
            return Ok(None);
        };
        let mut reader = self.record_reader(&entry, HEAD_WINDOW)?;
        let header = Self::read_header(&mut reader, entry.seq)?;
        let mut bounds = FrameBoundsMeter::default();
        let mut audio_frames = Vec::new();
        for _ in 0..header.frame_count {
            let is_video = reader.u8()? != 0;
            let timestamp_ms = reader.u32()?;
            let declared_len = u64::from(reader.u32()?);
            if is_video {
                // Two bytes tell a picture from a codec header.
                let mut head = [0u8; 2];
                let head = &mut head[..declared_len.min(2) as usize];
                reader.read_exact(head)?;
                reader.skip(declared_len - head.len() as u64)?;
                bounds.add(is_video, timestamp_ms, head);
                continue;
            }
            let payload_len = reader.checked_payload_len(declared_len)?;
            let mut data = vec![0u8; payload_len];
            reader.read_exact(&mut data)?;
            bounds.add(is_video, timestamp_ms, &data);
            audio_frames.push(MediaFrame {
                data,
                timestamp_ms,
                is_video: false,
            });
        }
        reader.finish()?;
        Ok(Some(SpoolAudioRecord {
            timing: SpoolGopTiming {
                seq: header.seq,
                epoch_id: entry.epoch_id,
                pts: header.pts,
                duration: header.duration,
                frame_bounds: bounds.finish(),
            },
            audio_frames,
        }))
    }

    /// The record with only the first bytes of every payload. They tell the kind of a packet and
    /// when its picture is shown, which is all that the times of an export need.
    pub fn read_heads(&mut self, seq: u64) -> io::Result<Option<Gop>> {
        const HEAD: usize = 5;
        let Some(entry) = self.snapshot.entry(seq).cloned() else {
            return Ok(None);
        };
        let mut reader = self.record_reader(&entry, HEAD_WINDOW)?;
        let header = Self::read_header(&mut reader, entry.seq)?;
        let mut frames = Vec::new();
        for _ in 0..header.frame_count {
            let mut fields = [0u8; 9];
            reader.read_exact(&mut fields)?;
            let [is_video, t0, t1, t2, t3, l0, l1, l2, l3] = fields;
            let len =
                reader.checked_payload_len(u64::from(u32::from_le_bytes([l0, l1, l2, l3])))?;
            let mut data = vec![0u8; len.min(HEAD)];
            reader.read_exact(&mut data)?;
            reader.skip((len - data.len()) as u64)?;
            frames.push(MediaFrame {
                data,
                timestamp_ms: u32::from_le_bytes([t0, t1, t2, t3]),
                is_video: is_video != 0,
            });
        }
        reader.finish()?;
        Ok(Some(Gop {
            frames,
            pts: header.pts,
            dts: header.dts,
            duration: header.duration,
            video_codec: Default::default(),
            audio_codec: Default::default(),
            arrival_time_us: 0,
        }))
    }

    /// Full record including frame payloads, bounded by the captured committed length.
    pub fn read_gop(&mut self, seq: u64) -> io::Result<Option<Gop>> {
        let Some(entry) = self.snapshot.entry(seq).cloned() else {
            return Ok(None);
        };
        let mut reader = self.record_reader(&entry, PAYLOAD_WINDOW)?;
        let header = Self::read_header(&mut reader, entry.seq)?;
        // A damaged count must not ask for more memory than the record can fill.
        let capacity = header
            .frame_count
            .min((entry.end_offset - entry.offset) / 9) as usize;
        let mut frames = Vec::with_capacity(capacity);
        for _ in 0..header.frame_count {
            let is_video = reader.u8()? != 0;
            let timestamp_ms = reader.u32()?;
            let declared_len = u64::from(reader.u32()?);
            let payload_len = reader.checked_payload_len(declared_len)?;
            let mut data = vec![0u8; payload_len];
            reader.read_exact(&mut data)?;
            frames.push(MediaFrame {
                data,
                timestamp_ms,
                is_video,
            });
        }
        reader.finish()?;
        Ok(Some(Gop {
            frames,
            pts: header.pts,
            dts: header.dts,
            duration: header.duration,
            video_codec: Default::default(),
            audio_codec: Default::default(),
            arrival_time_us: 0,
        }))
    }
}

/// Write one v1 record and flush it. Returns its length.
fn encode_record(writer: &mut impl Write, seq: u64, gop: &Gop) -> io::Result<u64> {
    w_u64(writer, seq)?;
    w_u64(writer, gop.pts.as_micros() as u64)?;
    w_u64(writer, gop.dts.as_micros() as u64)?;
    w_u64(writer, gop.duration.as_micros() as u64)?;
    w_u32(writer, gop.frames.len() as u32)?;
    let mut written = 8 * 4 + 4u64;
    for frame in &gop.frames {
        writer.write_all(&[frame.is_video as u8])?;
        w_u32(writer, frame.timestamp_ms)?;
        w_u32(writer, frame.data.len() as u32)?;
        writer.write_all(&frame.data)?;
        written += 1 + 4 + 4 + frame.data.len() as u64;
    }
    writer.flush()?;
    Ok(written)
}

impl GopSpool {
    /// Create a spool at an explicit path (parent dirs created) with a freshly minted source
    /// identity. Exclusive: an existing file at `path` is an `AlreadyExists` error, never
    /// truncated. Entropy failure is returned, never defaulted.
    pub fn create(path: &Path) -> io::Result<Self> {
        let source_id = SourceId::mint().map_err(io::Error::other)?;
        Self::create_with_source(path, source_id)
    }

    /// Create a spool bound to an explicit source identity (production passes the id the live
    /// ring stamps on its rows, so ring and spool evidence for one session agree).
    ///
    /// Exclusive creation: the payload is opened with `create_new`, so an existing file
    /// at `path` (a referenced spool from an earlier run, a clock-rollback name collision, a
    /// copied data dir) is refused with `AlreadyExists` and its bytes and sidecar are left intact.
    /// Nothing here ever truncates.
    ///
    /// Durability ordering: the payload file is created first, then the sidecar carrying
    /// `source_session_id` is written through the tmp-file / fsync / rename / parent-fsync path
    /// BEFORE the constructor returns, so no payload byte can ever exist without a durable
    /// identity next to it. A crash between the create and the sidecar rename leaves an empty
    /// payload with no sidecar: `open` then yields `source_id == None`, which is unproven and
    /// rejected, never misattributed.
    pub fn create_with_source(path: &Path, source_id: SourceId) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // `read` is needed because snapshot readers position their reads on a duplicate of this
        // same descriptor (see `SpoolReadSnapshot`); the writer names its offset with every write.
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)?;
        // Only after the exclusive create succeeded may a stale sidecar (orphaned by a crash
        // between an earlier payload unlink and its sidecar removal) be replaced.
        match fs::remove_file(sidecar_path(path)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let payload = Arc::new(file.try_clone()?);
        let mut sidecar = CodecSidecarV2::empty();
        sidecar.source_session_id = Some(source_id);
        if let Err(error) = write_sidecar(path, &sidecar) {
            // Without its identity the empty file is useless, and retention would count it as one
            // of the newest recordings.
            let _ = fs::remove_file(path);
            return Err(error);
        }
        Ok(Self {
            path: path.to_path_buf(),
            file,
            payload,
            index: Vec::new(),
            append_order_valid: true,
            append_closed: false,
            highest_known: None,
            bytes: 0,
            codec_memo: Some(sidecar),
            sidecar_dirty: false,
            // The identity snapshot is durable, but the FIRST assignment checkpoint has not
            // happened yet; keeping this false preserves the first-GOP checkpoint behavior.
            sidecar_persisted: false,
            checkpoint_retry_pending: false,
            gops_since_sidecar_checkpoint: 0,
            changes_since_checkpoint: 0,
            last_sidecar_checkpoint: Instant::now(),
            large_registry_warned: false,
            legacy_epoch_zero_authorized: false,
            source_id: Some(source_id),
            #[cfg(test)]
            sidecar_operations: SidecarOperationCounts::default(),
            #[cfg(test)]
            room: None,
        })
    }

    /// One spool per app run under `<data_dir>/spool/`, bound to the run's source identity.
    ///
    /// File name: `session-{unix_secs}-{source_id_hex}[-{n}].gopspool`. The timestamp is only a
    /// human-readable label and retention ordering key (clock rollback or a copied data dir can
    /// repeat it); the source id makes the name unique per session, and `create_with_source`
    /// refuses to touch an existing file, so a name collision can never overwrite a spool that an
    /// older take still references. The sidecar's `source_session_id` remains the identity.
    pub fn create_session(data_dir: &Path, source_id: SourceId) -> io::Result<Self> {
        let dir = data_dir.join("spool");
        fs::create_dir_all(&dir)?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        let hex = source_id.to_hex();
        let mut last_error = None;
        for attempt in 0..SESSION_NAME_ATTEMPTS {
            let name = if attempt == 0 {
                format!("session-{stamp}-{hex}.gopspool")
            } else {
                format!("session-{stamp}-{hex}-{attempt}.gopspool")
            };
            match Self::create_with_source(&dir.join(name), source_id) {
                Ok(spool) => return Ok(spool),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    last_error = Some(error);
                }
                Err(error) => return Err(error),
            }
        }
        Err(last_error.unwrap_or_else(|| {
            io::Error::new(
                io::ErrorKind::AlreadyExists,
                "no unique spool session name available",
            )
        }))
    }

    /// The persisted source identity, if this spool was created with one.
    pub fn source_id(&self) -> Option<SourceId> {
        self.source_id
    }

    /// Open an existing v1 payload, rebuilding the in-memory index without rewriting it.
    ///
    /// A full disk or a power cut can leave the start of a group at the end. A damaged length in the
    /// middle looks the same from here, but then there is footage behind it. Either way the groups
    /// before that place stay usable and nothing on the disk is changed.
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut index = Vec::new();
        let mut offset = 0u64;
        let mut previous_seq = None;
        let mut append_order_valid = true;
        let mut unreadable_end = false;
        {
            let file = File::open(path)?;
            let file_len = file.metadata()?.len();
            let mut reader = BufReader::new(file);
            while offset < file_len {
                let (seq, record_len) = match skip_record(&mut reader) {
                    Ok(record) if record.1 <= file_len - offset => record,
                    Ok(_) => {
                        unreadable_end = true;
                        break;
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData
                        ) =>
                    {
                        unreadable_end = true;
                        break;
                    }
                    Err(error) => return Err(error),
                };
                if let Some(previous) = previous_seq {
                    if seq <= previous {
                        append_order_valid = false;
                        tracing::error!(
                            "Spool {:?} has non-increasing seq {} after {} at byte offset {}",
                            path,
                            seq,
                            previous,
                            offset
                        );
                    }
                }
                previous_seq = Some(seq);
                index.push(SpoolIndexEntry {
                    seq,
                    offset,
                    epoch_id: None,
                });
                offset += record_len;
            }
        }

        let payload_max = index.iter().map(|entry| entry.seq).max();
        let mut highest_known = None;
        // Read the document SHAPE before any conversion: `read_sidecar` normalizes a pre-v2 file
        // into the v2 struct, after which the two are indistinguishable in memory.
        let legacy_epoch_zero_authorized = sidecar_document_is_legacy(path);
        let mut codec_memo = match read_sidecar(path) {
            Ok(sidecar) => sidecar,
            Err(error) => {
                tracing::warn!(
                    spool = %crate::local_log::path_hint(path),
                    error = ?error.kind(),
                    "Codec sidecar unreadable"
                );
                None
            }
        };
        if let Some(sidecar) = codec_memo.as_mut() {
            let assigned = sidecar
                .ranges
                .iter()
                .map(|range| range.last_seq)
                .filter(is_plausible)
                .max();
            highest_known = highest_known.max(assigned);
            if unreadable_end {
                tracing::warn!(
                    name: "rf.footage_unreadable",
                    last_group = payload_max,
                    known_group = highest_known.max(payload_max),
                    bytes = offset,
                    "Recorded footage ends in something that cannot be read"
                );
            } else if sidecar.prune_to_payload_max(payload_max) {
                // Payload is authoritative after a sidecar-first crash. Persist the repaired
                // snapshot so retrying the missing numeric sequence cannot regress assignment.
                write_sidecar(path, sidecar)?;
            }
            for entry in &mut index {
                entry.epoch_id = sidecar.epoch_for_seq(entry.seq);
            }
            // Behind the last range only the note tells. One known configuration is no evidence: OBS can
            // have come back with other settings just before the crash, and a wrong one is worse than none.
            if let Some(follows) = sidecar.follows.filter(|_| append_order_valid) {
                let behind = sidecar.ranges.last().map_or(0, |range| range.last_seq + 1);
                let from_seq = follows.from_seq.max(behind);
                for entry in index.iter_mut().filter(|entry| entry.seq >= from_seq) {
                    entry.epoch_id = entry.epoch_id.or(Some(follows.epoch_id));
                }
            }
        }

        let sidecar_persisted = codec_memo.is_some();
        let source_id = codec_memo
            .as_ref()
            .and_then(|sidecar| sidecar.source_session_id);
        // `read` for the same reason as `create_with_source`: snapshot readers dup this handle.
        let file = fs::OpenOptions::new().read(true).append(true).open(path)?;
        let payload = Arc::new(file.try_clone()?);
        let mut spool = Self {
            path: path.to_path_buf(),
            file,
            payload,
            index,
            append_order_valid,
            append_closed: unreadable_end,
            highest_known,
            bytes: offset,
            codec_memo,
            sidecar_dirty: false,
            sidecar_persisted,
            checkpoint_retry_pending: false,
            gops_since_sidecar_checkpoint: 0,
            changes_since_checkpoint: 0,
            last_sidecar_checkpoint: Instant::now(),
            large_registry_warned: false,
            legacy_epoch_zero_authorized,
            source_id,
            #[cfg(test)]
            sidecar_operations: SidecarOperationCounts::default(),
            #[cfg(test)]
            room: None,
        };
        spool.warn_if_large_registry();
        Ok(spool)
    }

    pub fn existing_paths(data_dir: &Path) -> Vec<PathBuf> {
        let dir = data_dir.join("spool");
        let mut files: Vec<PathBuf> = fs::read_dir(&dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| {
                        path.extension()
                            .is_some_and(|extension| extension == "gopspool")
                    })
                    .collect()
            })
            .unwrap_or_default();
        files.sort();
        files
    }

    pub fn sweep_keep_newest(data_dir: &Path, keep: usize) -> Vec<PathBuf> {
        let dir = data_dir.join("spool");
        let mut files: Vec<PathBuf> = fs::read_dir(&dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| {
                        path.extension()
                            .is_some_and(|extension| extension == "gopspool")
                    })
                    .collect()
            })
            .unwrap_or_default();
        files.sort();
        while files.len() > keep {
            let victim = files.remove(0);
            match fs::remove_file(&victim) {
                Ok(()) => tracing::info!(
                    spool = %crate::local_log::path_hint(&victim),
                    "Spool retention removed old spool"
                ),
                Err(error) => {
                    tracing::warn!(
                        spool = %crate::local_log::path_hint(&victim),
                        error = ?error.kind(),
                        "Spool retention could not remove old spool"
                    )
                }
            }
            let _ = fs::remove_file(sidecar_path(&victim));
        }
        files
    }

    /// Files that can hold footage of a project although their index does not say so. After a crash an
    /// index ends before its footage does. Group numbers go up from file to file, so what no index
    /// names can only be in the file whose index ends before it. This reads the indexes and never the
    /// footage: it runs before the first window opens. A file in doubt stays.
    fn files_in_doubt(data_dir: &Path, files: &[PathBuf], pinned: &[SeqRange]) -> Vec<PathBuf> {
        let coverage: Vec<_> = files
            .iter()
            .map(|path| match read_seq_coverage_evidence(path) {
                Ok(SeqCoverageEvidence::NativeV2(ranges)) => Some(ranges),
                _ => None,
            })
            .collect();
        let deleted = read_sweep_tombstones(data_dir).unwrap_or_default();
        let deleted = deleted.into_iter().filter_map(|t| t.known_seq_coverage);
        let known = coverage.iter().flatten().cloned().chain(deleted).flatten();
        let missing = not_covered(pinned, known.collect());
        if missing.is_empty() {
            return Vec::new();
        }
        let mut in_doubt = Vec::new();
        let mut from = 0;
        for (place, path) in files.iter().enumerate() {
            let Some(ranges) = &coverage[place] else {
                continue;
            };
            from = ranges.last().map_or(from, |last| last.last_seq + 1);
            let next = coverage[place + 1..].iter().flatten().flatten().next();
            let to = next.map_or(u64::MAX, |range| range.first_seq.saturating_sub(1));
            // Numbers that do not go up are no order to rely on.
            let place = SeqRange::new(from, to).or(SeqRange::new(from, u64::MAX));
            if place.is_some_and(|place| missing.iter().any(|range| range.intersects(place))) {
                in_doubt.push(path.clone());
            }
        }
        in_doubt
    }

    /// Apply the newest-N policy while retaining old v2 spools whose proven coverage intersects a
    /// non-archived project's take ranges. Unknown legacy coverage follows the original policy.
    pub fn sweep_keep_newest_pinned(
        data_dir: &Path,
        keep: usize,
        pinned_ranges: &[SeqRange],
    ) -> Vec<PathBuf> {
        let mut files = Self::existing_paths(data_dir);
        let in_doubt = Self::files_in_doubt(data_dir, &files, pinned_ranges);

        let candidate_count = files.len().saturating_sub(keep);
        let newest = files.split_off(candidate_count);
        let mut retained = Vec::with_capacity(files.len() + newest.len());
        for victim in files {
            let known_coverage = match read_seq_coverage_evidence(&victim) {
                Ok(SeqCoverageEvidence::NativeV2(coverage)) if !coverage.is_empty() => {
                    Some(coverage)
                }
                Ok(SeqCoverageEvidence::NativeV2(_) | SeqCoverageEvidence::LegacyOrAbsent) => None,
                Err(error) => {
                    tracing::warn!(
                        spool = %crate::local_log::path_hint(&victim),
                        error = ?error.kind(),
                        "Spool retention kept spool because sidecar evidence could not be read safely"
                    );
                    retained.push(victim);
                    continue;
                }
            };
            let is_pinned = |range: SeqRange| {
                let mut pinned = pinned_ranges.iter();
                pinned.any(|project_range| range.intersects(*project_range))
            };
            let pins_project_media = known_coverage
                .as_ref()
                .is_some_and(|coverage| coverage.iter().any(|range| is_pinned(*range)))
                || in_doubt.contains(&victim);
            if pins_project_media {
                tracing::info!(
                    spool = %crate::local_log::path_hint(&victim),
                    "Spool retention pinned project-referenced spool"
                );
                retained.push(victim);
                continue;
            }

            match fs::remove_file(&victim) {
                Ok(()) => {
                    let hint = crate::local_log::path_hint(&victim);
                    tracing::info!(spool = %hint, "Spool retention removed old spool");
                    if let Err(error) = fs::remove_file(sidecar_path(&victim)) {
                        if error.kind() != io::ErrorKind::NotFound {
                            tracing::warn!(
                                spool = %hint,
                                error = ?error.kind(),
                                "Spool retention could not remove sidecar"
                            );
                        }
                    }
                    if let Err(error) = append_sweep_tombstone(data_dir, &victim, known_coverage) {
                        tracing::warn!(
                            spool = %hint,
                            error = ?error.kind(),
                            "Spool retention could not append tombstone"
                        );
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        spool = %crate::local_log::path_hint(&victim),
                        error = ?error.kind(),
                        "Spool retention could not remove old spool"
                    );
                    retained.push(victim);
                }
            }
        }
        retained.extend(newest);
        retained.sort();
        retained
    }

    /// Is a part of the codec evidence only in memory so far?
    pub fn sidecar_pending(&self) -> bool {
        self.sidecar_dirty
    }

    /// May recording go on in this file?
    pub fn can_append(&self) -> bool {
        self.append_order_valid && !self.append_closed
    }

    fn validate_append(&self, seq: u64) -> io::Result<()> {
        if self.append_closed {
            return Err(io::Error::other(
                "this spool is closed because a write into it failed",
            ));
        }
        if !self.append_order_valid {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "cannot append to a spool whose existing sequence order is invalid",
            ));
        }
        if let Some(last) = self.index.last() {
            if seq <= last.seq {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "spool seq must increase strictly: attempted {seq} after {}",
                        last.seq
                    ),
                ));
            }
        }
        Ok(())
    }

    fn append_payload(&mut self, seq: u64, epoch_id: Option<u32>, gop: &Gop) -> io::Result<()> {
        let offset = self.bytes;
        // Something else changed this file. It is left as it is, and recording goes on in another.
        let found = self.file.metadata()?.len();
        if found != offset {
            self.append_closed = true;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("spool has {found} bytes where {offset} were expected"),
            ));
        }
        let written = match self.write_record(seq, gop) {
            Ok(written) => written,
            Err(error) => {
                // Cut the torn record off, which needs no space, and close.
                self.append_closed = true;
                if let Err(error) = self
                    .file
                    .set_len(self.bytes)
                    .and_then(|()| self.file.sync_data())
                {
                    // `open` ignores the torn record as well.
                    tracing::warn!("Torn spool record was not cut off: {:?}", error.kind());
                }
                return Err(error);
            }
        };
        self.index.push(SpoolIndexEntry {
            seq,
            offset,
            epoch_id,
        });
        self.bytes += written;
        Ok(())
    }

    fn write_record(&mut self, seq: u64, gop: &Gop) -> io::Result<u64> {
        let sink = RecordSink {
            file: &self.file,
            offset: self.bytes,
            #[cfg(test)]
            room: &mut self.room,
        };
        let mut writer = BufWriter::new(sink);
        let written = encode_record(&mut writer, seq, gop);
        // After an error the buffer still holds bytes, and dropping it would write them.
        let _ = writer.into_parts();
        let written = written?;
        self.file.sync_data()?;
        Ok(written)
    }

    /// Legacy payload append. The record remains readable but its epoch is explicitly unknown.
    pub fn append(&mut self, seq: u64, gop: &Gop) -> io::Result<()> {
        self.validate_append(seq)?;
        self.append_payload(seq, None, gop)
    }

    fn ensure_codec_memo(&mut self) -> io::Result<&mut CodecSidecarV2> {
        if self.codec_memo.is_none() {
            let mut sidecar = read_sidecar(&self.path)?.unwrap_or_else(CodecSidecarV2::empty);
            // A sidecar rebuilt from disk (or from nothing) must not drop or change the identity
            // this spool was created with; identity is fixed for the life of the file.
            match (sidecar.source_session_id, self.source_id) {
                (Some(on_disk), Some(expected)) if on_disk != expected => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "codec sidecar for {:?} carries source {on_disk} but the spool was created under {expected}",
                            self.path
                        ),
                    ));
                }
                (None, Some(expected)) => sidecar.source_session_id = Some(expected),
                _ => {}
            }
            self.codec_memo = Some(sidecar);
        }
        Ok(self.codec_memo.as_mut().unwrap())
    }

    fn checkpoint_due(&self) -> bool {
        !self.sidecar_persisted
            || self.checkpoint_retry_pending
            || self.gops_since_sidecar_checkpoint >= SIDECAR_CHECKPOINT_GOPS
            || self.last_sidecar_checkpoint.elapsed() >= SIDECAR_CHECKPOINT_INTERVAL
    }

    fn warn_if_large_registry(&mut self) {
        let epoch_count = self
            .codec_memo
            .as_ref()
            .map_or(0, |sidecar| sidecar.epochs.len());
        if epoch_count > CODEC_EPOCH_WARNING_THRESHOLD && !self.large_registry_warned {
            tracing::warn!(
                "Codec registry for {:?} has {} epochs; the encoder may be changing headers pathologically",
                self.path,
                epoch_count
            );
            self.large_registry_warned = true;
        }
    }

    fn persist_codec_checkpoint(&mut self) -> io::Result<()> {
        if !self.sidecar_dirty {
            return Ok(());
        }
        let sidecar = self
            .codec_memo
            .as_ref()
            .expect("dirty sidecar always has an in-memory document");
        if let Err(error) = write_sidecar(&self.path, sidecar) {
            self.checkpoint_retry_pending = true;
            return Err(error);
        }
        self.sidecar_dirty = false;
        self.sidecar_persisted = true;
        self.checkpoint_retry_pending = false;
        self.gops_since_sidecar_checkpoint = 0;
        self.last_sidecar_checkpoint = Instant::now();
        #[cfg(test)]
        {
            self.sidecar_operations.checkpoint_writes += 1;
        }
        Ok(())
    }

    /// Append a durable v1 payload and update the v2 assignment tail in memory. Full JSON
    /// serialization is limited to the first snapshot and coarse checkpoints.
    pub fn append_evidenced(
        &mut self,
        seq: u64,
        epoch_id: u32,
        gop: &Gop,
        epoch: &CodecEpoch,
    ) -> io::Result<()> {
        self.validate_append(seq)?;
        if epoch.epoch_id != epoch_id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "GOP epoch {epoch_id} does not match evidence epoch {}",
                    epoch.epoch_id
                ),
            ));
        }
        #[cfg(test)]
        {
            self.sidecar_operations.epoch_slot_lookups += 1;
        }
        let memo = self.ensure_codec_memo()?;
        let known = memo.epochs.len();
        let evidence_changed = memo.merge_epoch(epoch)?;
        let completed = evidence_changed && memo.epochs.len() == known;
        self.sidecar_dirty |= evidence_changed;
        self.warn_if_large_registry();
        self.announce(seq, epoch_id)?;
        // The sound header can come after the first group. Without it the footage cannot be played.
        if completed && self.changes_since_checkpoint < CHANGES_AT_ONCE {
            self.changes_since_checkpoint += 1;
            self.persist_codec_checkpoint()?;
        }

        // Payload first makes a crash recoverable: a sidecar can lag and fail closed, but it can
        // never claim an assignment for bytes that were not durably appended.
        self.append_payload(seq, Some(epoch_id), gop)?;
        #[cfg(test)]
        {
            self.sidecar_operations.range_tail_checks += 1;
        }
        let memo = self.ensure_codec_memo()?;
        let first_in_file = memo.ranges.is_empty();
        memo.assign(seq, epoch_id)?;
        self.sidecar_dirty = true;
        self.gops_since_sidecar_checkpoint = self.gops_since_sidecar_checkpoint.saturating_add(1);
        #[cfg(test)]
        {
            self.sidecar_operations.checkpoint_checks += 1;
        }
        if first_in_file || self.checkpoint_due() {
            // Everything so far has its range, so the next groups can follow this one again.
            self.changes_since_checkpoint = 0;
            let memo = self.ensure_codec_memo()?;
            memo.follows = memo.follows.or(Some(FollowingEpoch {
                from_seq: seq + 1,
                epoch_id,
            }));
            self.persist_codec_checkpoint()?;
        }
        Ok(())
    }

    /// Say on the disk which epoch the groups from `seq` on belong to, before the first of them is
    /// written. As long as the settings stay the same, there is nothing to say.
    fn announce(&mut self, seq: u64, epoch_id: u32) -> io::Result<()> {
        let follows = self.ensure_codec_memo()?.follows;
        if follows.is_some_and(|follows| follows.epoch_id == epoch_id) {
            return Ok(());
        }
        let next = (self.changes_since_checkpoint < CHANGES_AT_ONCE).then_some(FollowingEpoch {
            from_seq: seq,
            epoch_id,
        });
        if next == follows {
            return Ok(());
        }
        self.changes_since_checkpoint += 1;
        self.ensure_codec_memo()?.follows = next;
        self.sidecar_dirty = true;
        self.persist_codec_checkpoint()
    }

    /// `append_evidenced` for a GOP committed under `source_id` (the stamp on the ring row / event,
    /// NOT whichever spool is active). A spool without a proven identity, or with a different one,
    /// refuses the payload so its bytes can never be claimed by a foreign session.
    pub fn append_evidenced_from_source(
        &mut self,
        seq: u64,
        epoch_id: u32,
        gop: &Gop,
        epoch: &CodecEpoch,
        source_id: SourceId,
    ) -> io::Result<()> {
        match self.source_id {
            Some(own) if own == source_id => self.append_evidenced(seq, epoch_id, gop, epoch),
            Some(own) => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "GOP seq {seq} was committed under source {source_id} but this spool belongs to {own}"
                ),
            )),
            None => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("spool {:?} has no persisted source identity; refusing seq {seq}", self.path),
            )),
        }
    }

    /// Merge newly observed registry evidence. Missing members may complete an epoch; established
    /// bytes cannot change under an existing ID. Changes share the append checkpoint policy so
    /// pathological codec churn cannot force one full snapshot per GOP.
    pub fn merge_codec_sidecar(&mut self, epochs: &[CodecEpoch]) -> io::Result<()> {
        if epochs.is_empty() {
            return Ok(());
        }
        #[cfg(test)]
        {
            self.sidecar_operations.epoch_slot_lookups += epochs.len() as u64;
        }
        let changed = self.ensure_codec_memo()?.merge_epochs(epochs)?;
        self.sidecar_dirty |= changed;
        self.warn_if_large_registry();
        if self.sidecar_dirty && self.checkpoint_due() {
            self.persist_codec_checkpoint()?;
        }
        Ok(())
    }

    /// Flush payload bytes and all pending in-memory epoch ranges, including a sub-checkpoint tail.
    pub fn flush_codec_sidecar(&mut self) -> io::Result<()> {
        self.file.sync_data()?;
        self.persist_codec_checkpoint()
    }

    /// Compatibility helper for callers that only know the legacy epoch-zero pair.
    pub fn ensure_codec_sidecar(&mut self, avc: Option<&[u8]>, aac: Option<&[u8]>) {
        if avc.is_none() && aac.is_none() {
            return;
        }
        let epoch = CodecEpoch::from_headers(0, avc, aac);
        if let Err(error) = self.merge_codec_sidecar(&[epoch]) {
            tracing::warn!(
                spool = %crate::local_log::path_hint(&self.path),
                error = ?error.kind(),
                "Codec sidecar merge failed"
            );
        }
    }

    /// Capture path, durable boundary, requested index entries, and exact codec evidence without I/O.
    pub fn snapshot_read_range(&self, first: u64, last: u64) -> SpoolReadSnapshot {
        let mut entries = Vec::new();
        let (start, end) = if self.append_order_valid {
            (
                self.index.partition_point(|entry| entry.seq < first),
                self.index.partition_point(|entry| entry.seq <= last),
            )
        } else {
            (0, self.index.len())
        };
        for index in start..end {
            let entry = &self.index[index];
            if entry.seq < first || entry.seq > last {
                continue;
            }
            let end_offset = self
                .index
                .get(index + 1)
                .map_or(self.bytes, |next| next.offset);
            entries.push(SpoolSnapshotEntry {
                seq: entry.seq,
                offset: entry.offset,
                end_offset,
                epoch_id: entry.epoch_id,
            });
        }
        // Records are captured in file-offset order, which the writer only ever appends to. Seqs
        // are additionally ascending while `append_order_valid` holds; after a rewind the index
        // keeps append order, so the seq index below is built from a map rather than assumed sorted.
        debug_assert!(
            entries
                .windows(2)
                .all(|pair| pair[0].offset < pair[1].offset),
            "spool snapshot entries must stay in ascending file-offset order"
        );
        debug_assert!(
            !self.append_order_valid || entries.windows(2).all(|pair| pair[0].seq < pair[1].seq),
            "an intact append order must also be seq-ascending"
        );
        let mut index_by_seq = HashMap::with_capacity(entries.len());
        for (position, entry) in entries.iter().enumerate() {
            index_by_seq.entry(entry.seq).or_insert(position);
        }
        let epoch_ids: BTreeSet<_> = entries.iter().filter_map(|entry| entry.epoch_id).collect();
        let codec_epochs = self
            .codec_memo
            .as_ref()
            .map(|sidecar| {
                epoch_ids
                    .iter()
                    .filter_map(|epoch_id| {
                        sidecar
                            .epochs
                            .get(*epoch_id as usize)
                            .filter(|epoch| epoch.epoch_id == *epoch_id)
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        SpoolReadSnapshot {
            path: self.path.clone(),
            payload: Arc::clone(&self.payload),
            committed_len: self.bytes,
            entries,
            index_by_seq,
            codec_epochs,
            source_id: self.source_id,
        }
    }

    pub fn read_range(&mut self, first: u64, last: u64) -> io::Result<Vec<(u64, Gop)>> {
        let hits: Vec<(u64, u64)> = self
            .index
            .iter()
            .filter(|entry| entry.seq >= first && entry.seq <= last)
            .map(|entry| (entry.seq, entry.offset))
            .collect();
        if hits.is_empty() {
            return Ok(Vec::new());
        }
        let mut reader = BufReader::new(File::open(&self.path)?);
        let mut output = Vec::with_capacity(hits.len());
        for (seq, offset) in hits {
            reader.seek(SeekFrom::Start(offset))?;
            let record_seq = r_u64(&mut reader)?;
            if record_seq != seq {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "spool index out of sync: expected seq {seq} at {offset}, found {record_seq}"
                    ),
                ));
            }
            let pts = Duration::from_micros(r_u64(&mut reader)?);
            let dts = Duration::from_micros(r_u64(&mut reader)?);
            let duration = Duration::from_micros(r_u64(&mut reader)?);
            let frame_count = r_u32(&mut reader)? as usize;
            let mut frames = Vec::with_capacity(frame_count);
            for _ in 0..frame_count {
                let is_video = r_u8(&mut reader)? != 0;
                let timestamp_ms = r_u32(&mut reader)?;
                let len = r_u32(&mut reader)? as usize;
                let mut data = vec![0u8; len];
                reader.read_exact(&mut data)?;
                frames.push(MediaFrame {
                    data,
                    timestamp_ms,
                    is_video,
                });
            }
            output.push((
                seq,
                Gop {
                    frames,
                    pts,
                    dts,
                    duration,
                    video_codec: Default::default(),
                    audio_codec: Default::default(),
                    arrival_time_us: 0,
                },
            ));
        }
        Ok(output)
    }

    /// Load the codec registry, PRESERVING why it is unavailable. `Ok(None)` is a successful read
    /// proving there is no sidecar document; `Err` is a read that failed and may succeed later.
    /// Collapsing those two is what made a transient read look like proven absent ownership.
    fn load_codec_sidecar_evidence(&mut self) -> io::Result<Option<CodecSidecarV2>> {
        if let Some(sidecar) = &self.codec_memo {
            return Ok(Some(sidecar.clone()));
        }
        match read_sidecar(&self.path) {
            Ok(Some(sidecar)) => {
                self.codec_memo = Some(sidecar.clone());
                Ok(Some(sidecar))
            }
            Ok(None) => Ok(None),
            Err(error) => {
                tracing::warn!(
                    spool = %crate::local_log::path_hint(&self.path),
                    error = ?error.kind(),
                    "Codec sidecar read failed"
                );
                Err(error)
            }
        }
    }

    fn load_codec_sidecar(&mut self) -> Option<CodecSidecarV2> {
        self.load_codec_sidecar_evidence().ok().flatten()
    }

    /// The settings that this file names last. `None` for a file from before there were several.
    pub fn newest_codec_epoch(&self) -> Option<CodecEpoch> {
        let sidecar = self.codec_memo.as_ref()?;
        (!self.legacy_epoch_zero_authorized)
            .then(|| sidecar.epochs.last().cloned())
            .flatten()
    }

    /// Legacy playback accessor: epoch zero preserves the prior first-header behavior.
    pub fn read_codec_sidecar(&mut self) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
        self.read_codec_epoch(0).unwrap_or((None, None))
    }

    pub fn read_codec_epoch(
        &mut self,
        epoch_id: u32,
    ) -> Option<(Option<Vec<u8>>, Option<Vec<u8>>)> {
        self.load_codec_sidecar()?
            .epochs
            .iter()
            .find(|epoch| epoch.epoch_id == epoch_id)
            .and_then(CodecEpoch::header_bytes)
    }

    /// `read_codec_epoch` with the CAUSE preserved, for callers that must tell a failed read apart
    /// from a successful one proving the registry holds no usable definition.
    pub fn read_codec_epoch_evidence(&mut self, epoch_id: u32) -> CodecEpochEvidence {
        match self.load_codec_sidecar_evidence() {
            Err(_) => CodecEpochEvidence::Unreadable,
            Ok(None) => CodecEpochEvidence::Absent,
            Ok(Some(sidecar)) => sidecar
                .epochs
                .iter()
                .find(|epoch| epoch.epoch_id == epoch_id)
                .and_then(CodecEpoch::header_bytes)
                .map_or(CodecEpochEvidence::Absent, CodecEpochEvidence::Found),
        }
    }

    /// Whether a record with NO recorded epoch assignment may be read as epoch zero. True only
    /// for a pre-v2 sidecar document (see `sidecar_document_is_legacy`); never inferred from
    /// header equality, an empty range list, or a missing sidecar.
    pub fn legacy_epoch_zero_authorized(&self) -> bool {
        self.legacy_epoch_zero_authorized
    }

    /// Exact per-record epoch evidence for the SELECTED runs. Returns the distinct ASSIGNED epoch
    /// IDs in first-seen order, plus whether any selected record is unassigned or absent from the
    /// index. Membership is exact: every sequence inside each run is consulted individually, so a
    /// record an assembled plan excluded contributes nothing and a gap cannot pass unnoticed.
    pub fn selected_epoch_assignments(&self, runs: &[(u64, u64)]) -> (Vec<u32>, bool) {
        let mut assigned: Vec<u32> = Vec::new();
        let mut unassigned = false;
        for &(first, last) in runs {
            let mut seen: std::collections::HashSet<u64> = std::collections::HashSet::new();
            for entry in self
                .index
                .iter()
                .filter(|entry| entry.seq >= first && entry.seq <= last)
            {
                seen.insert(entry.seq);
                match entry.epoch_id {
                    Some(id) => {
                        if !assigned.contains(&id) {
                            assigned.push(id);
                        }
                    }
                    // Present but unassigned: unknown provenance, never epoch zero.
                    None => unassigned = true,
                }
            }
            // A selected sequence with no index entry at all is equally unknown, and a gap must
            // not pass unnoticed just because its neighbours are assigned.
            let expected = last.saturating_sub(first).saturating_add(1) as usize;
            if seen.len() != expected {
                unassigned = true;
            }
        }
        (assigned, unassigned)
    }

    /// Ordered distinct assignments for records in an inclusive range. `None` is retained for old
    /// payloads or records with no v2 side-index entry.
    pub fn epoch_ids_for_seq_range(&self, first: u64, last: u64) -> Vec<Option<u32>> {
        let mut output = Vec::new();
        for entry in self
            .index
            .iter()
            .filter(|entry| entry.seq >= first && entry.seq <= last)
        {
            if output.last().copied() != Some(entry.epoch_id) {
                output.push(entry.epoch_id);
            }
        }
        output
    }

    pub fn first_seq(&self) -> Option<u64> {
        self.index.first().map(|entry| entry.seq)
    }
    pub fn last_seq(&self) -> Option<u64> {
        self.index.last().map(|entry| entry.seq)
    }
    /// No new group may get this number or a lower one.
    pub fn highest_known(&self) -> Option<u64> {
        let in_file = self.index.iter().map(|entry| entry.seq);
        self.highest_known.max(in_file.filter(is_plausible).max())
    }

    pub fn holds(&self, seq: u64) -> bool {
        self.index.iter().any(|entry| entry.seq == seq)
    }

    pub fn max_seq(&self) -> Option<u64> {
        self.index.iter().map(|entry| entry.seq).max()
    }
    pub fn gop_count(&self) -> usize {
        self.index.len()
    }
    pub fn bytes_written(&self) -> u64 {
        self.bytes
    }
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(test)]
    fn sidecar_operation_counts(&self) -> SidecarOperationCounts {
        self.sidecar_operations
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gop(pts_ms: u64, payload: &[u8]) -> Gop {
        Gop {
            frames: vec![
                MediaFrame {
                    data: payload.to_vec(),
                    timestamp_ms: pts_ms as u32,
                    is_video: true,
                },
                MediaFrame {
                    data: vec![0xAA; 7],
                    timestamp_ms: pts_ms as u32 + 5,
                    is_video: false,
                },
            ],
            pts: Duration::from_millis(pts_ms),
            dts: Duration::from_millis(pts_ms),
            duration: Duration::from_millis(1000),
            video_codec: Default::default(),
            audio_codec: Default::default(),
            arrival_time_us: 0,
        }
    }

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "rf-spool-test-{name}-{}.gopspool",
            std::process::id()
        ))
    }

    fn cleanup(path: &Path) {
        let _ = fs::remove_file(sidecar_path(path));
        let _ = fs::remove_file(path);
    }

    // A corrupt frame length that still sits inside the captured committed length must be refused
    // before anything is allocated for it: the u32 field can name 4 GiB inside a 65 byte record.
    #[test]
    fn corrupt_frame_length_inside_committed_length_is_refused_before_allocating() {
        let path = tmp("corrupt-frame-len");
        cleanup(&path);
        let mut spool = GopSpool::create(&path).unwrap();
        spool.append(0, &gop(0, &[1, 2, 3, 4])).unwrap();
        spool.append(1, &gop(1000, &[5, 6, 7, 8])).unwrap();
        let snapshot = spool.snapshot_read_range(0, 1);
        let committed = snapshot.committed_len();
        assert_eq!(committed, fs::metadata(&path).unwrap().len());

        // Record 0 starts at byte 0, so its first frame's u32 length field is at 36 + 1 + 4.
        const FIRST_FRAME_LEN_OFFSET: u64 = 8 * 4 + 4 + 1 + 4;
        {
            let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.seek(SeekFrom::Start(FIRST_FRAME_LEN_OFFSET)).unwrap();
            file.write_all(&u32::MAX.to_le_bytes()).unwrap();
        }
        // Nothing was appended or truncated: the corruption is wholly inside committed_len.
        assert_eq!(committed, fs::metadata(&path).unwrap().len());

        let mut reader = snapshot.open_reader().unwrap();
        let error = reader.read_gop(0).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof, "{error}");
        // This exact message only comes from the pre-allocation bounds check.
        assert!(
            error
                .to_string()
                .contains("spool frame payload exceeds captured snapshot boundary"),
            "unexpected error {error}"
        );
        // The refusal is per record: the untouched neighbour still reads.
        assert!(reader.read_gop(1).unwrap().is_some());
        cleanup(&path);
    }

    #[test]
    fn round_trips_gops_byte_exact() {
        let path = tmp("roundtrip");
        cleanup(&path);
        let mut spool = GopSpool::create(&path).unwrap();
        let first = gop(0, &[1, 2, 3, 4]);
        let second = gop(1000, &[9; 4096]);
        spool.append(0, &first).unwrap();
        spool.append(1, &second).unwrap();
        let got = spool.read_range(0, 1).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[1].1.frames[0].data, second.frames[0].data);
        cleanup(&path);
    }

    #[test]
    fn range_read_returns_only_requested_window() {
        let path = tmp("range");
        cleanup(&path);
        let mut spool = GopSpool::create(&path).unwrap();
        for seq in 0..10u64 {
            spool
                .append(seq, &gop(seq * 1000, &[seq as u8; 16]))
                .unwrap();
        }
        assert_eq!(
            spool
                .read_range(3, 6)
                .unwrap()
                .iter()
                .map(|(seq, _)| *seq)
                .collect::<Vec<_>>(),
            vec![3, 4, 5, 6]
        );
        cleanup(&path);
    }

    /// A transcript reads an older Take while recording goes on. On Windows this used to move the place
    /// where the next group is written.
    #[test]
    fn a_read_between_two_recordings_does_not_move_the_writer() {
        let path = tmp("read-between");
        cleanup(&path);
        let mut spool = GopSpool::create(&path).unwrap();
        let payload = |seq: u64| vec![seq as u8; 9_000 + seq as usize];
        for seq in 1..6u64 {
            spool.append(seq, &gop(seq * 1000, &payload(seq))).unwrap();
            let snapshot = spool.snapshot_read_range(1, 1);
            let mut reader = snapshot.open_reader().unwrap();
            assert_eq!(
                reader.read_gop(1).unwrap().unwrap().frames[0].data,
                payload(1)
            );
        }
        drop(spool);
        let mut reopened = GopSpool::open(&path).unwrap();
        assert!(reopened.can_append());
        let read = reopened.read_range(1, 5).unwrap();
        assert_eq!(read.len(), 5);
        for (seq, gop) in read {
            assert_eq!(gop.frames[0].data, payload(seq), "group {seq}");
        }
        cleanup(&path);
    }

    #[test]
    fn damage_in_the_middle_changes_nothing_on_the_disk() {
        let path = tmp("damaged-middle");
        cleanup(&path);
        let epoch = CodecEpoch::from_headers(0, Some(&[1]), Some(&[2]));
        let mut spool = GopSpool::create(&path).unwrap();
        for seq in 1..7u64 {
            spool
                .append_evidenced(seq, 0, &gop(seq * 1000, &[seq as u8; 100]), &epoch)
                .unwrap();
        }
        spool.flush_codec_sidecar().unwrap();
        let third = spool.index[2].offset as usize;
        drop(spool);
        // The length of the first frame of the third group.
        let whole = fs::read(&path).unwrap();
        for damage in [[0xff, 0xff, 0xff, 0x7f], [0, 0, 0, 0]] {
            let mut bytes = whole.clone();
            bytes[third + 41..third + 45].copy_from_slice(&damage);
            fs::write(&path, &bytes).unwrap();
            let sidecar = fs::read(sidecar_path(&path)).unwrap();

            let mut opened = GopSpool::open(&path).unwrap();
            assert_eq!(opened.read_range(1, 6).unwrap().len(), 2);
            assert!(!opened.can_append());
            assert_eq!(opened.highest_known(), Some(6));
            assert!(opened.holds(2) && !opened.holds(3));
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert_eq!(fs::read(sidecar_path(&path)).unwrap(), sidecar);
        }
        cleanup(&path);
    }

    #[test]
    fn a_file_that_something_else_changed_is_left_alone() {
        for change in [7i64, -7] {
            let path = tmp("changed-outside");
            cleanup(&path);
            let mut spool = GopSpool::create(&path).unwrap();
            spool.append(1, &gop(1000, &[1; 50])).unwrap();
            let other = fs::OpenOptions::new().write(true).open(&path).unwrap();
            let len = other.metadata().unwrap().len();
            other
                .set_len(len.checked_add_signed(change).unwrap())
                .unwrap();
            let before = fs::read(&path).unwrap();
            assert!(spool.append(2, &gop(2000, &[2; 50])).is_err());
            assert!(!spool.can_append());
            assert_eq!(fs::read(&path).unwrap(), before);
            cleanup(&path);
        }
    }

    #[test]
    fn append_rejects_non_increasing_seq_before_writing() {
        let path = tmp("append-order");
        cleanup(&path);
        let mut spool = GopSpool::create(&path).unwrap();
        spool.append(5, &gop(5_000, &[5; 8])).unwrap();
        let bytes_before = spool.bytes_written();
        let file_len_before = fs::metadata(&path).unwrap().len();
        for rejected in [5, 4] {
            assert_eq!(
                spool
                    .append(rejected, &gop(rejected * 1_000, &[9; 64]))
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
            assert_eq!(spool.bytes_written(), bytes_before);
            assert_eq!(fs::metadata(&path).unwrap().len(), file_len_before);
        }
        cleanup(&path);
    }

    #[test]
    fn gaps_are_absent_not_errors() {
        let path = tmp("gaps");
        cleanup(&path);
        let mut spool = GopSpool::create(&path).unwrap();
        spool.append(2, &gop(2000, &[2; 8])).unwrap();
        spool.append(5, &gop(5000, &[5; 8])).unwrap();
        assert_eq!(
            spool
                .read_range(0, 9)
                .unwrap()
                .iter()
                .map(|(seq, _)| *seq)
                .collect::<Vec<_>>(),
            vec![2, 5]
        );
        cleanup(&path);
    }

    #[test]
    fn open_rebuilds_index_from_disk_across_a_restart() {
        let path = tmp("reopen");
        cleanup(&path);
        {
            let mut spool = GopSpool::create(&path).unwrap();
            for seq in 10..15u64 {
                spool
                    .append(seq, &gop(seq * 1000, &[seq as u8; 64]))
                    .unwrap();
            }
        }
        let mut spool = GopSpool::open(&path).unwrap();
        assert_eq!(spool.first_seq(), Some(10));
        assert_eq!(spool.last_seq(), Some(14));
        assert_eq!(spool.read_range(12, 13).unwrap().len(), 2);
        assert_eq!(spool.epoch_ids_for_seq_range(10, 14), vec![None]);
        cleanup(&path);
    }

    #[test]
    fn open_reports_numeric_max_for_malformed_sequence_order() {
        let path = tmp("malformed-order");
        let tail_path = tmp("malformed-order-tail");
        cleanup(&path);
        cleanup(&tail_path);
        {
            let mut first = GopSpool::create(&path).unwrap();
            first.append(11, &gop(11_000, &[11; 8])).unwrap();
        }
        {
            let mut tail = GopSpool::create(&tail_path).unwrap();
            tail.append(10, &gop(10_000, &[10; 8])).unwrap();
        }
        let tail_bytes = fs::read(&tail_path).unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&tail_bytes)
            .unwrap();
        let mut spool = GopSpool::open(&path).unwrap();
        assert!(!spool.append_order_valid);
        assert_eq!(spool.max_seq(), Some(11));
        assert_eq!(
            spool.append(12, &gop(12_000, &[12; 8])).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        cleanup(&path);
        cleanup(&tail_path);
    }

    #[test]
    fn delayed_aac_completes_epoch_zero_in_sidecar() {
        let path = tmp("delayed-aac");
        cleanup(&path);
        let avc = vec![0x17, 0x00, 1];
        let aac = vec![0xAF, 0x00, 2];
        let mut spool = GopSpool::create(&path).unwrap();
        let avc_only = CodecEpoch::from_headers(0, Some(&avc), None);
        spool
            .append_evidenced(0, 0, &gop(0, &[1]), &avc_only)
            .unwrap();
        assert_eq!(spool.read_codec_epoch(0), Some((Some(avc.clone()), None)));
        // The delayed member is the final stream evidence. No later GOP is needed to persist it.
        spool
            .merge_codec_sidecar(&[CodecEpoch::from_headers(0, Some(&avc), Some(&aac))])
            .unwrap();
        spool.flush_codec_sidecar().unwrap();
        drop(spool);
        let mut reopened = GopSpool::open(&path).unwrap();
        assert_eq!(reopened.read_codec_epoch(0), Some((Some(avc), Some(aac))));
        cleanup(&path);
    }

    #[test]
    fn established_sidecar_bytes_cannot_be_overwritten() {
        let path = tmp("sidecar-no-overwrite");
        cleanup(&path);
        let mut spool = GopSpool::create(&path).unwrap();
        spool
            .merge_codec_sidecar(&[CodecEpoch::from_headers(0, Some(&[1, 2]), None)])
            .unwrap();
        assert_eq!(
            spool
                .merge_codec_sidecar(&[CodecEpoch::from_headers(0, Some(&[9, 9]), None)])
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(spool.read_codec_epoch(0), Some((Some(vec![1, 2]), None)));
        cleanup(&path);
    }

    #[test]
    fn evidenced_assignments_round_trip_across_epoch_boundary() {
        let path = tmp("epoch-range");
        cleanup(&path);
        let epochs = vec![
            CodecEpoch::from_headers(0, Some(&[1]), Some(&[2])),
            CodecEpoch::from_headers(1, Some(&[3]), Some(&[4])),
        ];
        {
            let mut spool = GopSpool::create(&path).unwrap();
            spool
                .append_evidenced(10, 0, &gop(10_000, &[10]), &epochs[0])
                .unwrap();
            spool
                .append_evidenced(11, 0, &gop(11_000, &[11]), &epochs[0])
                .unwrap();
            spool
                .append_evidenced(12, 1, &gop(12_000, &[12]), &epochs[1])
                .unwrap();
            spool.flush_codec_sidecar().unwrap();
        }
        let mut reopened = GopSpool::open(&path).unwrap();
        assert_eq!(
            reopened.epoch_ids_for_seq_range(10, 12),
            vec![Some(0), Some(1)]
        );
        assert_eq!(
            reopened.read_codec_epoch(1),
            Some((Some(vec![3]), Some(vec![4])))
        );
        cleanup(&path);
    }

    #[test]
    fn registry_preload_allows_first_payload_on_nonzero_epoch() {
        let path = tmp("nonzero-first-epoch");
        cleanup(&path);
        let epochs = vec![
            CodecEpoch::from_headers(0, Some(&[1]), Some(&[2])),
            CodecEpoch::from_headers(1, Some(&[3]), Some(&[4])),
        ];
        {
            let mut spool = GopSpool::create(&path).unwrap();
            spool.merge_codec_sidecar(&epochs).unwrap();
            spool
                .append_evidenced(20, 1, &gop(20_000, &[20]), &epochs[1])
                .unwrap();
            spool.flush_codec_sidecar().unwrap();
        }
        let mut reopened = GopSpool::open(&path).unwrap();
        assert_eq!(reopened.epoch_ids_for_seq_range(20, 20), vec![Some(1)]);
        assert_eq!(
            reopened.read_codec_epoch(1),
            Some((Some(vec![3]), Some(vec![4])))
        );
        cleanup(&path);
    }

    #[test]
    fn old_sidecar_reads_as_epoch_zero_but_old_payload_epoch_is_unknown() {
        let path = tmp("old-sidecar");
        cleanup(&path);
        let avc = vec![1, 2, 3];
        let legacy = serde_json::json!({
            "avc_seq_b64": base64::engine::general_purpose::STANDARD.encode(&avc),
            "aac_seq_b64": null
        });
        {
            let mut spool = GopSpool::create(&path).unwrap();
            spool.append(7, &gop(7_000, &[7])).unwrap();
        }
        fs::write(sidecar_path(&path), serde_json::to_vec(&legacy).unwrap()).unwrap();
        let mut reopened = GopSpool::open(&path).unwrap();
        assert_eq!(reopened.read_codec_epoch(0), Some((Some(avc), None)));
        assert_eq!(reopened.epoch_ids_for_seq_range(7, 7), vec![None]);
        cleanup(&path);
    }

    /// The epoch-zero licence is granted by the DOCUMENT SHAPE, using the same strict predicate
    /// retention applies. A missing `version` key is not enough on its own.
    #[test]
    fn only_a_strictly_shaped_pre_v2_document_authorizes_epoch_zero() {
        let encoded = base64::engine::general_purpose::STANDARD.encode([1, 2, 3]);
        let cases: Vec<(&str, serde_json::Value, bool)> = vec![
            (
                "proven-legacy",
                serde_json::json!({ "avc_seq_b64": encoded, "aac_seq_b64": null }),
                true,
            ),
            // Versionless, but carrying a key the pre-v2 writer never wrote: unrecognized data,
            // not proof of a single whole-payload configuration.
            (
                "extra-key",
                serde_json::json!({ "avc_seq_b64": encoded, "ranges": [] }),
                false,
            ),
            // Versionless and well-keyed, but recording no header at all.
            (
                "no-header",
                serde_json::json!({ "avc_seq_b64": null, "aac_seq_b64": null }),
                false,
            ),
            // Versionless with a header that is not decodable.
            (
                "bad-base64",
                serde_json::json!({ "avc_seq_b64": "!!!not base64!!!" }),
                false,
            ),
            ("not-an-object", serde_json::json!([1, 2, 3]), false),
            ("empty-object", serde_json::json!({}), false),
        ];
        for (name, document, authorized) in cases {
            let path = tmp(&format!("legacy-shape-{name}"));
            cleanup(&path);
            {
                let mut spool = GopSpool::create(&path).unwrap();
                spool.append(7, &gop(7_000, &[7])).unwrap();
            }
            fs::write(sidecar_path(&path), serde_json::to_vec(&document).unwrap()).unwrap();
            // A document the reader cannot parse at all must not open as authorized either.
            if let Ok(spool) = GopSpool::open(&path) {
                assert_eq!(
                    spool.legacy_epoch_zero_authorized(),
                    authorized,
                    "{name} authorization"
                );
            } else {
                assert!(!authorized, "{name} failed to open but was expected legacy");
            }
            cleanup(&path);
        }
    }

    /// A v2 spool is never covered by the legacy licence, so an unassigned record stays unknown
    /// even though epoch zero exists and reads perfectly well.
    #[test]
    fn a_v2_spool_never_reads_an_unassigned_record_as_epoch_zero() {
        let path = tmp("v2-unassigned");
        cleanup(&path);
        let epoch = CodecEpoch::from_headers(0, Some(&[1]), Some(&[2]));
        {
            let mut spool = GopSpool::create(&path).unwrap();
            spool.merge_codec_sidecar(&[epoch.clone()]).unwrap();
            // `append` (no evidence) leaves the record unassigned on purpose.
            spool.append(30, &gop(30_000, &[30])).unwrap();
            spool.flush_codec_sidecar().unwrap();
        }
        let mut reopened = GopSpool::open(&path).unwrap();
        assert!(!reopened.legacy_epoch_zero_authorized());
        let (assigned, unassigned) = reopened.selected_epoch_assignments(&[(30, 30)]);
        assert!(assigned.is_empty());
        assert!(unassigned);
        // Epoch zero is readable; being readable is not authorization to own the record.
        assert_eq!(
            reopened.read_codec_epoch_evidence(0),
            CodecEpochEvidence::Found((Some(vec![1]), Some(vec![2])))
        );
        cleanup(&path);
    }

    /// A successful read that yields no definition is `Absent`, which a caller must not confuse
    /// with a read that failed.
    #[test]
    fn an_undefined_epoch_reads_as_absent_not_as_a_failed_read() {
        let path = tmp("epoch-absent");
        cleanup(&path);
        let epoch = CodecEpoch::from_headers(0, Some(&[1]), Some(&[2]));
        let mut spool = GopSpool::create(&path).unwrap();
        spool.merge_codec_sidecar(&[epoch]).unwrap();
        spool.flush_codec_sidecar().unwrap();
        assert!(matches!(
            spool.read_codec_epoch_evidence(0),
            CodecEpochEvidence::Found(_)
        ));
        assert_eq!(
            spool.read_codec_epoch_evidence(7),
            CodecEpochEvidence::Absent
        );
        cleanup(&path);
    }

    /// A selected sequence with no index entry is as unknown as an unassigned one: a gap must not
    /// pass because its neighbours are assigned.
    #[test]
    fn a_gap_inside_a_selected_run_is_unassigned_evidence() {
        let path = tmp("selected-gap");
        cleanup(&path);
        let epoch = CodecEpoch::from_headers(0, Some(&[1]), Some(&[2]));
        let mut spool = GopSpool::create(&path).unwrap();
        spool.merge_codec_sidecar(&[epoch.clone()]).unwrap();
        spool
            .append_evidenced(40, 0, &gop(40_000, &[40]), &epoch)
            .unwrap();
        spool
            .append_evidenced(42, 0, &gop(42_000, &[42]), &epoch)
            .unwrap();
        // The two records alone are fully assigned.
        assert_eq!(
            spool.selected_epoch_assignments(&[(40, 40), (42, 42)]),
            (vec![0], false)
        );
        // Asking for the run that spans the hole reports the hole.
        assert_eq!(
            spool.selected_epoch_assignments(&[(40, 42)]),
            (vec![0], true)
        );
        cleanup(&path);
    }

    #[test]
    fn sidecar_ahead_of_payload_is_pruned_and_retry_append_succeeds() {
        let path = tmp("sidecar-ahead-retry");
        cleanup(&path);
        let epoch = CodecEpoch::from_headers(0, Some(&[1]), Some(&[2]));
        {
            let mut spool = GopSpool::create(&path).unwrap();
            spool.append(10, &gop(10_000, &[10])).unwrap();
        }
        let mut ahead = CodecSidecarV2::empty();
        ahead.merge_epoch(&epoch).unwrap();
        ahead.assign(10, 0).unwrap();
        ahead.assign(11, 0).unwrap();
        write_sidecar(&path, &ahead).unwrap();

        let mut reopened = GopSpool::open(&path).unwrap();
        let repaired = read_sidecar(&path).unwrap().unwrap();
        assert_eq!(repaired.ranges.last().unwrap().last_seq, 10);
        reopened
            .append_evidenced(11, 0, &gop(11_000, &[11]), &epoch)
            .unwrap();
        reopened.flush_codec_sidecar().unwrap();
        drop(reopened);

        let reopened = GopSpool::open(&path).unwrap();
        assert_eq!(reopened.epoch_ids_for_seq_range(10, 11), vec![Some(0)]);
        cleanup(&path);
    }

    /// A group whose first video frame is `head`, as it comes from OBS.
    fn from_obs(seq: u64, head: &[u8]) -> Gop {
        gop(seq * 1_000, head)
    }

    /// The app is killed before the next checkpoint: nothing is flushed, and what is on the disk stays.
    fn killed(spool: GopSpool) {
        std::mem::forget(spool);
    }

    #[test]
    fn a_short_recording_that_was_killed_knows_its_configuration() {
        let path = tmp("killed-early");
        cleanup(&path);
        let first = CodecEpoch::from_headers(0, Some(&[0x17, 0, 1]), Some(&[0xaf, 0, 2]));
        let second = CodecEpoch::from_headers(1, Some(&[0x17, 0, 9]), Some(&[0xaf, 0, 2]));
        let mut spool = GopSpool::create(&path).unwrap();
        // As in a recording: the headers are known before Start is pressed.
        spool.merge_codec_sidecar(&[first.clone()]).unwrap();
        for seq in 5..14 {
            spool
                .append_evidenced(seq, 0, &from_obs(seq, &[0x17, 1]), &first)
                .unwrap();
        }
        // The settings change, and recording goes on after a gap.
        for seq in 20..23 {
            spool
                .append_evidenced(seq, 1, &from_obs(seq, &[0x17, 1]), &second)
                .unwrap();
        }
        let writes = spool.sidecar_operation_counts().checkpoint_writes;
        killed(spool);
        let opened = GopSpool::open(&path).unwrap();
        assert_eq!(opened.epoch_ids_for_seq_range(5, 13), [Some(0)]);
        assert_eq!(opened.epoch_ids_for_seq_range(20, 22), [Some(1)]);
        assert_eq!(writes, 4, "not one for each group");
        cleanup(&path);
    }

    #[test]
    fn a_sound_header_that_comes_late_is_on_the_disk_with_the_next_group() {
        let path = tmp("late-sound-header");
        cleanup(&path);
        let silent = CodecEpoch::from_headers(0, Some(&[0x17, 0, 1]), None);
        let whole = CodecEpoch::from_headers(0, Some(&[0x17, 0, 1]), Some(&[0xaf, 0, 2]));
        let mut spool = GopSpool::create(&path).unwrap();
        for (seq, epoch) in [(5, &silent), (6, &whole), (7, &whole)] {
            spool
                .append_evidenced(seq, 0, &from_obs(seq, &[0x17, 1]), epoch)
                .unwrap();
        }
        assert_eq!(spool.sidecar_operation_counts().checkpoint_writes, 3);
        killed(spool);
        let mut opened = GopSpool::open(&path).unwrap();
        assert_eq!(opened.epoch_ids_for_seq_range(5, 7), [Some(0)]);
        let headers = opened.read_codec_epoch(0).unwrap();
        assert_eq!(headers.1, Some(vec![0xaf, 0, 2]));
        cleanup(&path);
    }

    #[test]
    fn payload_ahead_of_sidecar_reopens_with_unknown_epoch_tail() {
        let path = tmp("payload-ahead");
        cleanup(&path);
        let epoch = CodecEpoch::from_headers(0, Some(&[1]), Some(&[2]));
        {
            let mut spool = GopSpool::create(&path).unwrap();
            spool.append(20, &gop(20_000, &[20])).unwrap();
            spool.append(21, &gop(21_000, &[21])).unwrap();
        }
        let mut behind = CodecSidecarV2::empty();
        behind.merge_epoch(&epoch).unwrap();
        behind.assign(20, 0).unwrap();
        write_sidecar(&path, &behind).unwrap();

        let reopened = GopSpool::open(&path).unwrap();
        assert_eq!(
            reopened.epoch_ids_for_seq_range(20, 21),
            vec![Some(0), None]
        );
        cleanup(&path);
    }

    #[test]
    fn per_gop_sidecar_operations_stay_constant_as_ranges_grow() {
        let path = tmp("sidecar-scaling");
        cleanup(&path);
        let epoch = CodecEpoch::from_headers(0, Some(&[1]), Some(&[2]));
        let mut spool = GopSpool::create(&path).unwrap();
        spool.append_evidenced(0, 0, &gop(0, &[0]), &epoch).unwrap();

        let before_early = spool.sidecar_operation_counts();
        spool
            .append_evidenced(2, 0, &gop(2_000, &[2]), &epoch)
            .unwrap();
        let after_early = spool.sidecar_operation_counts();
        for index in 2..100u64 {
            let seq = index * 2;
            spool
                .append_evidenced(seq, 0, &gop(seq * 1_000, &[index as u8]), &epoch)
                .unwrap();
        }
        let before_late = spool.sidecar_operation_counts();
        spool
            .append_evidenced(200, 0, &gop(200_000, &[200]), &epoch)
            .unwrap();
        let after_late = spool.sidecar_operation_counts();

        let delta = |after: SidecarOperationCounts, before: SidecarOperationCounts| {
            (
                after.epoch_slot_lookups - before.epoch_slot_lookups,
                after.range_tail_checks - before.range_tail_checks,
                after.checkpoint_checks - before.checkpoint_checks,
            )
        };
        assert_eq!(delta(after_early, before_early), (1, 1, 1));
        assert_eq!(delta(after_late, before_late), (1, 1, 1));
        assert_eq!(spool.codec_memo.as_ref().unwrap().ranges.len(), 101);
        assert!(spool.sidecar_operation_counts().checkpoint_writes < 101);
        spool.flush_codec_sidecar().unwrap();
        cleanup(&path);
    }

    #[test]
    fn alternating_codec_headers_are_bounded_by_checkpoint_policy() {
        let path = tmp("alternating-codec-checkpoints");
        cleanup(&path);
        let mut spool = GopSpool::create(&path).unwrap();

        for seq in 0..8u64 {
            let header = if seq % 2 == 0 { [1] } else { [2] };
            let epoch = CodecEpoch::from_headers(seq as u32, Some(&header), Some(&[3]));
            spool
                .append_evidenced(seq, seq as u32, &gop(seq * 1_000, &[seq as u8]), &epoch)
                .unwrap();
        }
        // The first group costs two writes. Three changes are written before their groups, and the next
        // one says that nothing can be said any more. The rest stays in memory.
        assert_eq!(spool.sidecar_operation_counts().checkpoint_writes, 6);

        for seq in 8..65u64 {
            let header = if seq % 2 == 0 { [1] } else { [2] };
            let epoch = CodecEpoch::from_headers(seq as u32, Some(&header), Some(&[3]));
            spool
                .append_evidenced(seq, seq as u32, &gop(seq * 1_000, &[seq as u8]), &epoch)
                .unwrap();
        }
        assert!(spool.sidecar_operation_counts().checkpoint_writes <= 6);
        spool.flush_codec_sidecar().unwrap();
        cleanup(&path);
    }

    #[test]
    fn large_registry_warning_does_not_force_an_extra_snapshot() {
        let path = tmp("large-registry-warning");
        cleanup(&path);
        let mut spool = GopSpool::create(&path).unwrap();
        let initial = (0..CODEC_EPOCH_WARNING_THRESHOLD)
            .map(|id| CodecEpoch::from_headers(id as u32, Some(&[id as u8]), Some(&[3])))
            .collect::<Vec<_>>();
        spool.merge_codec_sidecar(&initial).unwrap();
        assert_eq!(spool.sidecar_operation_counts().checkpoint_writes, 1);
        assert!(!spool.large_registry_warned);

        let extra =
            CodecEpoch::from_headers(CODEC_EPOCH_WARNING_THRESHOLD as u32, Some(&[0]), Some(&[4]));
        spool.merge_codec_sidecar(&[extra]).unwrap();
        assert!(spool.large_registry_warned);
        assert_eq!(spool.sidecar_operation_counts().checkpoint_writes, 1);
        spool.flush_codec_sidecar().unwrap();
        cleanup(&path);
    }

    #[test]
    fn v2_sidecar_keeps_legacy_epoch_zero_fields_for_rollback() {
        #[derive(Deserialize)]
        struct OldParserShape {
            avc_seq_b64: Option<String>,
            aac_seq_b64: Option<String>,
        }

        let path = tmp("rollback-fields");
        cleanup(&path);
        let avc = vec![0x17, 0, 1, 2];
        let aac = vec![0xAF, 0, 3, 4];
        let epoch = CodecEpoch::from_headers(0, Some(&avc), Some(&aac));
        let mut spool = GopSpool::create(&path).unwrap();
        spool.append_evidenced(0, 0, &gop(0, &[1]), &epoch).unwrap();
        spool.flush_codec_sidecar().unwrap();

        let old: OldParserShape =
            serde_json::from_slice(&fs::read(sidecar_path(&path)).unwrap()).unwrap();
        let decode = |value: Option<String>| {
            value.map(|text| {
                base64::engine::general_purpose::STANDARD
                    .decode(text)
                    .unwrap()
            })
        };
        assert_eq!(decode(old.avc_seq_b64), Some(avc));
        assert_eq!(decode(old.aac_seq_b64), Some(aac));
        cleanup(&path);
    }

    #[test]
    fn retention_sweep_removes_codec_sidecars_with_their_spools() {
        let data_dir =
            std::env::temp_dir().join(format!("rf-spool-sweep-codec-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data_dir);
        let dir = data_dir.join("spool");
        fs::create_dir_all(&dir).unwrap();
        for timestamp in [100, 200] {
            let path = dir.join(format!("session-{timestamp}.gopspool"));
            let mut spool = GopSpool::create(&path).unwrap();
            spool.ensure_codec_sidecar(Some(&[1, 2, 3]), None);
        }
        GopSpool::sweep_keep_newest(&data_dir, 1);
        assert!(!sidecar_path(&dir.join("session-100.gopspool")).exists());
        assert!(sidecar_path(&dir.join("session-200.gopspool")).exists());
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn pinned_old_spool_survives_while_unpinned_candidate_is_swept() {
        let data_dir =
            std::env::temp_dir().join(format!("rf-spool-sweep-pinned-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data_dir);
        let dir = data_dir.join("spool");
        fs::create_dir_all(&dir).unwrap();
        let epoch = CodecEpoch::from_headers(0, Some(&[1]), Some(&[2]));
        for (timestamp, seq) in [(100, 10), (200, 20), (300, 30)] {
            let path = dir.join(format!("session-{timestamp}.gopspool"));
            let mut spool = GopSpool::create(&path).unwrap();
            spool
                .append_evidenced(seq, 0, &gop(seq * 1_000, &[seq as u8]), &epoch)
                .unwrap();
            spool.flush_codec_sidecar().unwrap();
        }

        let retained =
            GopSpool::sweep_keep_newest_pinned(&data_dir, 1, &[SeqRange::new(10, 10).unwrap()]);
        assert_eq!(
            retained
                .iter()
                .filter_map(|path| path.file_name()?.to_str())
                .collect::<Vec<_>>(),
            vec!["session-100.gopspool", "session-300.gopspool"]
        );
        assert!(dir.join("session-100.gopspool").exists());
        assert!(!dir.join("session-200.gopspool").exists());
        assert!(dir.join("session-300.gopspool").exists());
        assert_eq!(
            swept_spool_identity_for_range(&data_dir, 20, 20).as_deref(),
            Some("session-200.gopspool")
        );
        let _ = fs::remove_dir_all(&data_dir);
    }

    /// The first recording was killed, and its index names one of its groups. The second file is whole.
    #[test]
    fn a_file_whose_index_ends_too_early_is_kept_without_reading_its_footage() {
        for (pinned, kept) in [
            // Named by an index: only that file is kept.
            ((40, 41), vec![200, 300]),
            // Named by none, and it can only be the end of the first file.
            ((12, 13), vec![100, 300]),
            // Behind everything: only the last file can hold it.
            ((60, 61), vec![300]),
        ] {
            let data_dir = std::env::temp_dir().join(format!("rf-doubt-{}", std::process::id()));
            let _ = fs::remove_dir_all(&data_dir);
            let dir = data_dir.join("spool");
            fs::create_dir_all(&dir).unwrap();
            let epoch = CodecEpoch::from_headers(0, Some(&[1]), Some(&[2]));
            for (name, groups) in [(100, 10..11), (200, 40..42), (300, 50..52)] {
                let path = dir.join(format!("session-{name}.gopspool"));
                let mut spool = GopSpool::create(&path).unwrap();
                for seq in groups {
                    let gop = gop(seq * 1_000, &[1]);
                    spool.append_evidenced(seq, 0, &gop, &epoch).unwrap();
                }
                spool.flush_codec_sidecar().unwrap();
                drop(spool);
                // Whoever wanted to look at the footage would find nothing.
                fs::write(&path, b"").unwrap();
            }
            let pins = [SeqRange::new(pinned.0, pinned.1).unwrap()];
            let files = GopSpool::sweep_keep_newest_pinned(&data_dir, 1, &pins);
            let names: Vec<_> = files
                .iter()
                .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
                .collect();
            let expected: Vec<_> = kept.iter().map(|n| format!("session-{n}")).collect();
            assert_eq!(names, expected, "{pinned:?}");
            fs::remove_dir_all(&data_dir).unwrap();
        }
    }

    #[test]
    fn legacy_absent_and_no_range_coverage_follow_newest_policy() {
        let data_dir =
            std::env::temp_dir().join(format!("rf-spool-sweep-legacy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data_dir);
        let dir = data_dir.join("spool");
        fs::create_dir_all(&dir).unwrap();

        let absent_path = dir.join("session-100.gopspool");
        let mut absent = GopSpool::create(&absent_path).unwrap();
        absent.append(10, &gop(10_000, &[10])).unwrap();
        drop(absent);
        fs::remove_file(sidecar_path(&absent_path)).unwrap();

        let legacy_path = dir.join("session-200.gopspool");
        let mut legacy = GopSpool::create(&legacy_path).unwrap();
        legacy.append(20, &gop(20_000, &[20])).unwrap();
        drop(legacy);
        fs::write(
            sidecar_path(&legacy_path),
            serde_json::to_vec(&serde_json::json!({
                "avc_seq_b64": base64::engine::general_purpose::STANDARD.encode([1]),
                "aac_seq_b64": null
            }))
            .unwrap(),
        )
        .unwrap();

        let no_range_path = dir.join("session-300.gopspool");
        let mut no_range = GopSpool::create(&no_range_path).unwrap();
        no_range.append(30, &gop(30_000, &[30])).unwrap();
        no_range.ensure_codec_sidecar(Some(&[1]), Some(&[2]));
        drop(no_range);

        let newest_path = dir.join("session-400.gopspool");
        GopSpool::create(&newest_path).unwrap();

        GopSpool::sweep_keep_newest_pinned(&data_dir, 1, &[SeqRange::new(10, 30).unwrap()]);
        assert!(!absent_path.exists());
        assert!(!legacy_path.exists());
        // The project still needs it, and after a crash the sidecar does not have to know that.
        assert!(no_range_path.exists());
        assert!(newest_path.exists());
        assert_eq!(swept_spool_identity_for_range(&data_dir, 10, 30), None);
        let tombstones = read_sweep_tombstones(&data_dir).unwrap();
        assert_eq!(tombstones.len(), 2);
        assert!(tombstones
            .iter()
            .all(|tombstone| tombstone.known_seq_coverage.is_none()));
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn malformed_sidecar_candidate_is_kept_fail_safe() {
        let root =
            std::env::temp_dir().join(format!("rf-spool-malformed-sidecar-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (case, replacement) in [
            ("malformed-json", &b"{not-json"[..]),
            ("unrelated-versionless", &br#"{"unrelated":"field"}"#[..]),
            ("empty-object", &b"{}"[..]),
        ] {
            let data_dir = root.join(case);
            let dir = data_dir.join("spool");
            fs::create_dir_all(&dir).unwrap();
            let old = dir.join("session-100.gopspool");
            let newest = dir.join("session-200.gopspool");
            let epoch = CodecEpoch::from_headers(0, Some(&[1]), Some(&[2]));
            let mut old_spool = GopSpool::create(&old).unwrap();
            old_spool
                .append_evidenced(42, 0, &gop(42_000, &[42]), &epoch)
                .unwrap();
            old_spool.flush_codec_sidecar().unwrap();
            drop(old_spool);
            fs::write(sidecar_path(&old), replacement).unwrap();
            GopSpool::create(&newest).unwrap();

            assert_eq!(
                GopSpool::sweep_keep_newest_pinned(&data_dir, 1, &[SeqRange::new(42, 42).unwrap()]),
                vec![old.clone(), newest.clone()],
                "{case} must not authorize deletion"
            );
            assert!(old.exists());
            assert!(sidecar_path(&old).exists());
            assert!(newest.exists());
            assert!(!tombstone_path(&data_dir).exists());
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn unsupported_sidecar_version_candidate_is_kept_fail_safe() {
        let data_dir = std::env::temp_dir().join(format!(
            "rf-spool-unsupported-sidecar-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&data_dir);
        let dir = data_dir.join("spool");
        fs::create_dir_all(&dir).unwrap();
        let old = dir.join("session-100.gopspool");
        let newest = dir.join("session-200.gopspool");
        GopSpool::create(&old).unwrap();
        fs::write(
            sidecar_path(&old),
            serde_json::to_vec(&serde_json::json!({ "version": 3 })).unwrap(),
        )
        .unwrap();
        GopSpool::create(&newest).unwrap();

        assert_eq!(
            GopSpool::sweep_keep_newest_pinned(&data_dir, 1, &[]),
            vec![old.clone(), newest.clone()]
        );
        assert!(old.exists());
        assert!(sidecar_path(&old).exists());
        assert!(newest.exists());
        assert!(!tombstone_path(&data_dir).exists());
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn sweep_tombstones_are_written_and_bounded_to_newest_entries() {
        let data_dir =
            std::env::temp_dir().join(format!("rf-spool-tombstone-bound-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data_dir);
        let dir = data_dir.join("spool");
        fs::create_dir_all(&dir).unwrap();
        // Seed once, then exercise real sweeps at capacity and on each of two evictions.
        let identity = |index: usize| format!("session-{index:03}.gopspool");
        let seed: Vec<_> = (0..MAX_SWEEP_TOMBSTONES - 1)
            .map(|index| SweptSpoolTombstone {
                spool_identity: identity(index),
                deleted_at_epoch_ms: index as u64 + 1,
                known_seq_coverage: None,
            })
            .collect();
        let bytes = serde_json::to_vec(&seed).unwrap();
        fs::write(tombstone_path(&data_dir), bytes).unwrap();

        for evicted in 0..=2 {
            let victim = dir.join(identity(seed.len() + evicted));
            GopSpool::create(&victim).unwrap();
            assert!(GopSpool::sweep_keep_newest_pinned(&data_dir, 0, &[]).is_empty());
            assert!(!victim.exists());
            let tombstones = read_sweep_tombstones(&data_dir).unwrap();
            assert_eq!(tombstones.len(), MAX_SWEEP_TOMBSTONES);
            for (index, record) in tombstones.iter().enumerate() {
                assert_eq!(record.spool_identity, identity(evicted + index));
                assert!(record.deleted_at_epoch_ms > 0);
            }
        }
        let _ = fs::remove_dir_all(&data_dir);
    }

    // Source identity persistence tests

    const SESSION_A: SourceId = match SourceId::from_u128(0xA000_0000_0000_0000_0000_0000_0000_0001)
    {
        Some(id) => id,
        None => unreachable!(),
    };
    const SESSION_B: SourceId = match SourceId::from_u128(0xB000_0000_0000_0000_0000_0000_0000_0002)
    {
        Some(id) => id,
        None => unreachable!(),
    };

    #[test]
    fn identity_is_durable_before_the_first_payload_and_survives_reopen() {
        let path = tmp("identity-durable");
        cleanup(&path);
        let epoch = CodecEpoch::from_headers(0, Some(&[1]), Some(&[2]));
        {
            let spool = GopSpool::create_with_source(&path, SESSION_A).unwrap();
            assert_eq!(spool.source_id(), Some(SESSION_A));
            // The sidecar carrying the identity is renamed into place BEFORE any payload exists.
            let on_disk = read_sidecar(&path).unwrap().unwrap();
            assert_eq!(on_disk.source_session_id, Some(SESSION_A));
            assert_eq!(fs::metadata(&path).unwrap().len(), 0);
        }
        {
            // Reopen with an empty payload: identity still proven.
            let mut reopened = GopSpool::open(&path).unwrap();
            assert_eq!(reopened.source_id(), Some(SESSION_A));
            reopened
                .append_evidenced_from_source(10, 0, &gop(10_000, &[10]), &epoch, SESSION_A)
                .unwrap();
            reopened.flush_codec_sidecar().unwrap();
        }
        let mut reopened = GopSpool::open(&path).unwrap();
        assert_eq!(reopened.source_id(), Some(SESSION_A));
        assert_eq!(reopened.epoch_ids_for_seq_range(10, 10), vec![Some(0)]);
        assert_eq!(reopened.read_range(10, 10).unwrap().len(), 1);
        // Identity survives a checkpoint rewrite of the sidecar (merge + flush) too.
        let more = CodecEpoch::from_headers(1, Some(&[3]), Some(&[4]));
        reopened.merge_codec_sidecar(&[more.clone()]).unwrap();
        reopened
            .append_evidenced_from_source(11, 1, &gop(11_000, &[11]), &more, SESSION_A)
            .unwrap();
        reopened.flush_codec_sidecar().unwrap();
        let on_disk = read_sidecar(&path).unwrap().unwrap();
        assert_eq!(on_disk.source_session_id, Some(SESSION_A));
        assert_eq!(on_disk.epochs.len(), 2);
        cleanup(&path);
    }

    #[test]
    fn foreign_session_payload_is_refused_before_any_write_across_reopen() {
        let path = tmp("identity-foreign");
        cleanup(&path);
        let epoch = CodecEpoch::from_headers(0, Some(&[1]), Some(&[2]));
        let mut spool = GopSpool::create_with_source(&path, SESSION_A).unwrap();
        spool
            .append_evidenced_from_source(0, 0, &gop(0, &[0]), &epoch, SESSION_A)
            .unwrap();
        let committed = fs::metadata(&path).unwrap().len();
        let err = spool
            .append_evidenced_from_source(1, 0, &gop(1000, &[1]), &epoch, SESSION_B)
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(
            fs::metadata(&path).unwrap().len(),
            committed,
            "nothing written"
        );
        assert_eq!(spool.max_seq(), Some(0));
        spool.flush_codec_sidecar().unwrap();
        drop(spool);
        // Same refusal after a restart: the identity is read back from the sidecar, and a
        // reissued numeric seq under another session is still not this spool's footage.
        let mut reopened = GopSpool::open(&path).unwrap();
        let err = reopened
            .append_evidenced_from_source(1, 0, &gop(1000, &[1]), &epoch, SESSION_B)
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        reopened
            .append_evidenced_from_source(1, 0, &gop(1000, &[1]), &epoch, SESSION_A)
            .unwrap();
        cleanup(&path);
    }

    #[test]
    fn spool_without_a_persisted_identity_is_unproven_and_refuses_evidenced_appends() {
        // Sidecar lost (crash between truncate and rename, or a legacy writer) -> payload stays
        // readable, but no session may append into it and readers see `source_id == None`.
        let path = tmp("identity-lost");
        cleanup(&path);
        let epoch = CodecEpoch::from_headers(0, Some(&[1]), Some(&[2]));
        {
            let mut spool = GopSpool::create_with_source(&path, SESSION_A).unwrap();
            spool
                .append_evidenced_from_source(5, 0, &gop(5000, &[5]), &epoch, SESSION_A)
                .unwrap();
            spool.flush_codec_sidecar().unwrap();
        }
        fs::remove_file(sidecar_path(&path)).unwrap();
        let mut reopened = GopSpool::open(&path).unwrap();
        assert_eq!(reopened.source_id(), None);
        assert_eq!(
            reopened.read_range(5, 5).unwrap().len(),
            1,
            "legacy payload readable"
        );
        let err = reopened
            .append_evidenced_from_source(6, 0, &gop(6000, &[6]), &epoch, SESSION_A)
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(reopened.max_seq(), Some(5));
        // A sidecar rewritten by an identity-less writer (sidecar-ahead repair path) is likewise
        // unproven after reopen rather than silently re-attributed.
        let mut ahead = CodecSidecarV2::empty();
        ahead.merge_epoch(&epoch).unwrap();
        ahead.assign(5, 0).unwrap();
        ahead.assign(6, 0).unwrap();
        write_sidecar(&path, &ahead).unwrap();
        let repaired = GopSpool::open(&path).unwrap();
        assert_eq!(repaired.source_id(), None);
        assert_eq!(
            read_sidecar(&path).unwrap().unwrap().source_session_id,
            None
        );
        cleanup(&path);
    }

    #[test]
    fn sidecar_repair_on_reopen_keeps_the_identity_it_was_created_with() {
        // Sidecar ahead of payload (crash after sidecar checkpoint, before payload fsync): the
        // repair rewrite prunes ranges but must carry the identity through unchanged.
        let path = tmp("identity-repair");
        cleanup(&path);
        let epoch = CodecEpoch::from_headers(0, Some(&[1]), Some(&[2]));
        {
            let mut spool = GopSpool::create_with_source(&path, SESSION_A).unwrap();
            spool
                .append_evidenced_from_source(10, 0, &gop(10_000, &[10]), &epoch, SESSION_A)
                .unwrap();
            spool.flush_codec_sidecar().unwrap();
        }
        let mut ahead = read_sidecar(&path).unwrap().unwrap();
        ahead.assign(11, 0).unwrap();
        write_sidecar(&path, &ahead).unwrap();
        let mut reopened = GopSpool::open(&path).unwrap();
        assert_eq!(reopened.source_id(), Some(SESSION_A));
        let repaired = read_sidecar(&path).unwrap().unwrap();
        assert_eq!(repaired.source_session_id, Some(SESSION_A));
        assert_eq!(repaired.ranges.last().unwrap().last_seq, 10);
        reopened
            .append_evidenced_from_source(11, 0, &gop(11_000, &[11]), &epoch, SESSION_A)
            .unwrap();
        let err = reopened
            .append_evidenced_from_source(12, 0, &gop(12_000, &[12]), &epoch, SESSION_B)
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        cleanup(&path);
    }

    #[test]
    fn appends_remain_readable_while_spool_keeps_writing() {
        let path = tmp("interleave");
        cleanup(&path);
        let mut spool = GopSpool::create(&path).unwrap();
        spool.append(0, &gop(0, &[1; 32])).unwrap();
        assert_eq!(spool.read_range(0, 0).unwrap().len(), 1);
        spool.append(1, &gop(1000, &[2; 32])).unwrap();
        assert_eq!(spool.read_range(0, 1).unwrap().len(), 2);
        cleanup(&path);
    }

    /// Records that are smaller and larger than every window, with payloads on and across its edges.
    #[test]
    fn windows_of_any_size_read_the_same_record() {
        let path = tmp("read-windows");
        cleanup(&path);
        let mut spool = GopSpool::create(&path).unwrap();
        let mut groups = Vec::new();
        for seq in 1..=4u64 {
            let mut group = gop(seq * 1000, &[]);
            group.frames = (0..60usize)
                .map(|n| MediaFrame {
                    data: (0..n * n * seq as usize).map(|b| (b % 251) as u8).collect(),
                    timestamp_ms: (seq as usize * 1000 + n) as u32,
                    is_video: n % 3 == 0,
                })
                .collect();
            spool.append(seq, &group).unwrap();
            groups.push(group);
        }
        let snapshot = spool.snapshot_read_range(1, 4);
        let mut reader = snapshot.open_reader().unwrap();
        for (n, group) in groups.iter().enumerate() {
            let seq = n as u64 + 1;
            assert_eq!(reader.read_gop(seq).unwrap().unwrap().frames, group.frames);
            let entry = snapshot.entry(seq).unwrap().clone();
            for window in [1, 2, 9, 10, 100, 4096, 1 << 22] {
                let mut record = reader.record_reader(&entry, window).unwrap();
                let header = SpoolSnapshotReader::read_header(&mut record, seq).unwrap();
                assert_eq!(header.frame_count, 60);
                for frame in &group.frames {
                    assert_eq!(record.u8().unwrap(), u8::from(frame.is_video));
                    assert_eq!(record.u32().unwrap(), frame.timestamp_ms);
                    let len = record.u32().unwrap() as usize;
                    // Half of it is read and the rest skipped, as for the times of an export.
                    let mut data = vec![0u8; len / 2];
                    record.read_exact(&mut data).unwrap();
                    assert_eq!(data, frame.data[..len / 2]);
                    record.skip((len - len / 2) as u64).unwrap();
                }
                record.finish().unwrap();
            }
        }
        cleanup(&path);
    }

    #[test]
    fn a_damaged_frame_count_is_an_error_and_no_giant_allocation() {
        let path = tmp("damaged-count");
        cleanup(&path);
        let mut spool = GopSpool::create(&path).unwrap();
        spool.append(1, &gop(1000, &[7; 100])).unwrap();
        let snapshot = spool.snapshot_read_range(1, 1);
        let mut bytes = fs::read(&path).unwrap();
        bytes[32..36].fill(0xFF);
        fs::write(&path, &bytes).unwrap();
        let mut reader = snapshot.open_reader().unwrap();
        assert!(reader.read_gop(1).is_err());
        assert!(reader.read_heads(1).is_err());
        cleanup(&path);
    }

    /// What the times of an export are made from, with codec headers, B-frames and an end mark.
    #[test]
    fn heads_give_the_same_times_as_whole_groups() {
        use crate::video::GopShape;
        let path = tmp("read-heads");
        cleanup(&path);
        let mut spool = GopSpool::create(&path).unwrap();
        let packet = |prefix: &[u8], len: usize, timestamp_ms, is_video| MediaFrame {
            data: [prefix, &vec![0xAB; len]].concat(),
            timestamp_ms,
            is_video,
        };
        let mut group = gop(5000, &[]);
        group.frames = vec![
            packet(&[0x17, 0, 0, 0, 0], 40, 0, true),
            packet(&[0xAF, 0], 2, 0, false),
            packet(&[0x17, 1, 0, 0, 67], 90_000, 5000, true),
            packet(&[0xAF, 1], 300, 5010, false),
            packet(&[0x27, 1, 0, 0, 133], 9_000, 5033, true),
            packet(&[0x27, 1, 0xFF, 0xFF, 0xDF], 2_000, 5067, true),
            packet(&[0xAF, 1], 300, 5031, false),
            packet(&[0x27, 1, 0, 0, 33], 1_000, 5100, true),
            packet(&[0x17, 2, 0, 0, 0], 0, 5100, true),
        ];
        spool.append(1, &group).unwrap();
        let snapshot = spool.snapshot_read_range(1, 1);
        let heads = snapshot
            .open_reader()
            .unwrap()
            .read_heads(1)
            .unwrap()
            .unwrap();
        assert!(heads.frames.iter().all(|f| f.data.len() <= 5));
        let shape = GopShape::of(&heads.frames).unwrap();
        assert_eq!(Some(shape), GopShape::of(&group.frames));
        assert_eq!((shape.start, shape.pictures), (5000, 4));
        assert_eq!((shape.first_shown, shape.last_shown), (67, 166));
        assert_eq!((heads.pts, heads.duration), (group.pts, group.duration));
        cleanup(&path);
    }
}
