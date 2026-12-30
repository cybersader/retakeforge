//! Complete, source-aware media snapshots for frozen takes.
//!
//! A `TakeMediaResolver` turns one `TakeMediaRevision` into a `TakeMediaSnapshot`: every `Seq`
//! in the committed range exactly once, each attributed to the source that will serve it (ring
//! first, then the active spool, then archived spools), with the codec-epoch evidence that proves
//! the GOPs can be consumed as one stream. Missing or mixed evidence fails closed with a typed
//! error naming the exact sequence runs or epochs; nothing is ever filled by position, PTS, or
//! nearest neighbour.
//!
//! Locking discipline:
//! * The Project read lock is held only while copying take identity, then released.
//! * The ring read lock is held only for a metadata snapshot (no payload clone) and, later, for a
//!   single-GOP clone per payload read.
//! * Each spool mutex is held only long enough to capture an in-memory `SpoolReadSnapshot`
//!   (path, committed length, index rows, codec epochs, a duplicate of the spool's own payload
//!   descriptor). No spool file is opened by path under any lock, or at all after the snapshot:
//!   reads are positioned on the captured descriptor.
//! * Spool I/O runs behind a capacity-one gate mirroring `commands.rs::DecodeGate`, so capture
//!   keeps ingesting while at most one snapshot read touches disk at a time.
//!
//! Committed-length semantics: the revision range is captured once, the spool snapshots cap
//! every record at the spool's durable length at capture time, and sequences ingested after the
//! snapshot can neither appear in it nor repair a gap it already reported.
//!
//! Source identity: a `Seq` only names a position inside one media SOURCE session. The
//! take's persisted `media_source_id` is the proof of which session committed its GOPs; the
//! resolver accepts a ring row or spool only when it carries that exact identity, so a later
//! session's spool that reuses the same numeric seqs (identical headers, identical PTS) can never
//! serve an older take. Legacy takes without the binding fail closed as `UnprovenSource`.

use crate::buffer::{
    CodecEpoch, FrameBounds, RingBuffer, RingObservation, RingSnapshotLockPoisoned, SourceId,
};
use crate::spool::{
    swept_spool_evidence_for_range, GopSpool, ReadCheckpoint, SeqRange, SpoolReadSnapshot,
    SpoolSnapshotReader, SweptSpoolEvidence,
};
use crate::timeaxis::{
    build_take_time_map, timing_table_digest, DurationMs, RawCoverage, ResolvedGopTiming, Seq,
    StreamPts, TakeMediaRevision, TakeTimeMap, TimeMapError,
};
use crate::types::{Project, SegmentId, TakeId, TakeRef};
use crate::video::{Gop, MediaFrame};
use std::cell::Cell;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, RwLock};
use std::time::Duration;
use thiserror::Error;

/// Where one sequence's bytes are served from. Spool variants carry the exact file path so an
/// error can name the file that went missing.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TakeMediaSource {
    Ring,
    ActiveSpool(PathBuf),
    ArchivedSpool(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TakeMediaLock {
    Project,
    Ring,
    ActiveSpool,
    ArchivedSpools,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnknownCodecReason {
    /// The record carries no epoch assignment (legacy payload or lagging sidecar).
    MissingAssignment,
    /// The assigned epoch id has no registry entry in the source that served the record.
    MissingRegistryEntry,
    /// The registry entry fails its own hash self-check.
    InvalidRegistryEvidence,
    MissingAvcHeader,
    MissingAacHeader,
}

/// Why one pinned spool copy cannot stand in for a ring row that was evicted after the snapshot.
/// Kept typed so an unavailable-media error can name the actual reason per source rather than
/// asserting a single guessed cause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpoolSubstituteRejection {
    /// The snapshot never captured this sequence from that spool.
    NotCaptured,
    /// The record was captured but carries no codec epoch assignment.
    EpochUnassigned,
    /// The assigned epoch id has no entry in that spool's captured codec evidence.
    MissingRegistryEntry,
    /// Evidence exists but is not usable as a decoder configuration.
    UnusableEvidence(UnknownCodecReason),
    /// Evidence is usable but its header bytes differ from the snapshot's canonical pair.
    HeaderMismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimingField {
    StreamStart,
    Duration,
}

/// Why a snapshot checkpoint stopped the resolver. Mapped by the caller into its own
/// typed stage error; the resolver itself only guarantees that nothing was resolved and that no
/// gate or handle is still held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotInterrupt {
    /// The caller's cancellation token tripped.
    Cancelled,
    /// A capture hold began (or its latched epoch changed) after admission.
    Preempted,
}

/// Cooperative interruption poll for the snapshot phase. Called before every spool gate wait
/// slice, before every spool record scanned, and periodically inside large records; returning
/// `Some` aborts the snapshot with `TakeMediaError::Interrupted`.
pub trait SnapshotCheckpoint: Sync {
    fn poll(&self) -> Option<SnapshotInterrupt>;
}

/// Checkpoint that never interrupts: existing callers that carry no cancellation source.
pub struct NeverInterrupt;

impl SnapshotCheckpoint for NeverInterrupt {
    fn poll(&self) -> Option<SnapshotInterrupt> {
        None
    }
}

impl<F: Fn() -> Option<SnapshotInterrupt> + Sync> SnapshotCheckpoint for F {
    fn poll(&self) -> Option<SnapshotInterrupt> {
        self()
    }
}

/// Bounded wait slice for the spool read gate while a checkpoint is being polled.
const GATE_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// One contiguous run of sequences that no source could serve, with any retention tombstones
/// that prove a swept spool used to cover part of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingSeqGap {
    pub first_seq: Seq,
    pub last_seq: Seq,
    pub swept_by_retention: Vec<SweptSpoolEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodecEpochRef {
    pub source: TakeMediaSource,
    pub epoch_id: u32,
}

/// Exact codec evidence from one source. Epoch ids are local to their source; header bytes are
/// the cross-source compatibility authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodecEpochEvidence {
    pub source: TakeMediaSource,
    pub epoch_id: u32,
    pub avc_header: Vec<u8>,
    pub aac_header: Vec<u8>,
    pub pair_sha256: String,
}

/// Provenance for one sequence in the snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GopSourceEvidence {
    pub seq: Seq,
    pub source: TakeMediaSource,
    pub epoch_id: u32,
    /// Ring clear-buffer generation observed at snapshot time; `None` for spool-served rows.
    pub ring_generation: Option<u64>,
}

/// One GOP payload served through a snapshot, tagged with the source that actually served it.
#[derive(Debug, Clone)]
pub struct ResolvedGop {
    pub seq: Seq,
    pub source: TakeMediaSource,
    pub epoch_id: u32,
    pub gop: Gop,
}

/// Audio-only projection of one GOP served through a snapshot.
///
/// Only the GOP's audio frames are copied: a ring row is projected under the ring's single read
/// guard and a spool record is read with every video payload skipped on disk. `timing` is the
/// served row's own evidence (already verified equal to the snapshot's resolved timing), so the
/// consumer can build per-GOP timing checks from what it actually received.
#[derive(Debug, Clone)]
pub struct ResolvedGopAudio {
    pub seq: Seq,
    pub source: TakeMediaSource,
    pub epoch_id: u32,
    pub timing: ResolvedGopTiming,
    pub audio_frames: Vec<MediaFrame>,
}

/// A spool "pinned" for one snapshot: the committed length and index rows captured at snapshot
/// time plus a duplicate of the spool's own payload descriptor. Reads are positioned on
/// that descriptor, so the path being replaced, renamed, recreated, or swept after the snapshot
/// cannot substitute foreign bytes (an unlinked inode stays readable until the handle drops).
/// There is still no lease against an in-place truncation of the same inode, which RetakeForge
/// never performs; every read re-checks `committed_len` and the record headers and fails closed.
#[derive(Debug, Clone)]
struct PinnedSpool {
    source: TakeMediaSource,
    snapshot: SpoolReadSnapshot,
}

/// Complete, committed-length media evidence for one take revision.
///
/// The snapshot is immutable once built. It carries the resolved timing table, its digest, the
/// per-sequence provenance, the codec evidence that was validated, and the pinned spool read
/// authorities needed to stream payloads later without re-resolving.
#[derive(Debug, Clone)]
pub struct TakeMediaSnapshot {
    pub revision: TakeMediaRevision,
    /// The persisted media SOURCE identity every row in this snapshot was proven against
    /// (`None` only for the empty snapshot of a zero-duration take).
    pub source_id: Option<SourceId>,
    pub timings: Vec<ResolvedGopTiming>,
    pub time_map: TakeTimeMap,
    pub timing_table_digest: u64,
    /// One row per sequence, in sequence order.
    pub gop_sources: Vec<GopSourceEvidence>,
    /// Distinct epoch ids in first-seen order, deduped across sources.
    ///
    /// Informational only. Epoch ids are source-local, so the same id from a different source is
    /// a different epoch and two different ids can name identical decoder configuration. Header
    /// bytes in `codec_epochs` are the only compatibility authority; never treat this list as a
    /// count of decoder configurations or as a cross-source identity.
    pub ordered_epoch_ids: Vec<u32>,
    /// One entry per distinct (source, epoch id) pair, all header-equal.
    pub codec_epochs: Vec<CodecEpochEvidence>,
    /// Canonical decoder configuration shared by every GOP in the snapshot (`None` when empty).
    pub avc_header: Option<Vec<u8>>,
    pub aac_header: Option<Vec<u8>>,
    pinned_spools: Vec<PinnedSpool>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TakeMediaError {
    #[error("take {take_id} is still the recording take")]
    RecordingTake { take_id: TakeId },
    #[error("project {project_id} is not the open project")]
    MissingProject { project_id: u64 },
    #[error("segment {segment_id} does not exist")]
    MissingSegment { segment_id: SegmentId },
    #[error("take {take_id} does not exist in segment {segment_id}")]
    MissingTake {
        segment_id: SegmentId,
        take_id: TakeId,
    },
    #[error(
        "invalid take media range {first_seq:?}..={last_seq:?} with declared GOP count {gop_count}"
    )]
    InvalidRange {
        first_seq: Seq,
        last_seq: Seq,
        gop_count: u64,
    },
    /// Coverage failure: the named runs exist in no source. Never filled by position or PTS.
    #[error("take media is incomplete: {gaps:?}")]
    MissingSequences { gaps: Vec<MissingSeqGap> },
    #[error(
        "codec epoch is unknown for {seq:?} from {media_source:?}: epoch {epoch_id:?}, {reason:?}"
    )]
    UnknownCodecEpoch {
        seq: Seq,
        media_source: TakeMediaSource,
        epoch_id: Option<u32>,
        reason: UnknownCodecReason,
    },
    /// The take spans decoder configurations whose header bytes differ.
    #[error("take spans incompatible codec epochs: {epochs:?}")]
    MixedCodecEpoch { epochs: Vec<CodecEpochRef> },
    /// A pinned source could not serve bytes it was expected to hold (spool removed, truncated,
    /// corrupt, or a ring entry evicted with no pinned spool copy).
    #[error("media source {media_source:?} is unavailable for {seq:?}: {message}")]
    MediaUnavailable {
        media_source: TakeMediaSource,
        seq: Option<Seq>,
        message: String,
    },
    /// A served payload's stored timing differs from the snapshot's resolved timing for that seq.
    #[error("{media_source:?} served {seq:?} with timing that differs from the snapshot")]
    TimingMismatch {
        media_source: TakeMediaSource,
        seq: Seq,
    },
    /// The ring was cleared and reseeded since the snapshot was captured, so no ring row in it
    /// can be trusted to still be the same ingest session's media.
    #[error("ring generation changed from {expected} to {actual} before {seq:?} was served")]
    RingGenerationChanged {
        expected: u64,
        actual: u64,
        seq: Seq,
    },
    /// The take carries no persisted media source binding (recorded before source binding existed,
    /// or the binding was never committed). Matching seq numbers, codec headers, or PTS are not
    /// proof, so no media may be served for it.
    #[error("take {take_id} has no proven media source binding")]
    UnprovenSource { take_id: TakeId },
    /// The take's persisted source binding is not a well-formed `SourceId`.
    #[error("take {take_id} has a malformed media source binding: {message}")]
    MalformedSourceBinding { take_id: TakeId, message: String },
    /// The caller's media revision does not match the persisted authority on the take.
    #[error("take {take_id} media revision {supplied} is stale (persisted {expected})")]
    StaleMediaRevision {
        take_id: TakeId,
        expected: u64,
        supplied: u64,
    },
    /// A supplied `TakeMediaRevision` carries the current generation but its range, duration, or
    /// identity strings do not match the persisted take (a hand-built or corrupted revision).
    #[error("take {take_id} media revision is inconsistent with the persisted take: {message}")]
    RevisionMismatch { take_id: TakeId, message: String },
    #[error("take {take_id} does not exist in the open project")]
    MissingTakeInProject { take_id: TakeId },
    /// A ring row that the snapshot attributed to the take's source was served under a
    /// different source identity when read back (the ring was replaced under the snapshot).
    #[error(
        "{media_source:?} served {seq:?} under source {actual} but the take is bound to {expected}"
    )]
    SourceMismatch {
        media_source: TakeMediaSource,
        seq: Seq,
        expected: SourceId,
        actual: SourceId,
    },
    /// Retention tombstones could not be read, so a coverage gap cannot be explained either way.
    #[error("retention evidence in {data_dir:?} could not be read: {message}")]
    RetentionEvidenceUnreadable { data_dir: PathBuf, message: String },
    #[error("{seq:?} is not part of this snapshot")]
    SeqOutsideSnapshot { seq: Seq },
    #[error("{lock:?} lock is poisoned")]
    LockPoisoned { lock: TakeMediaLock },
    /// The caller's snapshot checkpoint asked to stop (cancellation or a capture hold) while the
    /// resolver was waiting for the spool read gate or scanning spool records. Nothing was
    /// resolved; every handle and the gate were released before returning.
    #[error("take media snapshot interrupted: {reason:?}")]
    Interrupted { reason: SnapshotInterrupt },
    #[error("{field:?} overflows milliseconds for {seq:?} from {media_source:?}")]
    InvalidTiming {
        media_source: TakeMediaSource,
        seq: Seq,
        field: TimingField,
    },
    #[error(transparent)]
    TimeMap(#[from] TimeMapError),
}

/// Condvar counting gate (std has no semaphore); panic-safe via a drop guard. Mirrors
/// `commands.rs::DecodeGate`. Capacity one: at most one snapshot touches spool files at a time.
struct TakeMediaGate {
    lock: Mutex<u32>,
    cv: Condvar,
    max: u32,
}

impl TakeMediaGate {
    const fn new(max: u32) -> Self {
        Self {
            lock: Mutex::new(0),
            cv: Condvar::new(),
            max,
        }
    }

    fn run<T>(&self, f: impl FnOnce() -> T) -> T {
        match self.run_checked(&NeverInterrupt, || Ok::<T, SnapshotInterrupt>(f())) {
            Ok(value) => value,
            Err(_) => unreachable!("NeverInterrupt never interrupts"),
        }
    }

    /// Gate wait that polls `checkpoint` every `GATE_POLL_INTERVAL` (and once before waiting), so
    /// a cancelled or preempted caller stops queueing instead of eventually touching disk. The
    /// closure's own `Err(SnapshotInterrupt)` is passed through unchanged; the slot is released by
    /// RAII on every path.
    fn run_checked<T>(
        &self,
        checkpoint: &dyn SnapshotCheckpoint,
        f: impl FnOnce() -> Result<T, SnapshotInterrupt>,
    ) -> Result<T, SnapshotInterrupt> {
        let mut n = self
            .lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        loop {
            if let Some(reason) = checkpoint.poll() {
                return Err(reason);
            }
            if *n < self.max {
                break;
            }
            let (guard, _) = self
                .cv
                .wait_timeout(n, GATE_POLL_INTERVAL)
                .unwrap_or_else(|poison| poison.into_inner());
            n = guard;
        }
        *n += 1;
        drop(n);
        struct Release<'a>(&'a TakeMediaGate);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                *self
                    .0
                    .lock
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) -= 1;
                self.0.cv.notify_one();
            }
        }
        let _release = Release(self);
        f()
    }
}

static SPOOL_READ_GATE: TakeMediaGate = TakeMediaGate::new(1);

/// Read through a spool snapshot in turn with the other readers. Keep it to one group.
pub fn spool_read<T>(read: impl FnOnce() -> T) -> T {
    SPOOL_READ_GATE.run(read)
}

pub struct TakeMediaResolver<'a> {
    project: &'a RwLock<Project>,
    ring: &'a RingBuffer,
    active_spool: &'a Mutex<Option<GopSpool>>,
    archived_spools: &'a Mutex<Vec<GopSpool>>,
    data_dir: &'a Path,
}

/// Public, lightweight identity snapshot for transcription admission. This copies only
/// persisted metadata under the Project read lock; it does not touch ring or
/// spool payloads. The complete revision is re-authorized again during media
/// resolution and at the checked storage commit seam.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrozenTakeMediaIdentity {
    pub revision: TakeMediaRevision,
    /// `None` only for a zero-duration take.
    pub source_id: Option<SourceId>,
}

/// Persisted identity of one take copied out from under the Project lock.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TakeIdentity {
    take_id: TakeId,
    revision: TakeMediaRevision,
    /// `None` only for a zero-duration take.
    source_id: Option<SourceId>,
}

#[derive(Debug)]
struct CandidateTiming {
    timing: ResolvedGopTiming,
    source: TakeMediaSource,
    ring_generation: Option<u64>,
    epoch_id: Option<u32>,
    epoch: Option<CodecEpoch>,
}

impl<'a> TakeMediaResolver<'a> {
    pub fn new(
        project: &'a RwLock<Project>,
        ring: &'a RingBuffer,
        active_spool: &'a Mutex<Option<GopSpool>>,
        archived_spools: &'a Mutex<Vec<GopSpool>>,
        data_dir: &'a Path,
    ) -> Self {
        Self {
            project,
            ring,
            active_spool,
            archived_spools,
            data_dir,
        }
    }

    /// Copy the persisted media identity of one take without resolving payloads.
    pub fn freeze_take_identity(
        &self,
        take_ref: &TakeRef,
    ) -> Result<FrozenTakeMediaIdentity, TakeMediaError> {
        let identity = self.persisted_identity(take_ref)?;
        Ok(FrozenTakeMediaIdentity {
            revision: identity.revision,
            source_id: identity.source_id,
        })
    }

    /// Copy the persisted media identity of one take under the Project read lock and release it.
    ///
    /// `media_generation` is the persisted `Take.media_generation` (bumped by
    /// `live_extend_take` on every ownership change). `source_id` is the persisted
    /// `Take.media_source_id`, parsed; it is `None` only for a zero-duration take, because a take
    /// with footage and no binding is `UnprovenSource` (legacy JSON stays loadable, but its media
    /// is never served on the strength of matching seqs, headers, or PTS).
    fn persisted_identity(&self, take_ref: &TakeRef) -> Result<TakeIdentity, TakeMediaError> {
        self.persisted_identity_in(take_ref.project, Some(take_ref.segment), take_ref.take)
    }

    /// Same as `persisted_identity`, but `segment` may be omitted when the caller only knows the
    /// project-wide unique take id (a `TakeMediaRevision` carries no segment).
    fn persisted_identity_in(
        &self,
        project_id: u64,
        segment: Option<SegmentId>,
        take_id: TakeId,
    ) -> Result<TakeIdentity, TakeMediaError> {
        let project = self
            .project
            .read()
            .map_err(|_| TakeMediaError::LockPoisoned {
                lock: TakeMediaLock::Project,
            })?;
        if project.id != project_id {
            return Err(TakeMediaError::MissingProject { project_id });
        }
        let take = match segment {
            Some(segment_id) => {
                let segment = project
                    .segments
                    .iter()
                    .find(|segment| segment.id == segment_id)
                    .ok_or(TakeMediaError::MissingSegment { segment_id })?;
                segment.takes.iter().find(|take| take.id == take_id).ok_or(
                    TakeMediaError::MissingTake {
                        segment_id,
                        take_id,
                    },
                )?
            }
            None => project
                .segments
                .iter()
                .flat_map(|segment| segment.takes.iter())
                .find(|take| take.id == take_id)
                .ok_or(TakeMediaError::MissingTakeInProject { take_id })?,
        };
        if project.recording_take_id == Some(take.id) {
            return Err(TakeMediaError::RecordingTake { take_id: take.id });
        }

        if take.duration_ms == 0 {
            return Ok(TakeIdentity {
                take_id: take.id,
                revision: TakeMediaRevision {
                    project_id: project.id.to_string(),
                    take_id: take.id.to_string(),
                    media_generation: take.media_generation.unwrap_or(0),
                    first_seq: Seq(0),
                    last_seq: Seq(0),
                    gop_count: 0,
                    duration_ms: DurationMs(0),
                },
                source_id: None,
            });
        }

        let source_id = match take.media_source_id.as_deref() {
            None => return Err(TakeMediaError::UnprovenSource { take_id: take.id }),
            Some(raw) => SourceId::parse_hex(raw).map_err(|error| {
                TakeMediaError::MalformedSourceBinding {
                    take_id: take.id,
                    message: error.to_string(),
                }
            })?,
        };
        let media_generation = take
            .media_generation
            .ok_or(TakeMediaError::UnprovenSource { take_id: take.id })?;

        let first_seq = Seq(take.buffer_range.first_gop_index);
        let last_seq = Seq(take.buffer_range.last_gop_index);
        let gop_count =
            expected_gop_count(first_seq, last_seq).ok_or(TakeMediaError::InvalidRange {
                first_seq,
                last_seq,
                gop_count: 0,
            })?;

        Ok(TakeIdentity {
            take_id: take.id,
            revision: TakeMediaRevision {
                project_id: project.id.to_string(),
                take_id: take.id.to_string(),
                media_generation,
                first_seq,
                last_seq,
                gop_count,
                duration_ms: DurationMs(take.duration_ms),
            },
            source_id: Some(source_id),
        })
    }

    /// Resolve the persisted revision for a take and validate the caller's `media_generation`
    /// against it. The caller's value is an INPUT to be checked, never authority: a value that
    /// differs from `Take.media_generation` names media the take no longer owns and is rejected
    /// as `StaleMediaRevision`.
    pub fn resolve_take_media_revision(
        &self,
        take_ref: &TakeRef,
        media_generation: u64,
    ) -> Result<TakeMediaRevision, TakeMediaError> {
        let identity = self.persisted_identity(take_ref)?;
        if identity.revision.media_generation != media_generation {
            return Err(TakeMediaError::StaleMediaRevision {
                take_id: take_ref.take,
                expected: identity.revision.media_generation,
                supplied: media_generation,
            });
        }
        Ok(identity.revision)
    }

    pub fn resolve(
        &self,
        take_ref: &TakeRef,
        media_generation: u64,
    ) -> Result<TakeMediaSnapshot, TakeMediaError> {
        self.resolve_checked(take_ref, media_generation, &NeverInterrupt)
    }

    /// `resolve` with a cooperative interruption poll threaded through the spool gate wait and
    /// every spool record scan.
    pub fn resolve_checked(
        &self,
        take_ref: &TakeRef,
        media_generation: u64,
        checkpoint: &dyn SnapshotCheckpoint,
    ) -> Result<TakeMediaSnapshot, TakeMediaError> {
        let revision = self.resolve_take_media_revision(take_ref, media_generation)?;
        self.snapshot_revision_checked(&revision, checkpoint)
    }

    /// Re-derive the take named by a revision from the Project and confirm the revision is still
    /// the persisted one. Returns the proven source identity for the snapshot.
    fn authorize_revision(
        &self,
        revision: &TakeMediaRevision,
    ) -> Result<TakeIdentity, TakeMediaError> {
        let project_id =
            revision
                .project_id
                .parse::<u64>()
                .map_err(|_| TakeMediaError::RevisionMismatch {
                    take_id: 0,
                    message: format!("project id {:?} is not numeric", revision.project_id),
                })?;
        let take_id =
            revision
                .take_id
                .parse::<TakeId>()
                .map_err(|_| TakeMediaError::RevisionMismatch {
                    take_id: 0,
                    message: format!("take id {:?} is not numeric", revision.take_id),
                })?;
        let identity = self.persisted_identity_in(project_id, None, take_id)?;
        if identity.revision.media_generation != revision.media_generation {
            return Err(TakeMediaError::StaleMediaRevision {
                take_id,
                expected: identity.revision.media_generation,
                supplied: revision.media_generation,
            });
        }
        if identity.revision != *revision {
            return Err(TakeMediaError::RevisionMismatch {
                take_id,
                message: "revision range or duration differs from the persisted take".to_string(),
            });
        }
        Ok(identity)
    }

    /// Open a payload reader over a snapshot built by this resolver's ring.
    pub fn open_gop_reader<'s>(
        &'s self,
        snapshot: &'s TakeMediaSnapshot,
    ) -> TakeMediaGopReader<'s> {
        snapshot.open_gop_reader(self.ring)
    }

    /// Resolve every identity in the inclusive range. Missing media never narrows the revision:
    /// shortening or compressing the table would move every later `TakeMs` coordinate.
    pub fn snapshot_revision(
        &self,
        revision: &TakeMediaRevision,
    ) -> Result<TakeMediaSnapshot, TakeMediaError> {
        self.snapshot_revision_checked(revision, &NeverInterrupt)
    }

    /// `snapshot_revision` with a cooperative interruption poll. The poll runs before the
    /// spool gate is entered, every gate wait slice, before every spool record scanned, and every
    /// 256 frames inside a record; an interruption returns `TakeMediaError::Interrupted` after the
    /// gate slot and the reader handle have been released. No Project, ring, or spool lock is
    /// held while scanning.
    pub fn snapshot_revision_checked(
        &self,
        revision: &TakeMediaRevision,
        checkpoint: &dyn SnapshotCheckpoint,
    ) -> Result<TakeMediaSnapshot, TakeMediaError> {
        // The revision is re-authorized against the persisted take here, not only in `resolve`,
        // because a `TakeMediaRevision` can arrive from a transcript artifact or an IPC caller.
        let identity = self.authorize_revision(revision)?;
        if revision.duration_ms.0 == 0 {
            let time_map = build_take_time_map(revision.clone(), Vec::new())?;
            return Ok(TakeMediaSnapshot {
                revision: revision.clone(),
                source_id: None,
                timings: Vec::new(),
                timing_table_digest: timing_table_digest(&time_map),
                time_map,
                gop_sources: Vec::new(),
                ordered_epoch_ids: Vec::new(),
                codec_epochs: Vec::new(),
                avc_header: None,
                aac_header: None,
                pinned_spools: Vec::new(),
            });
        }

        let expected_count = expected_gop_count(revision.first_seq, revision.last_seq).ok_or(
            TakeMediaError::InvalidRange {
                first_seq: revision.first_seq,
                last_seq: revision.last_seq,
                gop_count: revision.gop_count,
            },
        )?;
        if revision.gop_count == 0 || revision.gop_count != expected_count {
            return Err(TakeMediaError::InvalidRange {
                first_seq: revision.first_seq,
                last_seq: revision.last_seq,
                gop_count: revision.gop_count,
            });
        }
        let (first, last) = (revision.first_seq.0, revision.last_seq.0);
        let source_id = identity.source_id.ok_or(TakeMediaError::UnprovenSource {
            take_id: identity.take_id,
        })?;

        // Every lock-backed owner is reduced to immutable evidence before any file is opened.
        //
        // `snapshot_seq_range` copies the seq range, each row's generation, source identity, its
        // timing, frame bounds, and the codec registry entries under ONE ring read lock, so the
        // generation recorded per row is the generation that produced that row's timing. A
        // clear-and-reseed cannot interleave between the range capture and the timing capture,
        // which is why only read time needs the extra generation check
        // (`TakeMediaGopReader::read_gop`).
        let ring_snapshot = self.ring.snapshot_seq_range(first, last).map_err(|_| {
            TakeMediaError::LockPoisoned {
                lock: TakeMediaLock::Ring,
            }
        })?;
        // Spools are pinned by PROOF: only a spool whose persisted sidecar identity equals the
        // take's binding may serve it. A spool from any other session (a restart that reissued
        // the same numeric seqs, or an overlapping archived copy from a different source) is
        // dropped here, so list order can never decide between two sessions' copies.
        let mut pinned_spools = Vec::new();
        {
            let active = self
                .active_spool
                .lock()
                .map_err(|_| TakeMediaError::LockPoisoned {
                    lock: TakeMediaLock::ActiveSpool,
                })?;
            if let Some(spool) = active.as_ref() {
                if spool.source_id() == Some(source_id) {
                    pinned_spools.push(PinnedSpool {
                        source: TakeMediaSource::ActiveSpool(spool.path().to_path_buf()),
                        snapshot: spool.snapshot_read_range(first, last),
                    });
                }
            }
        }
        {
            let archived =
                self.archived_spools
                    .lock()
                    .map_err(|_| TakeMediaError::LockPoisoned {
                        lock: TakeMediaLock::ArchivedSpools,
                    })?;
            for spool in archived.iter() {
                if spool.source_id() == Some(source_id) {
                    pinned_spools.push(PinnedSpool {
                        source: TakeMediaSource::ArchivedSpool(spool.path().to_path_buf()),
                        snapshot: spool.snapshot_read_range(first, last),
                    });
                }
            }
        }
        // All locks are released here. Only immutable snapshots are consulted from now on.
        debug_assert!(pinned_spools
            .iter()
            .all(|pinned| pinned.snapshot.source_id() == Some(source_id)));

        let ring_epochs = ring_snapshot
            .codec_epochs
            .iter()
            .map(|epoch| (epoch.epoch_id, epoch.clone()))
            .collect::<BTreeMap<_, _>>();
        let mut candidates = BTreeMap::new();
        for entry in &ring_snapshot.entries {
            // Per-row identity, not "whichever ring is active": a row stamped by another source
            // (a rotated ring holding reissued seqs) is not this take's media.
            if entry.source_id != source_id {
                continue;
            }
            let source = TakeMediaSource::Ring;
            let seq = Seq(entry.seq);
            let timing =
                timing_from_evidence(seq, &source, entry.pts, entry.duration, entry.frame_bounds)?;
            candidates.insert(
                entry.seq,
                CandidateTiming {
                    timing,
                    source,
                    ring_generation: Some(entry.generation),
                    epoch_id: Some(entry.epoch_id),
                    epoch: ring_epochs.get(&entry.epoch_id).cloned(),
                },
            );
        }

        // Spool files are only opened for sequence runs the ring could not serve. The gate wait
        // and the record scans both poll the checkpoint; an interruption surfaces as a typed
        // error and nothing captured so far is published.
        if let Some(reason) = checkpoint.poll() {
            return Err(TakeMediaError::Interrupted { reason });
        }
        let interrupted: Cell<Option<SnapshotInterrupt>> = Cell::new(None);
        let io_checkpoint = || -> std::io::Result<()> {
            match checkpoint.poll() {
                None => Ok(()),
                Some(reason) => {
                    interrupted.set(Some(reason));
                    Err(std::io::Error::new(
                        std::io::ErrorKind::Interrupted,
                        "snapshot checkpoint interrupted the spool scan",
                    ))
                }
            }
        };
        let filled = SPOOL_READ_GATE.run_checked(checkpoint, || {
            let mut result = Ok(());
            for pinned in &pinned_spools {
                result = fill_from_spool(
                    &mut candidates,
                    &pinned.snapshot,
                    &pinned.source,
                    &io_checkpoint,
                );
                if result.is_err() {
                    break;
                }
            }
            Ok(result)
        });
        match filled {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                return Err(match interrupted.get() {
                    Some(reason) => TakeMediaError::Interrupted { reason },
                    None => error,
                });
            }
            Err(reason) => return Err(TakeMediaError::Interrupted { reason }),
        }

        let gaps = missing_gaps(
            revision.first_seq,
            revision.last_seq,
            &candidates,
            self.data_dir,
        )?;
        if !gaps.is_empty() {
            return Err(TakeMediaError::MissingSequences { gaps });
        }

        let mut timings = Vec::with_capacity(candidates.len());
        let mut gop_sources = Vec::with_capacity(candidates.len());
        let mut ordered_epoch_ids = Vec::new();
        let mut seen_epoch_ids = HashSet::new();
        let mut codec_epochs: Vec<CodecEpochEvidence> = Vec::new();
        let mut seen_source_epochs = HashSet::new();
        for candidate in candidates.values() {
            let seq = candidate.timing.seq;
            let epoch_id = candidate
                .epoch_id
                .ok_or_else(|| TakeMediaError::UnknownCodecEpoch {
                    seq,
                    media_source: candidate.source.clone(),
                    epoch_id: None,
                    reason: UnknownCodecReason::MissingAssignment,
                })?;
            let epoch =
                candidate
                    .epoch
                    .as_ref()
                    .ok_or_else(|| TakeMediaError::UnknownCodecEpoch {
                        seq,
                        media_source: candidate.source.clone(),
                        epoch_id: Some(epoch_id),
                        reason: UnknownCodecReason::MissingRegistryEntry,
                    })?;
            let (avc_header, aac_header) = validated_headers(epoch, seq, &candidate.source)?;

            if seen_epoch_ids.insert(epoch_id) {
                ordered_epoch_ids.push(epoch_id);
            }
            if seen_source_epochs.insert((candidate.source.clone(), epoch_id)) {
                codec_epochs.push(CodecEpochEvidence {
                    source: candidate.source.clone(),
                    epoch_id,
                    avc_header,
                    aac_header,
                    pair_sha256: epoch.pair_sha256.clone(),
                });
            }
            timings.push(candidate.timing);
            gop_sources.push(GopSourceEvidence {
                seq,
                source: candidate.source.clone(),
                epoch_id,
                ring_generation: candidate.ring_generation,
            });
        }

        // A SourceBuffer or decoder cannot safely consume a config transition until reset behavior
        // exists. Header equality, not a local numeric epoch ID, is the compatibility authority.
        let canonical = codec_epochs
            .first()
            .map(|first| (first.avc_header.clone(), first.aac_header.clone()));
        if let Some((avc, aac)) = &canonical {
            if codec_epochs
                .iter()
                .skip(1)
                .any(|epoch| epoch.avc_header != *avc || epoch.aac_header != *aac)
            {
                return Err(TakeMediaError::MixedCodecEpoch {
                    epochs: codec_epochs
                        .iter()
                        .map(|epoch| CodecEpochRef {
                            source: epoch.source.clone(),
                            epoch_id: epoch.epoch_id,
                        })
                        .collect(),
                });
            }
        }
        let (avc_header, aac_header) = match canonical {
            Some((avc, aac)) => (Some(avc), Some(aac)),
            None => (None, None),
        };

        let time_map = build_take_time_map(revision.clone(), timings.iter().copied())?;
        let digest = timing_table_digest(&time_map);
        Ok(TakeMediaSnapshot {
            revision: revision.clone(),
            source_id: Some(source_id),
            timings,
            time_map,
            timing_table_digest: digest,
            gop_sources,
            ordered_epoch_ids,
            codec_epochs,
            avc_header,
            aac_header,
            pinned_spools,
        })
    }
}

impl TakeMediaSnapshot {
    pub fn is_empty(&self) -> bool {
        self.gop_sources.is_empty()
    }

    pub fn gop_count(&self) -> usize {
        self.gop_sources.len()
    }

    /// Paths of every spool this snapshot may read from, in priority order.
    pub fn pinned_spool_paths(&self) -> Vec<&Path> {
        self.pinned_spools
            .iter()
            .map(|pinned| pinned.snapshot.path())
            .collect()
    }

    pub fn source_for(&self, seq: Seq) -> Option<&GopSourceEvidence> {
        self.gop_sources
            .binary_search_by(|row| row.seq.cmp(&seq))
            .ok()
            .map(|index| &self.gop_sources[index])
    }

    /// Open a payload reader. `ring` must be the ring the snapshot was resolved against; ring
    /// entries are looked up by exact `Seq` identity, so a different ring can only miss.
    pub fn open_gop_reader<'s>(&'s self, ring: &'s RingBuffer) -> TakeMediaGopReader<'s> {
        TakeMediaGopReader {
            snapshot: self,
            ring,
            readers: (0..self.pinned_spools.len()).map(|_| None).collect(),
            cursor: 0,
        }
    }

    fn timing_for(&self, seq: Seq) -> Option<ResolvedGopTiming> {
        self.timings
            .binary_search_by(|row| row.seq.cmp(&seq))
            .ok()
            .map(|index| self.timings[index])
    }

    /// Does this pinned spool hold `seq` under evidence header-equal to the snapshot's canon?
    /// Returns the spool-local epoch id that authorized the substitution, or the exact reason it
    /// was refused, so an unavailable-media error can name the reason per source.
    fn spool_can_substitute(
        &self,
        pinned: &PinnedSpool,
        seq: Seq,
    ) -> Result<u32, SpoolSubstituteRejection> {
        let epoch_id = match pinned.snapshot.epoch_id_for_seq(seq.0) {
            Some(Some(epoch_id)) => epoch_id,
            Some(None) => return Err(SpoolSubstituteRejection::EpochUnassigned),
            None => return Err(SpoolSubstituteRejection::NotCaptured),
        };
        let epoch = pinned
            .snapshot
            .codec_epoch(epoch_id)
            .ok_or(SpoolSubstituteRejection::MissingRegistryEntry)?;
        let (avc, aac) = match validated_headers(epoch, seq, &pinned.source) {
            Ok(headers) => headers,
            Err(TakeMediaError::UnknownCodecEpoch { reason, .. }) => {
                return Err(SpoolSubstituteRejection::UnusableEvidence(reason))
            }
            Err(_) => return Err(SpoolSubstituteRejection::MissingRegistryEntry),
        };
        if self.avc_header.as_ref() == Some(&avc) && self.aac_header.as_ref() == Some(&aac) {
            Ok(epoch_id)
        } else {
            Err(SpoolSubstituteRejection::HeaderMismatch)
        }
    }
}

/// Streams GOP payloads for one snapshot. Ring rows are cloned one GOP at a time under a brief
/// ring read lock; spool rows are read through the pinned, committed-length-capped snapshot with
/// no lock held. A ring row evicted since the snapshot falls back to a pinned spool copy of the
/// same `Seq` only when that copy's codec evidence is header-equal to the snapshot's canon.
pub struct TakeMediaGopReader<'s> {
    snapshot: &'s TakeMediaSnapshot,
    ring: &'s RingBuffer,
    readers: Vec<Option<SpoolSnapshotReader<'s>>>,
    cursor: usize,
}

impl<'s> TakeMediaGopReader<'s> {
    pub fn snapshot(&self) -> &'s TakeMediaSnapshot {
        self.snapshot
    }

    /// Next GOP in sequence order, or `None` once the committed range is exhausted.
    pub fn next_gop(&mut self) -> Option<Result<ResolvedGop, TakeMediaError>> {
        let row = self.snapshot.gop_sources.get(self.cursor)?;
        let seq = row.seq;
        self.cursor += 1;
        Some(self.read_gop(seq))
    }

    pub fn read_gop(&mut self, seq: Seq) -> Result<ResolvedGop, TakeMediaError> {
        let served = self.read_row(
            seq,
            |ring, seq| ring.observe_seq_fenced(seq),
            |reader, seq| {
                reader.read_gop(seq).map(|gop| {
                    gop.map(|gop| {
                        let evidence = SpoolRowEvidence {
                            pts: gop.pts,
                            duration: gop.duration,
                            frame_bounds: FrameBounds::of(&gop),
                        };
                        (evidence, gop)
                    })
                })
            },
        )?;
        Ok(ResolvedGop {
            seq,
            source: served.source,
            epoch_id: served.epoch_id,
            gop: served.payload,
        })
    }

    /// Audio-only counterpart of `read_gop`: the same source attribution,
    /// generation fence, identity check, timing check, and evicted-row fallback, but the ring
    /// projection clones only the row's audio frames under the one read guard and the spool path
    /// skips every video payload on disk. No full GOP is ever materialized.
    pub fn read_audio(&mut self, seq: Seq) -> Result<ResolvedGopAudio, TakeMediaError> {
        let served = self.read_row(
            seq,
            |ring, seq| ring.observe_seq_audio_fenced(seq),
            |reader, seq| {
                reader.read_audio(seq).map(|record| {
                    record.map(|record| {
                        let evidence = SpoolRowEvidence {
                            pts: record.timing.pts,
                            duration: record.timing.duration,
                            frame_bounds: record.timing.frame_bounds,
                        };
                        (evidence, record.audio_frames)
                    })
                })
            },
        )?;
        Ok(ResolvedGopAudio {
            seq,
            source: served.source,
            epoch_id: served.epoch_id,
            timing: served.timing,
            audio_frames: served.payload,
        })
    }

    /// Shared read path for every payload projection. `observe` must project the ring row under
    /// ONE read guard together with its generation and source identity (avoiding TOCTOU); `spool`
    /// must return the record's own stored timing evidence next to the payload so the timing check
    /// runs against what was actually served.
    fn read_row<P>(
        &mut self,
        seq: Seq,
        observe: impl FnOnce(
            &RingBuffer,
            u64,
        )
            -> Result<(Option<RingObservation<P>>, u64), RingSnapshotLockPoisoned>,
        mut spool: impl FnMut(
            &mut SpoolSnapshotReader<'s>,
            u64,
        ) -> std::io::Result<Option<(SpoolRowEvidence, P)>>,
    ) -> Result<ServedRow<P>, TakeMediaError> {
        let snapshot: &'s TakeMediaSnapshot = self.snapshot;
        let row = snapshot
            .source_for(seq)
            .ok_or(TakeMediaError::SeqOutsideSnapshot { seq })?;
        let expected = snapshot
            .timing_for(seq)
            .ok_or(TakeMediaError::SeqOutsideSnapshot { seq })?;

        match &row.source {
            TakeMediaSource::Ring => {
                // ONE ring read guard observes the live generation, the row's own generation and
                // source identity, and the payload together (avoiding TOCTOU). A clear-and-reseed
                // or ring replacement cannot interleave between the identity check and the clone.
                let (observed, live_generation) =
                    observe(self.ring, seq.0).map_err(|_| TakeMediaError::LockPoisoned {
                        lock: TakeMediaLock::Ring,
                    })?;
                if let Some(expected_generation) = row.ring_generation {
                    if live_generation != expected_generation {
                        return Err(TakeMediaError::RingGenerationChanged {
                            expected: expected_generation,
                            actual: live_generation,
                            seq,
                        });
                    }
                    if let Some(observation) = &observed {
                        if observation.generation != expected_generation {
                            return Err(TakeMediaError::RingGenerationChanged {
                                expected: expected_generation,
                                actual: observation.generation,
                                seq,
                            });
                        }
                    }
                }
                if let Some(observation) = observed {
                    // A non-empty snapshot always carries the proven identity; a missing one is
                    // treated as a mismatch against the reserved zero id rather than served.
                    let expected_source = snapshot.source_id.unwrap_or(SourceId::UNPROVEN);
                    if observation.source_id != expected_source {
                        return Err(TakeMediaError::SourceMismatch {
                            media_source: TakeMediaSource::Ring,
                            seq,
                            expected: expected_source,
                            actual: observation.source_id,
                        });
                    }
                    let timing = check_timing_evidence(
                        &expected,
                        observation.pts,
                        observation.duration,
                        observation.frame_bounds,
                        &row.source,
                    )?;
                    return Ok(ServedRow {
                        source: TakeMediaSource::Ring,
                        epoch_id: row.epoch_id,
                        timing,
                        payload: observation.payload,
                    });
                }
                // Evicted after the snapshot. Exact-identity fallback to a pinned spool copy.
                let mut rejections: Vec<(TakeMediaSource, SpoolSubstituteRejection)> = Vec::new();
                for (index, pinned) in snapshot.pinned_spools.iter().enumerate() {
                    let epoch_id = match snapshot.spool_can_substitute(pinned, seq) {
                        Ok(epoch_id) => epoch_id,
                        Err(rejection) => {
                            rejections.push((pinned.source.clone(), rejection));
                            continue;
                        }
                    };
                    let source = pinned.source.clone();
                    let (evidence, payload) = self.read_from_spool(index, seq, &mut spool)?;
                    let timing = check_timing_evidence(
                        &expected,
                        evidence.pts,
                        evidence.duration,
                        evidence.frame_bounds,
                        &source,
                    )?;
                    return Ok(ServedRow {
                        source,
                        epoch_id,
                        timing,
                        payload,
                    });
                }
                Err(TakeMediaError::MediaUnavailable {
                    media_source: TakeMediaSource::Ring,
                    seq: Some(seq),
                    message: format!(
                        "ring entry was evicted after the snapshot and no pinned spool holds a header-compatible copy: {rejections:?}"
                    ),
                })
            }
            TakeMediaSource::ActiveSpool(_) | TakeMediaSource::ArchivedSpool(_) => {
                let index = snapshot
                    .pinned_spools
                    .iter()
                    .position(|pinned| pinned.source == row.source)
                    .ok_or_else(|| TakeMediaError::MediaUnavailable {
                        media_source: row.source.clone(),
                        seq: Some(seq),
                        message: "snapshot has no pinned reader for this source".into(),
                    })?;
                let (evidence, payload) = self.read_from_spool(index, seq, &mut spool)?;
                let timing = check_timing_evidence(
                    &expected,
                    evidence.pts,
                    evidence.duration,
                    evidence.frame_bounds,
                    &row.source,
                )?;
                Ok(ServedRow {
                    source: row.source.clone(),
                    epoch_id: row.epoch_id,
                    timing,
                    payload,
                })
            }
        }
    }

    fn read_from_spool<P>(
        &mut self,
        index: usize,
        seq: Seq,
        read: &mut impl FnMut(
            &mut SpoolSnapshotReader<'s>,
            u64,
        ) -> std::io::Result<Option<(SpoolRowEvidence, P)>>,
    ) -> Result<(SpoolRowEvidence, P), TakeMediaError> {
        let snapshot: &'s TakeMediaSnapshot = self.snapshot;
        let pinned = &snapshot.pinned_spools[index];
        let unavailable = |message: String| TakeMediaError::MediaUnavailable {
            media_source: pinned.source.clone(),
            seq: Some(seq),
            message,
        };
        let readers = &mut self.readers;
        SPOOL_READ_GATE.run(|| {
            if readers[index].is_none() {
                let reader = pinned
                    .snapshot
                    .open_reader()
                    .map_err(|error| unavailable(error.to_string()))?;
                readers[index] = Some(reader);
            }
            let reader = readers[index]
                .as_mut()
                .expect("spool reader was just opened");
            read(reader, seq.0)
                .map_err(|error| unavailable(error.to_string()))?
                .ok_or_else(|| unavailable("record is not in the pinned spool snapshot".into()))
        })
    }
}

/// Stored timing evidence read back next to a spool payload.
#[derive(Debug, Clone, Copy)]
struct SpoolRowEvidence {
    pts: Duration,
    duration: Duration,
    frame_bounds: Option<FrameBounds>,
}

/// One served row before projection into `ResolvedGop`/`ResolvedGopAudio`.
struct ServedRow<P> {
    source: TakeMediaSource,
    epoch_id: u32,
    timing: ResolvedGopTiming,
    payload: P,
}

fn expected_gop_count(first: Seq, last: Seq) -> Option<u64> {
    last.0.checked_sub(first.0)?.checked_add(1)
}

fn validated_headers(
    epoch: &CodecEpoch,
    seq: Seq,
    source: &TakeMediaSource,
) -> Result<(Vec<u8>, Vec<u8>), TakeMediaError> {
    let unknown = |reason: UnknownCodecReason| TakeMediaError::UnknownCodecEpoch {
        seq,
        media_source: source.clone(),
        epoch_id: Some(epoch.epoch_id),
        reason,
    };
    let (avc, aac) = epoch
        .header_bytes()
        .ok_or_else(|| unknown(UnknownCodecReason::InvalidRegistryEvidence))?;
    let avc = avc.ok_or_else(|| unknown(UnknownCodecReason::MissingAvcHeader))?;
    let aac = aac.ok_or_else(|| unknown(UnknownCodecReason::MissingAacHeader))?;
    Ok((avc, aac))
}

/// Rebuild the timing row from the served evidence and require it to equal the snapshot's
/// resolved row (stored pts, stored duration, and measured frame bounds). Returns the verified
/// row so consumers work from evidence that was actually served.
fn check_timing_evidence(
    expected: &ResolvedGopTiming,
    pts: Duration,
    duration: Duration,
    frame_bounds: Option<FrameBounds>,
    source: &TakeMediaSource,
) -> Result<ResolvedGopTiming, TakeMediaError> {
    let actual = timing_from_evidence(expected.seq, source, pts, duration, frame_bounds)?;
    if actual != *expected {
        return Err(TakeMediaError::TimingMismatch {
            media_source: source.clone(),
            seq: expected.seq,
        });
    }
    Ok(actual)
}

fn fill_from_spool(
    candidates: &mut BTreeMap<u64, CandidateTiming>,
    snapshot: &SpoolReadSnapshot,
    source: &TakeMediaSource,
    checkpoint: ReadCheckpoint<'_>,
) -> Result<(), TakeMediaError> {
    let unresolved = snapshot
        .seqs()
        .filter(|seq| !candidates.contains_key(seq))
        .collect::<Vec<_>>();
    if unresolved.is_empty() {
        return Ok(());
    }
    let rows = snapshot
        .read_timing_rows_for(&unresolved, checkpoint)
        .map_err(|error| TakeMediaError::MediaUnavailable {
            media_source: source.clone(),
            seq: None,
            message: error.to_string(),
        })?;
    for row in rows {
        if candidates.contains_key(&row.seq) {
            continue;
        }
        let seq = Seq(row.seq);
        let timing = timing_from_evidence(seq, source, row.pts, row.duration, row.frame_bounds)?;
        candidates.insert(
            row.seq,
            CandidateTiming {
                timing,
                source: source.clone(),
                ring_generation: None,
                epoch_id: row.epoch_id,
                epoch: row
                    .epoch_id
                    .and_then(|epoch_id| snapshot.codec_epoch(epoch_id).cloned()),
            },
        );
    }
    Ok(())
}

fn duration_ms(
    value: Duration,
    source: &TakeMediaSource,
    seq: Seq,
    field: TimingField,
) -> Result<u64, TakeMediaError> {
    u64::try_from(value.as_millis()).map_err(|_| TakeMediaError::InvalidTiming {
        media_source: source.clone(),
        seq,
        field,
    })
}

/// Build the resolved timing row for one GOP from its stored logical timing plus MEASURED frame
/// evidence.
///
/// `stream_start`/`duration` are the logical capture axis. `Gop.duration` reaches to the next
/// GOP's first picture; older recordings stored `last_video_pts - first_video_pts`, or 2000 ms for
/// a single-frame GOP. `raw_coverage` is the measured first/last frame timestamp of every stored
/// frame (audio and video). The last frame lasts longer than its timestamp, so the coverage ends
/// with the stored duration, but only if the frames themselves lead to that end. A stored length
/// that they do not support leaves the measured timestamp and is found. `build_take_time_map` then decides per GOP whether that coverage is
/// exact (starts at `stream_start`, spans exactly the stored duration, and `first < last`), so:
/// * a single-frame GOP measures `first == last` and is InsufficientEvidence;
/// * an older GOP whose audio trails its last video frame measures a longer span and is
///   InsufficientEvidence rather than being silently trusted;
/// * a backward resume jump stays NonMonotonic and an overlap stays Overlapping.
/// A GOP with no stored frames carries `None`.
fn timing_from_evidence(
    seq: Seq,
    source: &TakeMediaSource,
    pts: Duration,
    duration: Duration,
    frame_bounds: Option<FrameBounds>,
) -> Result<ResolvedGopTiming, TakeMediaError> {
    /// Timestamps are whole milliseconds, and a step between two of them can be off by one each.
    const ROUNDING: u64 = 2;
    let stream_start = duration_ms(pts, source, seq, TimingField::StreamStart)?;
    let duration = duration_ms(duration, source, seq, TimingField::Duration)?;
    Ok(ResolvedGopTiming {
        seq,
        stream_start: StreamPts(stream_start),
        duration: DurationMs(duration),
        raw_coverage: frame_bounds.map(|bounds| {
            let (first, last) = (u64::from(bounds.first_ms), u64::from(bounds.last_ms));
            let end = stream_start.saturating_add(duration);
            let picture_end = u64::from(bounds.picture_end_ms);
            let latest = picture_end.max(u64::from(bounds.sound_end_ms));
            let measured = end >= last && end + ROUNDING >= picture_end && end <= latest + ROUNDING;
            RawCoverage {
                first: StreamPts(first),
                last: StreamPts(if first < last && measured { end } else { last }),
            }
        }),
    })
}

fn missing_gaps(
    first: Seq,
    last: Seq,
    candidates: &BTreeMap<u64, CandidateTiming>,
    data_dir: &Path,
) -> Result<Vec<MissingSeqGap>, TakeMediaError> {
    let mut bare_gaps = Vec::new();
    let mut cursor = Some(first.0);
    for seq in candidates.keys().copied() {
        let Some(expected) = cursor else {
            break;
        };
        if seq > expected {
            bare_gaps.push(SeqRange {
                first_seq: expected,
                last_seq: seq - 1,
            });
        }
        cursor = if seq < last.0 { Some(seq + 1) } else { None };
    }
    if let Some(expected) = cursor {
        if expected <= last.0 {
            bare_gaps.push(SeqRange {
                first_seq: expected,
                last_seq: last.0,
            });
        }
    }
    if bare_gaps.is_empty() {
        return Ok(Vec::new());
    }

    // Tombstones are on disk too, so the read runs behind the same gate as spool reads. Nothing
    // nests here: the spool fill above finished before this call. An unreadable tombstone file is
    // an error rather than "no retention evidence", so a gap is never explained by a failed read.
    let retention = SPOOL_READ_GATE
        .run(|| swept_spool_evidence_for_range(data_dir, first.0, last.0))
        .map_err(|error| TakeMediaError::RetentionEvidenceUnreadable {
            data_dir: data_dir.to_path_buf(),
            message: error.to_string(),
        })?;
    Ok(bare_gaps
        .into_iter()
        .map(|gap| MissingSeqGap {
            first_seq: Seq(gap.first_seq),
            last_seq: Seq(gap.last_seq),
            swept_by_retention: retention
                .iter()
                .filter_map(|evidence| {
                    let covered_ranges = evidence
                        .covered_ranges
                        .iter()
                        .filter_map(|range| range.intersection(gap))
                        .collect::<Vec<_>>();
                    (!covered_ranges.is_empty()).then_some(SweptSpoolEvidence {
                        spool_identity: evidence.spool_identity.clone(),
                        covered_ranges,
                    })
                })
                .collect(),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::{BufferConfig, GopBuffer};
    use crate::timeaxis::RawMappingStatus;
    use crate::types::{BufferRange, ProjectStatus, ScopedSettings, Segment, Take, TakeState};
    use crate::video::GopBuilder;
    use bytes::Bytes;
    use std::fs;
    use std::io::{Seek, SeekFrom, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::thread;

    static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "retakeforge-take-media-{label}-{}-{counter}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const TAKE: TakeRef = TakeRef {
        project: 1,
        segment: 10,
        take: 20,
    };
    const GOP_MS: u64 = 1000;
    const AVC_A: [u8; 4] = [0x01, 0x64, 0x00, 0x1f];
    const AVC_B: [u8; 4] = [0x01, 0x42, 0x00, 0x1f];
    const AAC: [u8; 2] = [0x12, 0x10];
    /// Persisted `Take.media_generation` used by every fixture take; tests that probe stale
    /// revisions pass a different value.
    const GEN: u64 = 7;
    /// Fixed identity of the fixture ring/spool session (session A).
    const SOURCE_A: SourceId = match SourceId::from_u128(0xA11CE_0000_0000_0000_0000_0000_0001) {
        Some(id) => id,
        None => unreachable!(),
    };
    /// A different session that reissues the same seqs, headers, and PTS.
    const SOURCE_B: SourceId = match SourceId::from_u128(0xB0B_0000_0000_0000_0000_0000_0000_2) {
        Some(id) => id,
        None => unreachable!(),
    };

    fn project(first: u64, last: u64, duration_ms: u64) -> Project {
        project_bound(first, last, duration_ms, Some(SOURCE_A.to_hex()), Some(GEN))
    }

    fn project_bound(
        first: u64,
        last: u64,
        duration_ms: u64,
        media_source_id: Option<String>,
        media_generation: Option<u64>,
    ) -> Project {
        Project {
            id: 1,
            workspace_id: "workspace".into(),
            name: "project".into(),
            description: None,
            segments: vec![Segment {
                id: 10,
                label: None,
                takes: vec![Take {
                    id: 20,
                    segment_id: 10,
                    state: TakeState::Active,
                    duration_ms,
                    buffer_range: BufferRange {
                        first_gop_index: first,
                        last_gop_index: last,
                        start_timestamp_ms: 0,
                        end_timestamp_ms: duration_ms,
                    },
                    markers: Vec::new(),
                    notes: Vec::new(),
                    tags: Vec::new(),
                    moved_from: None,
                    recorded_at: "2026-08-16T00:00:00Z".into(),
                    modified_at: "2026-08-16T00:00:00Z".into(),
                    press_started_ms: None,
                    press_ended_ms: None,
                    discarded_running: false,
                    media_source_id,
                    media_generation,
                    take_ownership_id: None,
                }],
                notes: Vec::new(),
                tags: Vec::new(),
                order: 0,
                created_at: "2026-08-16T00:00:00Z".into(),
                modified_at: "2026-08-16T00:00:00Z".into(),
            }],
            status: ProjectStatus::Draft,
            export_targets: Vec::new(),
            settings: ScopedSettings::default(),
            created_at: "2026-08-16T00:00:00Z".into(),
            modified_at: "2026-08-16T00:00:00Z".into(),
            last_opened_at: "2026-08-16T00:00:00Z".into(),
            recording_segment_id: None,
            recording_take_id: None,
            recording_insert_after: None,
            pending_press_started_ms: None,
            rewound: None,
            recording_run: 0,
        }
    }

    /// Build `count` real GOPs through the ingest `GopBuilder`: one keyframe, three inter
    /// frames 250 ms apart, and one audio frame, so each GOP lasts 1000 ms.
    fn build_gops(count: usize, start_ms: u64) -> Vec<Gop> {
        let mut builder = GopBuilder::new();
        let mut gops = Vec::with_capacity(count);
        for index in 0..count as u64 {
            let base = start_ms + index * 1000;
            let tag = index as u8;
            let key = Bytes::from(vec![0x17, 0x01, 0x00, 0x00, 0x00, tag, 0xAA, 0xBB]);
            if let Some(gop) = builder.push_video_data(&key, Duration::from_millis(base)) {
                gops.push(gop);
            }
            let audio = Bytes::from(vec![0xAF, 0x01, tag, 0x11]);
            builder.push_audio_data(&audio, Duration::from_millis(base + 125));
            for step in 1..=3u64 {
                let inter = Bytes::from(vec![0x27, 0x01, 0x00, 0x00, 0x00, tag, step as u8]);
                assert!(builder
                    .push_video_data(&inter, Duration::from_millis(base + step * 250))
                    .is_none());
            }
        }
        gops.extend(builder.flush());
        assert_eq!(gops.len(), count);
        for gop in &gops {
            assert_eq!(gop.duration, Duration::from_millis(GOP_MS));
            assert_eq!(gop.frames.len(), 5);
        }
        gops
    }

    fn ring_with(max_duration: Duration) -> RingBuffer {
        ring_with_source(max_duration, SOURCE_A)
    }

    fn ring_with_source(max_duration: Duration, source_id: SourceId) -> RingBuffer {
        let ring = RingBuffer::with_source(
            BufferConfig {
                max_duration,
                max_memory_bytes: usize::MAX,
            },
            source_id,
        );
        ring.reseed_next(1);
        ring
    }

    fn install_headers(ring: &RingBuffer, avc: &[u8]) {
        ring.set_avc_sequence_header(avc.to_vec());
        ring.set_aac_sequence_header(AAC.to_vec());
    }

    struct Harness {
        dir: TestDir,
        project: RwLock<Project>,
        ring: RingBuffer,
        active: Mutex<Option<GopSpool>>,
        archived: Mutex<Vec<GopSpool>>,
    }

    impl Harness {
        fn new(label: &str, first: u64, last: u64, gop_count: u64, ring: RingBuffer) -> Self {
            Self {
                dir: TestDir::new(label),
                project: RwLock::new(project(first, last, gop_count * GOP_MS)),
                ring,
                active: Mutex::new(None),
                archived: Mutex::new(Vec::new()),
            }
        }

        fn resolver(&self) -> TakeMediaResolver<'_> {
            TakeMediaResolver::new(
                &self.project,
                &self.ring,
                &self.active,
                &self.archived,
                self.dir.path(),
            )
        }

        fn spool_dir(&self) -> PathBuf {
            let dir = self.dir.path().join("spool");
            fs::create_dir_all(&dir).unwrap();
            dir
        }

        /// A spool for the harness ring's own session (identity persisted in its sidecar).
        fn new_spool(&self, name: &str) -> GopSpool {
            self.new_spool_for(name, self.ring.source_id())
        }

        fn new_spool_for(&self, name: &str, source_id: SourceId) -> GopSpool {
            GopSpool::create_with_source(
                &self.spool_dir().join(format!("{name}.gopspool")),
                source_id,
            )
            .unwrap()
        }

        /// Mirror ingest: allocate ring identity, then write the same evidence, stamped with the
        /// committed row's own source id, to the spool.
        fn ingest(&self, gop: &Gop, spool: Option<&mut GopSpool>) -> u64 {
            let pushed = self.ring.push_next(gop.clone());
            if let Some(spool) = spool {
                let epoch = self.ring.codec_epoch(pushed.epoch_id).unwrap();
                spool
                    .append_evidenced_from_source(
                        pushed.seq,
                        pushed.epoch_id,
                        gop,
                        &epoch,
                        pushed.source_id,
                    )
                    .unwrap();
                spool.flush_codec_sidecar().unwrap();
            }
            pushed.seq
        }

        fn ingest_active(&self, gop: &Gop) -> u64 {
            let mut active = self.active.lock().unwrap();
            self.ingest(gop, active.as_mut())
        }

        fn set_active(&self, spool: GopSpool) {
            *self.active.lock().unwrap() = Some(spool);
        }

        fn push_archived(&self, spool: GopSpool) {
            self.archived.lock().unwrap().push(spool);
        }
    }

    fn sources(snapshot: &TakeMediaSnapshot) -> Vec<(u64, TakeMediaSource)> {
        snapshot
            .gop_sources
            .iter()
            .map(|row| (row.seq.0, row.source.clone()))
            .collect()
    }

    fn assert_same_frames(actual: &Gop, expected: &Gop) {
        assert_eq!(actual.pts, expected.pts);
        assert_eq!(actual.duration, expected.duration);
        assert_eq!(actual.frames.len(), expected.frames.len());
        for (left, right) in actual.frames.iter().zip(&expected.frames) {
            assert_eq!(left.data, right.data);
            assert_eq!(left.timestamp_ms, right.timestamp_ms);
            assert_eq!(left.is_video, right.is_video);
        }
    }

    fn read_all(reader: &mut TakeMediaGopReader<'_>) -> Result<Vec<ResolvedGop>, TakeMediaError> {
        let mut out = Vec::new();
        while let Some(next) = reader.next_gop() {
            out.push(next?);
        }
        Ok(out)
    }

    /// Byte length of one v1 spool record for `gop`.
    fn record_len(gop: &Gop) -> u64 {
        36 + gop
            .frames
            .iter()
            .map(|frame| 9 + frame.data.len() as u64)
            .sum::<u64>()
    }

    // (a) Full ring residency: every row is served by the ring; spools are pinned but never opened.
    #[test]
    fn full_ring_residency_never_opens_spools() {
        let h = Harness::new("ring", 1, 4, 4, ring_with(Duration::from_secs(30)));
        install_headers(&h.ring, &AVC_A);
        let gops = build_gops(4, 0);
        let mut archived = h.new_spool("archived");
        for gop in &gops {
            h.ingest(gop, Some(&mut archived));
        }
        let archived_path = archived.path().to_path_buf();
        h.push_archived(archived);
        // Removing the file proves the resolver never opened it: an open would fail closed.
        fs::remove_file(&archived_path).unwrap();

        let resolver = h.resolver();
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();
        assert_eq!(snapshot.revision.gop_count, 4);
        assert_eq!(snapshot.time_map.total(), DurationMs(4 * GOP_MS));
        assert_eq!(
            snapshot.timing_table_digest,
            timing_table_digest(&snapshot.time_map)
        );
        assert_eq!(
            sources(&snapshot),
            (1..=4)
                .map(|seq| (seq, TakeMediaSource::Ring))
                .collect::<Vec<_>>()
        );
        assert!(snapshot
            .gop_sources
            .iter()
            .all(|row| row.ring_generation.is_some()));
        assert_eq!(snapshot.ordered_epoch_ids, vec![0]);
        assert_eq!(snapshot.avc_header.as_deref(), Some(&AVC_A[..]));
        assert_eq!(snapshot.aac_header.as_deref(), Some(&AAC[..]));
        assert_eq!(snapshot.pinned_spool_paths(), vec![archived_path.as_path()]);

        let mut reader = resolver.open_gop_reader(&snapshot);
        let resolved = read_all(&mut reader).unwrap();
        assert_eq!(resolved.len(), 4);
        for (resolved, expected) in resolved.iter().zip(&gops) {
            assert_eq!(resolved.source, TakeMediaSource::Ring);
            assert_same_frames(&resolved.gop, expected);
        }
    }

    // (b) Partial ring + spool fill: only the runs the ring cannot serve are read from disk.
    #[test]
    fn partial_ring_reads_only_missing_runs_from_spool() {
        // 2000 ms keeps exactly the two newest 1000 ms GOPs.
        let h = Harness::new("partial", 1, 6, 6, ring_with(Duration::from_millis(2000)));
        install_headers(&h.ring, &AVC_A);
        h.set_active(h.new_spool("active"));
        let gops = build_gops(6, 0);
        for gop in &gops {
            h.ingest_active(gop);
        }
        assert_eq!(h.ring.seq_bounds(), Some((5, 6)));

        // Corrupt the spool bytes of records 5 and 6 in place. A resolver that reads any byte of
        // those records fails closed; a resolver that reads only the missing run 1..=4 succeeds.
        let path = h
            .active
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .path()
            .to_path_buf();
        let tail_offset: u64 = gops[..4].iter().map(record_len).sum();
        let tail_len: u64 = gops[4..].iter().map(record_len).sum();
        {
            let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
            assert_eq!(file.metadata().unwrap().len(), tail_offset + tail_len);
            file.seek(SeekFrom::Start(tail_offset)).unwrap();
            file.write_all(&vec![0u8; tail_len as usize]).unwrap();
        }

        let resolver = h.resolver();
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();
        let active = TakeMediaSource::ActiveSpool(path.clone());
        assert_eq!(
            sources(&snapshot),
            vec![
                (1, active.clone()),
                (2, active.clone()),
                (3, active.clone()),
                (4, active.clone()),
                (5, TakeMediaSource::Ring),
                (6, TakeMediaSource::Ring),
            ]
        );
        assert_eq!(snapshot.time_map.total(), DurationMs(6 * GOP_MS));
        assert_eq!(
            snapshot.codec_epochs.len(),
            2,
            "one evidence row per source"
        );
        assert!(snapshot
            .codec_epochs
            .iter()
            .all(|epoch| epoch.avc_header == AVC_A && epoch.aac_header == AAC));

        let mut reader = resolver.open_gop_reader(&snapshot);
        let resolved = read_all(&mut reader).unwrap();
        for (resolved, expected) in resolved.iter().zip(&gops) {
            assert_same_frames(&resolved.gop, expected);
        }
        assert_eq!(resolved[0].source, active);
        assert_eq!(resolved[5].source, TakeMediaSource::Ring);
    }

    // (c) Rewind-then-push leaves a seq hole that no source can serve.
    #[test]
    fn rewind_then_push_hole_is_a_typed_coverage_error() {
        let h = Harness::new("hole", 1, 6, 6, ring_with(Duration::from_secs(30)));
        install_headers(&h.ring, &AVC_A);
        let gops = build_gops(6, 0);
        for gop in &gops[..4] {
            h.ingest_active(gop);
        }
        h.ring.rewind_to_seq(2).unwrap();
        for gop in &gops[4..] {
            assert!(h.ingest_active(gop) >= 5);
        }
        assert_eq!(h.ring.seq_bounds(), Some((1, 6)));

        let error = h.resolver().resolve(&TAKE, GEN).unwrap_err();
        assert_eq!(
            error,
            TakeMediaError::MissingSequences {
                gaps: vec![MissingSeqGap {
                    first_seq: Seq(3),
                    last_seq: Seq(4),
                    swept_by_retention: Vec::new(),
                }],
            }
        );
    }

    // (d) Mixed codec epochs fail closed with both epochs named.
    #[test]
    fn mixed_codec_epoch_is_a_typed_error() {
        let h = Harness::new("mixed", 1, 4, 4, ring_with(Duration::from_secs(30)));
        install_headers(&h.ring, &AVC_A);
        let gops = build_gops(4, 0);
        for gop in &gops[..2] {
            h.ingest_active(gop);
        }
        h.ring.set_avc_sequence_header(AVC_B.to_vec());
        for gop in &gops[2..] {
            h.ingest_active(gop);
        }

        let error = h.resolver().resolve(&TAKE, GEN).unwrap_err();
        assert_eq!(
            error,
            TakeMediaError::MixedCodecEpoch {
                epochs: vec![
                    CodecEpochRef {
                        source: TakeMediaSource::Ring,
                        epoch_id: 0,
                    },
                    CodecEpochRef {
                        source: TakeMediaSource::Ring,
                        epoch_id: 1,
                    },
                ],
            }
        );

        // Each epoch alone is a valid take.
        *h.project.write().unwrap() = project(3, 4, 2 * GOP_MS);
        let snapshot = h.resolver().resolve(&TAKE, GEN).unwrap();
        assert_eq!(snapshot.ordered_epoch_ids, vec![1]);
        assert_eq!(snapshot.avc_header.as_deref(), Some(&AVC_B[..]));
    }

    #[test]
    fn missing_headers_are_an_unknown_epoch_error() {
        let h = Harness::new("noheaders", 1, 2, 2, ring_with(Duration::from_secs(30)));
        for gop in &build_gops(2, 0) {
            h.ingest_active(gop);
        }
        let error = h.resolver().resolve(&TAKE, GEN).unwrap_err();
        assert_eq!(
            error,
            TakeMediaError::UnknownCodecEpoch {
                seq: Seq(1),
                media_source: TakeMediaSource::Ring,
                epoch_id: Some(0),
                reason: UnknownCodecReason::MissingAvcHeader,
            }
        );
    }

    // (e) Committed length: sequences pushed after capture are excluded and cannot repair gaps.
    #[test]
    fn snapshot_is_committed_length() {
        let h = Harness::new("committed", 1, 3, 3, ring_with(Duration::from_secs(30)));
        install_headers(&h.ring, &AVC_A);
        h.set_active(h.new_spool("active"));
        let gops = build_gops(5, 0);
        for gop in &gops[..3] {
            h.ingest_active(gop);
        }
        let resolver = h.resolver();
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();

        // A revision that names a seq nobody has ingested yet fails closed now. (The persisted
        // take is widened to 1..=4 for this probe because a revision that disagrees with the
        // persisted range is rejected as `RevisionMismatch` before coverage is even consulted.)
        let early = TakeMediaRevision {
            last_seq: Seq(4),
            gop_count: 4,
            duration_ms: DurationMs(4 * GOP_MS),
            ..snapshot.revision.clone()
        };
        assert!(matches!(
            resolver.snapshot_revision(&early).unwrap_err(),
            TakeMediaError::RevisionMismatch { take_id: 20, .. }
        ));
        *h.project.write().unwrap() = project(1, 4, 4 * GOP_MS);
        let early_error = resolver.snapshot_revision(&early).unwrap_err();
        assert!(matches!(
            early_error,
            TakeMediaError::MissingSequences { ref gaps }
                if gaps == &[MissingSeqGap { first_seq: Seq(4), last_seq: Seq(4), swept_by_retention: Vec::new() }]
        ));
        *h.project.write().unwrap() = project(1, 3, 3 * GOP_MS);
        let spool_view = h
            .active
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .snapshot_read_range(1, 4);
        let committed_before = spool_view.committed_len();

        // ... and capture keeps going while the snapshot is in hand.
        for gop in &gops[3..] {
            h.ingest_active(gop);
        }
        assert_eq!(h.ring.seq_bounds(), Some((1, 5)));

        let mut reader = resolver.open_gop_reader(&snapshot);
        let resolved = read_all(&mut reader).unwrap();
        assert_eq!(
            resolved.iter().map(|gop| gop.seq.0).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert_eq!(
            reader.read_gop(Seq(4)).unwrap_err(),
            TakeMediaError::SeqOutsideSnapshot { seq: Seq(4) }
        );

        // The earlier spool view still ends at its captured boundary: seq 4 is invisible to it.
        assert!(!spool_view.contains_seq(4));
        assert_eq!(spool_view.committed_len(), committed_before);
        assert!(spool_view
            .read_timing_rows_for(&[4], &crate::spool::no_checkpoint)
            .unwrap()
            .is_empty());
        let live_len = fs::metadata(spool_view.path()).unwrap().len();
        assert!(live_len > committed_before, "spool grew after capture");
    }

    // (f) Spool loss: swept before the snapshot, or removed after it.
    #[test]
    fn swept_spool_yields_missing_sequences_with_retention_evidence() {
        let h = Harness::new("swept", 1, 4, 4, ring_with(Duration::from_millis(1000)));
        install_headers(&h.ring, &AVC_A);
        let mut spool = h.new_spool("session-1");
        for gop in &build_gops(4, 0) {
            h.ingest(gop, Some(&mut spool));
        }
        let spool_path = spool.path().to_path_buf();
        drop(spool);
        // The ring is capped at one GOP: seqs 1..=3 exist only in the spool now.
        assert_eq!(h.ring.seq_bounds(), Some((4, 4)));
        let retained = GopSpool::sweep_keep_newest_pinned(h.dir.path(), 0, &[]);
        assert!(retained.is_empty());
        assert!(!spool_path.exists());

        let error = h.resolver().resolve(&TAKE, GEN).unwrap_err();
        let TakeMediaError::MissingSequences { gaps } = error else {
            panic!("expected MissingSequences, got {error:?}");
        };
        assert_eq!(gaps.len(), 1);
        assert_eq!((gaps[0].first_seq, gaps[0].last_seq), (Seq(1), Seq(3)));
        assert_eq!(gaps[0].swept_by_retention.len(), 1);
        assert_eq!(
            gaps[0].swept_by_retention[0].covered_ranges,
            vec![SeqRange::new(1, 3).unwrap()]
        );
    }

    // (R6) Snapshot reads are bound to the captured payload descriptor, not to the path. Unlinking
    // the path after the snapshot leaves the original bytes readable through the proven handle; a
    // NEW snapshot must still fail closed once the writer itself is gone.
    #[test]
    fn spool_unlinked_after_snapshot_still_serves_original_bytes_via_bound_handle() {
        let h = Harness::new("removed", 1, 4, 4, ring_with(Duration::from_millis(1000)));
        install_headers(&h.ring, &AVC_A);
        h.set_active(h.new_spool("active"));
        let gops = build_gops(4, 0);
        for gop in &gops {
            h.ingest_active(gop);
        }
        let path = h
            .active
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .path()
            .to_path_buf();
        let resolver = h.resolver();
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();
        assert_eq!(
            snapshot.source_for(Seq(1)).unwrap().source,
            TakeMediaSource::ActiveSpool(path.clone())
        );

        fs::remove_file(&path).unwrap();
        let mut reader = resolver.open_gop_reader(&snapshot);
        let resolved = read_all(&mut reader).unwrap();
        assert_eq!(resolved.len(), 4);
        for (resolved, expected) in resolved.iter().zip(&gops) {
            assert_same_frames(&resolved.gop, expected);
        }
        // Seqs 1..=3 were evicted from the 1000 ms ring and came from the unlinked spool.
        assert!(resolved[..3]
            .iter()
            .all(|row| row.source == TakeMediaSource::ActiveSpool(path.clone())));

        // Drop the writer (and with it every duplicate of the descriptor): a fresh resolve has no
        // proven bytes left to pin and fails closed at timing resolution.
        h.active.lock().unwrap().take();
        let error = resolver.resolve(&TAKE, GEN).unwrap_err();
        assert!(
            matches!(error, TakeMediaError::MissingSequences { .. }),
            "unexpected error {error:?}"
        );
    }

    // (R6) Snapshot A, then the path is replaced by a source-B spool with equal length, equal
    // seqs, equal timing, and equal codec headers. Reads must stay on the original proven handle
    // (serving A's bytes) and never observe B's payload.
    #[test]
    fn path_replacement_with_equal_length_foreign_spool_cannot_substitute_bytes() {
        let h = Harness::new("replace", 1, 3, 3, ring_with(Duration::from_millis(1000)));
        install_headers(&h.ring, &AVC_A);
        h.set_active(h.new_spool("active"));
        let gops_a = build_gops(3, 0);
        for gop in &gops_a {
            h.ingest_active(gop);
        }
        let path = h
            .active
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .path()
            .to_path_buf();
        let resolver = h.resolver();
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();
        let len_a = fs::metadata(&path).unwrap().len();

        // Foreign session B: identical structure and timing, different payload bytes.
        let mut gops_b = gops_a.clone();
        for gop in &mut gops_b {
            for frame in &mut gop.frames {
                for byte in &mut frame.data[1..] {
                    *byte ^= 0x5A;
                }
            }
        }
        for (a, b) in gops_a.iter().zip(&gops_b) {
            assert_ne!(a.frames[0].data, b.frames[0].data);
        }
        let ring_b = ring_with_source(Duration::from_secs(30), SOURCE_B);
        install_headers(&ring_b, &AVC_A);
        let foreign_path = h.spool_dir().join("foreign.gopspool");
        {
            let mut foreign = GopSpool::create_with_source(&foreign_path, SOURCE_B).unwrap();
            for gop in &gops_b {
                let pushed = ring_b.push_next(gop.clone());
                let epoch = ring_b.codec_epoch(pushed.epoch_id).unwrap();
                foreign
                    .append_evidenced_from_source(
                        pushed.seq,
                        pushed.epoch_id,
                        gop,
                        &epoch,
                        pushed.source_id,
                    )
                    .unwrap();
            }
            foreign.flush_codec_sidecar().unwrap();
        }
        assert_eq!(fs::metadata(&foreign_path).unwrap().len(), len_a);
        // Replace the captured path (payload + sidecar) with the foreign spool.
        fs::rename(&foreign_path, &path).unwrap();
        fs::rename(
            crate::spool::sidecar_path(&foreign_path),
            crate::spool::sidecar_path(&path),
        )
        .unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), len_a);

        let mut reader = resolver.open_gop_reader(&snapshot);
        let resolved = read_all(&mut reader).unwrap();
        assert_eq!(resolved.len(), 3);
        for (resolved, expected) in resolved.iter().zip(&gops_a) {
            assert_same_frames(&resolved.gop, expected);
        }
        let mut audio = resolver.open_gop_reader(&snapshot);
        let served = audio.read_audio(Seq(1)).unwrap();
        assert_eq!(served.audio_frames[0].data, gops_a[0].frames[1].data);
    }

    // (R6) Distinct session creation can never destroy a referenced spool: the exclusive create
    // refuses an existing path and leaves every byte and the sidecar intact.
    #[test]
    fn exclusive_spool_create_never_truncates_an_existing_path() {
        let h = Harness::new("exclusive", 1, 2, 2, ring_with(Duration::from_millis(1000)));
        install_headers(&h.ring, &AVC_A);
        h.set_active(h.new_spool("active"));
        for gop in &build_gops(2, 0) {
            h.ingest_active(gop);
        }
        let path = h
            .active
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .path()
            .to_path_buf();
        let before = fs::read(&path).unwrap();
        let sidecar_before = fs::read(crate::spool::sidecar_path(&path)).unwrap();
        assert!(!before.is_empty());

        let error = GopSpool::create_with_source(&path, SOURCE_B)
            .err()
            .expect("exclusive create must refuse an existing path");
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(
            fs::read(crate::spool::sidecar_path(&path)).unwrap(),
            sidecar_before
        );
        let error = GopSpool::create(&path)
            .err()
            .expect("legacy create must refuse an existing path too");
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), before);

        // `create_session` names by source identity and never collides with an existing spool,
        // even when created back to back within the same wall-clock second.
        let data_dir = h.dir.path().join("data");
        let first = GopSpool::create_session(&data_dir, SOURCE_A).unwrap();
        let second = GopSpool::create_session(&data_dir, SOURCE_A).unwrap();
        let third = GopSpool::create_session(&data_dir, SOURCE_B).unwrap();
        let names: Vec<String> = [&first, &second, &third]
            .iter()
            .map(|spool| {
                spool
                    .path()
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_ne!(names[0], names[1]);
        assert_ne!(names[1], names[2]);
        assert!(names[0].contains(&SOURCE_A.to_hex()[..16]), "{}", names[0]);
        assert!(names[2].contains(&SOURCE_B.to_hex()[..16]), "{}", names[2]);
        assert_eq!(first.source_id(), Some(SOURCE_A));
        assert_eq!(third.source_id(), Some(SOURCE_B));
    }

    #[test]
    fn spool_truncated_below_committed_length_is_media_unavailable() {
        let h = Harness::new("truncated", 1, 3, 3, ring_with(Duration::from_millis(1000)));
        install_headers(&h.ring, &AVC_A);
        h.set_active(h.new_spool("active"));
        for gop in &build_gops(3, 0) {
            h.ingest_active(gop);
        }
        let path = h
            .active
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .path()
            .to_path_buf();
        let resolver = h.resolver();
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(10)
            .unwrap();
        let error = resolver
            .open_gop_reader(&snapshot)
            .read_gop(Seq(1))
            .unwrap_err();
        assert!(matches!(error, TakeMediaError::MediaUnavailable { .. }));
    }

    // Ring rows evicted after the snapshot fall back to a pinned spool copy of the same seq only
    // when that copy's codec evidence is header-equal.
    #[test]
    fn evicted_ring_row_falls_back_to_pinned_spool_by_identity() {
        let h = Harness::new("fallback", 1, 3, 3, ring_with(Duration::from_millis(3000)));
        install_headers(&h.ring, &AVC_A);
        h.set_active(h.new_spool("active"));
        let gops = build_gops(6, 0);
        for gop in &gops[..3] {
            h.ingest_active(gop);
        }
        let resolver = h.resolver();
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();
        assert!(snapshot
            .gop_sources
            .iter()
            .all(|row| row.source == TakeMediaSource::Ring));

        for gop in &gops[3..] {
            h.ingest_active(gop);
        }
        assert_eq!(h.ring.seq_bounds(), Some((4, 6)));

        let mut reader = resolver.open_gop_reader(&snapshot);
        let resolved = read_all(&mut reader).unwrap();
        let path = h
            .active
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .path()
            .to_path_buf();
        for (resolved, expected) in resolved.iter().zip(&gops) {
            assert_eq!(resolved.source, TakeMediaSource::ActiveSpool(path.clone()));
            assert_same_frames(&resolved.gop, expected);
        }
    }

    #[test]
    fn evicted_ring_row_without_spool_copy_is_media_unavailable() {
        let h = Harness::new("evicted", 1, 2, 2, ring_with(Duration::from_millis(2000)));
        install_headers(&h.ring, &AVC_A);
        let gops = build_gops(4, 0);
        for gop in &gops[..2] {
            h.ingest(gop, None);
        }
        let resolver = h.resolver();
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();
        for gop in &gops[2..] {
            h.ingest(gop, None);
        }
        let error = resolver
            .open_gop_reader(&snapshot)
            .read_gop(Seq(1))
            .unwrap_err();
        assert!(matches!(
            error,
            TakeMediaError::MediaUnavailable {
                media_source: TakeMediaSource::Ring,
                seq: Some(Seq(1)),
                ..
            }
        ));
    }

    // (g) No lock is held across spool reads: a writer that holds the spool mutex the whole time
    // cannot block an in-flight snapshot read, and ingest continues while the read runs.
    #[test]
    fn spool_reads_hold_no_lock_while_capture_continues() {
        // A zero-duration cap evicts every GOP immediately: the spool is the only source.
        let h = Harness::new("nolock", 1, 4, 4, ring_with(Duration::ZERO));
        install_headers(&h.ring, &AVC_A);
        h.set_active(h.new_spool("active"));
        let gops = build_gops(8, 0);
        for gop in &gops[..4] {
            h.ingest_active(gop);
        }
        let resolver = h.resolver();
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();
        assert!(snapshot
            .gop_sources
            .iter()
            .all(|row| matches!(row.source, TakeMediaSource::ActiveSpool(_))));

        // Hold the spool mutex for the entire read, and keep ingesting under it.
        let mut guard = h.active.lock().unwrap();
        let (tx, rx) = mpsc::channel();
        let resolver_ref = &resolver;
        let snapshot_ref = &snapshot;
        thread::scope(|scope| {
            scope.spawn(move || {
                let mut reader = resolver_ref.open_gop_reader(snapshot_ref);
                let _ = tx.send(read_all(&mut reader));
            });
            for gop in &gops[4..] {
                h.ingest(gop, guard.as_mut());
            }
            let resolved = rx
                .recv_timeout(Duration::from_secs(20))
                .expect("snapshot read must not wait for the spool mutex")
                .unwrap();
            assert_eq!(resolved.len(), 4);
            for (resolved, expected) in resolved.iter().zip(&gops) {
                assert_same_frames(&resolved.gop, expected);
            }
        });
        assert_eq!(h.ring.next_seq(), 9);
        let grown = guard.as_ref().unwrap().snapshot_read_range(1, 8);
        assert!(grown.contains_seq(8));
        assert!(grown.committed_len() > snapshot.pinned_spools[0].snapshot.committed_len());
        drop(guard);
    }

    #[test]
    fn archived_spool_serves_older_runs_after_active() {
        let h = Harness::new("archived", 1, 6, 6, ring_with(Duration::from_millis(1000)));
        install_headers(&h.ring, &AVC_A);
        let gops = build_gops(6, 0);
        let mut old = h.new_spool("session-old");
        for gop in &gops[..3] {
            h.ingest(gop, Some(&mut old));
        }
        let old_path = old.path().to_path_buf();
        // Re-open as an archived spool exactly as startup recovery would.
        drop(old);
        h.push_archived(GopSpool::open(&old_path).unwrap());
        h.set_active(h.new_spool("session-new"));
        for gop in &gops[3..] {
            h.ingest_active(gop);
        }
        let new_path = h
            .active
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .path()
            .to_path_buf();

        let resolver = h.resolver();
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();
        assert_eq!(
            sources(&snapshot),
            vec![
                (1, TakeMediaSource::ArchivedSpool(old_path.clone())),
                (2, TakeMediaSource::ArchivedSpool(old_path.clone())),
                (3, TakeMediaSource::ArchivedSpool(old_path.clone())),
                (4, TakeMediaSource::ActiveSpool(new_path.clone())),
                (5, TakeMediaSource::ActiveSpool(new_path.clone())),
                (6, TakeMediaSource::Ring),
            ]
        );
        let resolved = read_all(&mut resolver.open_gop_reader(&snapshot)).unwrap();
        for (resolved, expected) in resolved.iter().zip(&gops) {
            assert_same_frames(&resolved.gop, expected);
        }
    }

    #[test]
    fn revision_resolution_refuses_recording_and_unknown_takes() {
        let h = Harness::new("revision", 1, 4, 4, ring_with(Duration::from_secs(30)));
        h.project.write().unwrap().recording_take_id = Some(20);
        assert_eq!(
            h.resolver()
                .resolve_take_media_revision(&TAKE, GEN)
                .unwrap_err(),
            TakeMediaError::RecordingTake { take_id: 20 }
        );
        h.project.write().unwrap().recording_take_id = None;
        let missing = TakeRef { take: 99, ..TAKE };
        assert_eq!(
            h.resolver()
                .resolve_take_media_revision(&missing, 1)
                .unwrap_err(),
            TakeMediaError::MissingTake {
                segment_id: 10,
                take_id: 99,
            }
        );
        let wrong_project = TakeRef { project: 2, ..TAKE };
        assert_eq!(
            h.resolver()
                .resolve_take_media_revision(&wrong_project, 1)
                .unwrap_err(),
            TakeMediaError::MissingProject { project_id: 2 }
        );
    }

    #[test]
    fn empty_take_resolves_to_an_empty_snapshot() {
        let h = Harness::new("empty", 0, 0, 0, ring_with(Duration::from_secs(30)));
        let snapshot = h.resolver().resolve(&TAKE, GEN).unwrap();
        assert!(snapshot.is_empty());
        assert_eq!(snapshot.time_map.total(), DurationMs(0));
        assert!(h.resolver().open_gop_reader(&snapshot).next_gop().is_none());
    }

    /// Write `gops` (as seqs `1..`) into a spool for `source_id`, bypassing the harness ring so the
    /// spool can belong to a DIFFERENT session that reissues the same seqs, headers, and PTS.
    fn foreign_spool(h: &Harness, name: &str, source_id: SourceId, gops: &[Gop]) -> PathBuf {
        let side = ring_with_source(Duration::from_secs(30), source_id);
        install_headers(&side, &AVC_A);
        let mut spool = h.new_spool_for(name, source_id);
        for gop in gops {
            let pushed = side.push_next(gop.clone());
            let epoch = side.codec_epoch(pushed.epoch_id).unwrap();
            spool
                .append_evidenced_from_source(
                    pushed.seq,
                    pushed.epoch_id,
                    gop,
                    &epoch,
                    pushed.source_id,
                )
                .unwrap();
            spool.flush_codec_sidecar().unwrap();
        }
        spool.path().to_path_buf()
    }

    // Two archived spools hold the same seqs, headers, and PTS, but only one carries the take's
    // proven source identity. Selection is by PROOF, never by list order: the foreign copy is
    // filtered out in either position and the take is served only from its own session's spool.
    #[test]
    fn overlapping_cross_session_spools_are_filtered_by_identity_not_list_order() {
        // A zero-duration cap evicts every GOP immediately, so only the spools can serve.
        let h = Harness::new("overlap", 1, 3, 3, ring_with(Duration::ZERO));
        install_headers(&h.ring, &AVC_A);
        let gops = build_gops(3, 0);
        let mut own = h.new_spool("session-own");
        for gop in &gops {
            h.ingest(gop, Some(&mut own));
        }
        let own_path = own.path().to_path_buf();
        drop(own);
        let foreign_path = foreign_spool(&h, "session-foreign", SOURCE_B, &gops);
        assert_eq!(
            GopSpool::open(&foreign_path).unwrap().source_id(),
            Some(SOURCE_B)
        );

        // Foreign copy listed FIRST: still never chosen.
        h.push_archived(GopSpool::open(&foreign_path).unwrap());
        h.push_archived(GopSpool::open(&own_path).unwrap());
        let resolver = h.resolver();
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();
        assert_eq!(snapshot.source_id, Some(SOURCE_A));
        assert_eq!(snapshot.pinned_spool_paths(), vec![own_path.as_path()]);
        assert_eq!(
            sources(&snapshot),
            (1..=3)
                .map(|seq| (seq, TakeMediaSource::ArchivedSpool(own_path.clone())))
                .collect::<Vec<_>>()
        );
        let resolved = read_all(&mut resolver.open_gop_reader(&snapshot)).unwrap();
        for (resolved, expected) in resolved.iter().zip(&gops) {
            assert_eq!(
                resolved.source,
                TakeMediaSource::ArchivedSpool(own_path.clone())
            );
            assert_same_frames(&resolved.gop, expected);
        }

        // Reversing the list changes nothing: proof, not position, decides.
        h.archived.lock().unwrap().reverse();
        let reversed = h.resolver().resolve(&TAKE, GEN).unwrap();
        assert_eq!(sources(&reversed), sources(&snapshot));

        // With ONLY the foreign copy present, the take's media is missing, not substituted.
        h.archived
            .lock()
            .unwrap()
            .retain(|spool| spool.path() == foreign_path);
        let error = h.resolver().resolve(&TAKE, GEN).unwrap_err();
        assert!(
            matches!(&error, TakeMediaError::MissingSequences { gaps }
                if gaps.len() == 1 && (gaps[0].first_seq, gaps[0].last_seq) == (Seq(1), Seq(3))),
            "unexpected error {error:?}"
        );
    }

    // Restart scenario: every old spool was deleted, the new run's ring reissued seqs 1..=3 with
    // identical codec headers and PTS. The stale take (bound to session A) must be denied even
    // though every numeric identity it names exists again.
    #[test]
    fn restart_with_reissued_seqs_denies_the_stale_take() {
        let h = Harness::new(
            "reissued",
            1,
            3,
            3,
            ring_with_source(Duration::from_secs(30), SOURCE_B),
        );
        install_headers(&h.ring, &AVC_A);
        h.set_active(h.new_spool("session-b"));
        for gop in &build_gops(3, 0) {
            h.ingest_active(gop);
        }
        assert_eq!(h.ring.seq_bounds(), Some((1, 3)));
        // The take still says session A with the same range.
        assert_eq!(
            h.project.read().unwrap().segments[0].takes[0]
                .media_source_id
                .as_deref(),
            Some(SOURCE_A.to_hex().as_str())
        );

        let error = h.resolver().resolve(&TAKE, GEN).unwrap_err();
        let TakeMediaError::MissingSequences { gaps } = error else {
            panic!("expected MissingSequences, got {error:?}");
        };
        assert_eq!((gaps[0].first_seq, gaps[0].last_seq), (Seq(1), Seq(3)));
        assert!(gaps[0].swept_by_retention.is_empty());
    }

    // Same settings, different session: the snapshot was built against session A, then the ring
    // was replaced by a session-B ring holding the same seqs. The reader sees the identity under
    // the SAME guard as the payload and refuses it as a source mismatch.
    #[test]
    fn ring_replaced_by_another_session_is_a_source_mismatch_at_read() {
        let h = Harness::new("replaced", 1, 2, 2, ring_with(Duration::from_secs(30)));
        install_headers(&h.ring, &AVC_A);
        let gops = build_gops(2, 0);
        for gop in &gops {
            h.ingest(gop, None);
        }
        let snapshot = h.resolver().resolve(&TAKE, GEN).unwrap();
        assert_eq!(snapshot.source_id, Some(SOURCE_A));

        // A second session's ring with identical seqs/headers/PTS and the same generation.
        let other = ring_with_source(Duration::from_secs(30), SOURCE_B);
        install_headers(&other, &AVC_A);
        for gop in &gops {
            other.push_next(gop.clone());
        }
        assert_eq!(
            other.try_ingest_generation().unwrap(),
            snapshot
                .source_for(Seq(1))
                .unwrap()
                .ring_generation
                .unwrap()
        );
        let error = snapshot
            .open_gop_reader(&other)
            .read_gop(Seq(1))
            .unwrap_err();
        assert_eq!(
            error,
            TakeMediaError::SourceMismatch {
                media_source: TakeMediaSource::Ring,
                seq: Seq(1),
                expected: SOURCE_A,
                actual: SOURCE_B,
            }
        );
    }

    // Legacy JSON: a take with footage but no persisted source binding stays loadable and its
    // revision is still describable, but no media is ever served for it.
    #[test]
    fn legacy_take_without_binding_is_unproven() {
        let h = Harness::new("legacy", 1, 2, 2, ring_with(Duration::from_secs(30)));
        install_headers(&h.ring, &AVC_A);
        for gop in &build_gops(2, 0) {
            h.ingest(gop, None);
        }
        *h.project.write().unwrap() = project_bound(1, 2, 2 * GOP_MS, None, None);
        assert_eq!(
            h.resolver().resolve(&TAKE, GEN).unwrap_err(),
            TakeMediaError::UnprovenSource { take_id: 20 }
        );
        // A binding without a persisted generation is equally unproven.
        *h.project.write().unwrap() =
            project_bound(1, 2, 2 * GOP_MS, Some(SOURCE_A.to_hex()), None);
        assert_eq!(
            h.resolver().resolve(&TAKE, GEN).unwrap_err(),
            TakeMediaError::UnprovenSource { take_id: 20 }
        );
        // A malformed binding is its own typed failure.
        *h.project.write().unwrap() =
            project_bound(1, 2, 2 * GOP_MS, Some("not-hex".into()), Some(GEN));
        assert!(matches!(
            h.resolver().resolve(&TAKE, GEN).unwrap_err(),
            TakeMediaError::MalformedSourceBinding { take_id: 20, .. }
        ));
        // A zero-duration legacy take still resolves to the empty snapshot.
        *h.project.write().unwrap() = project_bound(0, 0, 0, None, None);
        let empty = h.resolver().resolve(&TAKE, 0).unwrap();
        assert!(empty.is_empty());
        assert_eq!(empty.source_id, None);
    }

    // A caller-supplied revision that differs from the persisted authority is stale, whether it
    // arrives as a bare generation or as a full `TakeMediaRevision` built from an old snapshot.
    #[test]
    fn stale_media_revision_input_is_rejected() {
        let h = Harness::new("stale", 1, 2, 2, ring_with(Duration::from_secs(30)));
        install_headers(&h.ring, &AVC_A);
        for gop in &build_gops(2, 0) {
            h.ingest(gop, None);
        }
        let resolver = h.resolver();
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();
        assert_eq!(
            resolver.resolve(&TAKE, GEN - 1).unwrap_err(),
            TakeMediaError::StaleMediaRevision {
                take_id: 20,
                expected: GEN,
                supplied: GEN - 1,
            }
        );
        // Ownership grows (persisted bump): the old revision object is now stale too.
        h.project.write().unwrap().segments[0].takes[0].media_generation = Some(GEN + 1);
        assert_eq!(
            resolver.snapshot_revision(&snapshot.revision).unwrap_err(),
            TakeMediaError::StaleMediaRevision {
                take_id: 20,
                expected: GEN + 1,
                supplied: GEN,
            }
        );
        // A revision with the current generation but a range that is not the persisted one.
        let forged = TakeMediaRevision {
            media_generation: GEN + 1,
            duration_ms: DurationMs(GOP_MS),
            last_seq: Seq(1),
            gop_count: 1,
            ..snapshot.revision.clone()
        };
        assert!(matches!(
            resolver.snapshot_revision(&forged).unwrap_err(),
            TakeMediaError::RevisionMismatch { take_id: 20, .. }
        ));
    }

    // Valid restart: the process died, the ring is a NEW session, but the take's own session spool
    // survived on disk. Re-opening it recovers its persisted identity and the take is served.
    #[test]
    fn archived_media_from_the_bound_session_serves_after_restart() {
        let gops = build_gops(3, 0);
        let h = Harness::new(
            "restart-ok",
            1,
            3,
            3,
            ring_with_source(Duration::from_secs(30), SOURCE_B),
        );
        install_headers(&h.ring, &AVC_A);
        let old_path = foreign_spool(&h, "session-a", SOURCE_A, &gops);
        // The new session reissues the same seqs into the live ring and its own spool.
        h.set_active(h.new_spool("session-b"));
        for gop in &gops {
            h.ingest_active(gop);
        }
        let reopened = GopSpool::open(&old_path).unwrap();
        assert_eq!(reopened.source_id(), Some(SOURCE_A));
        h.push_archived(reopened);

        let resolver = h.resolver();
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();
        assert_eq!(snapshot.source_id, Some(SOURCE_A));
        assert_eq!(
            sources(&snapshot),
            (1..=3)
                .map(|seq| (seq, TakeMediaSource::ArchivedSpool(old_path.clone())))
                .collect::<Vec<_>>()
        );
        let resolved = read_all(&mut resolver.open_gop_reader(&snapshot)).unwrap();
        for (resolved, expected) in resolved.iter().zip(&gops) {
            assert_same_frames(&resolved.gop, expected);
        }
        // Measured coverage rides through the spool timing path too.
        assert_eq!(
            snapshot.time_map.raw_mapping_status(),
            RawMappingStatus::Valid
        );
    }

    // F3: measured raw coverage comes from the stored frames, never from stream_start + duration.
    #[test]
    fn raw_coverage_is_measured_from_frame_evidence() {
        let h = Harness::new("coverage", 1, 3, 3, ring_with(Duration::from_secs(30)));
        install_headers(&h.ring, &AVC_A);
        h.set_active(h.new_spool("active"));
        for gop in &build_gops(3, 0) {
            h.ingest_active(gop);
        }
        let snapshot = h.resolver().resolve(&TAKE, GEN).unwrap();
        for (index, timing) in snapshot.timings.iter().enumerate() {
            let base = index as u64 * 1000;
            assert_eq!(timing.stream_start, StreamPts(base));
            assert_eq!(timing.duration, DurationMs(GOP_MS));
            assert_eq!(
                timing.raw_coverage,
                Some(RawCoverage {
                    first: StreamPts(base),
                    last: StreamPts(base + GOP_MS),
                })
            );
        }
        assert_eq!(
            snapshot.time_map.raw_mapping_status(),
            RawMappingStatus::Valid
        );

        // Evict the ring so the same rows are re-resolved through the spool path: identical.
        let (_, _) = h.ring.clear_and_reseed(100);
        let via_spool = h.resolver().resolve(&TAKE, GEN).unwrap();
        assert!(via_spool
            .gop_sources
            .iter()
            .all(|row| matches!(row.source, TakeMediaSource::ActiveSpool(_))));
        assert_eq!(via_spool.timings, snapshot.timings);
        assert_eq!(via_spool.timing_table_digest, snapshot.timing_table_digest);
    }

    /// One GOP whose last video frame stands until the next keyframe, which its own frames do not
    /// show, and one single-frame GOP at the end. Both are InsufficientEvidence, not fabricated.
    #[test]
    fn audio_tail_and_single_frame_fallback_are_insufficient_evidence() {
        let mut builder = GopBuilder::new();
        let key = |tag: u8| Bytes::from(vec![0x17, 0x01, 0x00, 0x00, 0x00, tag, 0xAA, 0xBB]);
        let inter = |tag: u8| Bytes::from(vec![0x27, 0x01, 0x00, 0x00, 0x00, tag, 0x01]);
        let audio = Bytes::from(vec![0xAF, 0x01, 0x00, 0x11]);
        // GOP 1: key@0, inter@250, audio@900 (trails the last video frame).
        assert!(builder
            .push_video_data(&key(0), Duration::from_millis(0))
            .is_none());
        assert!(builder
            .push_video_data(&inter(0), Duration::from_millis(250))
            .is_none());
        builder.push_audio_data(&audio, Duration::from_millis(900));
        // GOP 2: single keyframe @1000, as long as the picture before it.
        let gop1 = builder
            .push_video_data(&key(1), Duration::from_millis(1000))
            .unwrap();
        let mut gops = vec![gop1];
        gops.extend(builder.flush());
        assert_eq!(gops.len(), 2);
        assert_eq!(gops[0].duration, Duration::from_millis(1000));
        assert_eq!(gops[1].duration, Duration::from_millis(750));

        let h = Harness::new("tail", 1, 2, 2, ring_with(Duration::from_secs(30)));
        install_headers(&h.ring, &AVC_A);
        h.set_active(h.new_spool("active"));
        for gop in &gops {
            h.ingest_active(gop);
        }
        h.project.write().unwrap().segments[0].takes[0].duration_ms = 1000 + 750;
        let snapshot = h.resolver().resolve(&TAKE, GEN).unwrap();
        assert_eq!(
            snapshot.timings[0].raw_coverage,
            Some(RawCoverage {
                first: StreamPts(0),
                last: StreamPts(900),
            })
        );
        assert_eq!(
            snapshot.timings[1].raw_coverage,
            Some(RawCoverage {
                first: StreamPts(1000),
                last: StreamPts(1000),
            })
        );
        assert_eq!(
            snapshot.time_map.raw_mapping_status(),
            RawMappingStatus::InsufficientEvidence
        );
        // The logical axis is untouched by the raw verdict.
        assert_eq!(snapshot.time_map.total(), DurationMs(1750));
    }

    // The stored length is a claim. The frames have to support it.
    #[test]
    fn a_wrong_stored_length_is_found() {
        let gop = &build_gops(2, 0)[0];
        for (stored_ms, supported) in [(1000, true), (900, false), (1100, false), (5000, false)] {
            let timing = timing_from_evidence(
                Seq(1),
                &TakeMediaSource::Ring,
                gop.pts,
                Duration::from_millis(stored_ms),
                FrameBounds::of(gop),
            )
            .unwrap();
            let coverage = timing.raw_coverage.unwrap();
            assert_eq!(
                coverage.last.0 - coverage.first.0 == stored_ms,
                supported,
                "{stored_ms} ms"
            );
        }
    }

    // A backward pts jump (resume re-based earlier than the previous GOP) is NonMonotonic.
    #[test]
    fn backward_resume_is_non_monotonic_raw_mapping() {
        let mut gops = build_gops(1, 5000);
        gops.extend(build_gops(1, 1000));
        let h = Harness::new("backward", 1, 2, 2, ring_with(Duration::from_secs(30)));
        install_headers(&h.ring, &AVC_A);
        for gop in &gops {
            h.ingest(gop, None);
        }
        let snapshot = h.resolver().resolve(&TAKE, GEN).unwrap();
        assert_eq!(
            snapshot.time_map.raw_mapping_status(),
            RawMappingStatus::NonMonotonic
        );
    }

    // Pause/resume continues the same take with a forward pts gap; seqs stay contiguous and the
    // measured coverage of each GOP is exact, so the raw mapping is Valid.
    #[test]
    fn pause_continued_take_keeps_a_valid_raw_mapping() {
        let mut gops = build_gops(2, 0);
        gops.extend(build_gops(2, 30_000));
        let h = Harness::new("paused", 1, 4, 4, ring_with(Duration::from_secs(60)));
        install_headers(&h.ring, &AVC_A);
        for gop in &gops {
            h.ingest(gop, None);
        }
        let snapshot = h.resolver().resolve(&TAKE, GEN).unwrap();
        assert_eq!(
            snapshot.time_map.raw_mapping_status(),
            RawMappingStatus::Valid
        );
        assert_eq!(snapshot.timings[2].stream_start, StreamPts(30_000));
    }

    // TOCTOU closure: a concurrent clear-and-reseed can land before or after the read, but never
    // between the generation check and the payload lookup. Each outcome is one of two typed
    // results; a Barrier makes the interleaving start deterministically and the loop covers both
    // orders many times.
    #[test]
    fn ring_read_is_one_atomic_observation_against_concurrent_reseed() {
        for round in 0..64u64 {
            let h = Harness::new("race", 1, 2, 2, ring_with(Duration::from_secs(30)));
            install_headers(&h.ring, &AVC_A);
            let gops = build_gops(2, 0);
            for gop in &gops {
                h.ingest(gop, None);
            }
            let resolver = h.resolver();
            let snapshot = resolver.resolve(&TAKE, GEN).unwrap();
            let expected = snapshot
                .source_for(Seq(1))
                .unwrap()
                .ring_generation
                .unwrap();
            let barrier = std::sync::Barrier::new(2);
            let outcome = thread::scope(|scope| {
                let reader = scope.spawn(|| {
                    barrier.wait();
                    if round % 2 == 1 {
                        thread::yield_now();
                    }
                    resolver.open_gop_reader(&snapshot).read_gop(Seq(1))
                });
                barrier.wait();
                if round % 2 == 0 {
                    thread::yield_now();
                }
                let (_, actual) = h.ring.clear_and_reseed(50);
                (reader.join().unwrap(), actual)
            });
            match outcome {
                (Ok(resolved), _) => {
                    assert_eq!(resolved.source, TakeMediaSource::Ring);
                    assert_same_frames(&resolved.gop, &gops[0]);
                }
                (
                    Err(TakeMediaError::RingGenerationChanged {
                        expected: e,
                        actual: a,
                        seq,
                    }),
                    actual,
                ) => {
                    assert_eq!((e, a, seq), (expected, actual, Seq(1)));
                }
                (Err(other), _) => panic!("round {round}: unexpected error {other:?}"),
            }
        }
    }

    // A cleared and reseeded ring is a different ingest session. A ring-attributed row must be
    // refused by identity even when a pinned spool still holds the same seq durably.
    #[test]
    fn ring_generation_change_after_the_snapshot_is_a_typed_error() {
        let h = Harness::new("generation", 1, 2, 2, ring_with(Duration::from_secs(30)));
        install_headers(&h.ring, &AVC_A);
        h.set_active(h.new_spool("active"));
        for gop in &build_gops(2, 0) {
            h.ingest_active(gop);
        }
        let resolver = h.resolver();
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();
        let expected = snapshot
            .source_for(Seq(1))
            .unwrap()
            .ring_generation
            .expect("a ring-served row carries the generation it was captured under");

        let (_next_seq, actual) = h.ring.clear_and_reseed(9);
        assert_ne!(actual, expected);

        let error = resolver
            .open_gop_reader(&snapshot)
            .read_gop(Seq(1))
            .unwrap_err();
        assert_eq!(
            error,
            TakeMediaError::RingGenerationChanged {
                expected,
                actual,
                seq: Seq(1),
            }
        );
    }

    // A panic inside an ingest critical section poisons the ring lock. Every snapshot path must
    // report that as a typed error instead of panicking the reading thread too.
    #[test]
    fn poisoned_ring_lock_fails_closed_instead_of_panicking() {
        let h = Harness::new("poisoned", 1, 2, 2, ring_with(Duration::from_secs(30)));
        install_headers(&h.ring, &AVC_A);
        for gop in &build_gops(2, 0) {
            h.ingest(gop, None);
        }
        let resolver = h.resolver();
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();

        // Exhaust the sequence allocator so push_next panics under the ingest write guard.
        let gop = h.ring.get_gop_by_seq(1).unwrap();
        h.ring.reseed_next(u64::MAX);
        let poisoned = thread::scope(|scope| scope.spawn(|| h.ring.push_next(gop)).join().is_err());
        assert!(
            poisoned,
            "sequence exhaustion must panic under the write guard"
        );

        assert_eq!(
            resolver
                .open_gop_reader(&snapshot)
                .read_gop(Seq(1))
                .unwrap_err(),
            TakeMediaError::LockPoisoned {
                lock: TakeMediaLock::Ring,
            }
        );
        assert_eq!(
            resolver.resolve(&TAKE, GEN).unwrap_err(),
            TakeMediaError::LockPoisoned {
                lock: TakeMediaLock::Ring,
            }
        );
    }

    // Retention evidence that cannot be read is not evidence of no retention: a coverage gap must
    // not be reported with an empty tombstone list just because the file failed to parse.
    #[test]
    fn unreadable_retention_evidence_fails_closed() {
        let h = Harness::new("tombstone", 1, 2, 2, ring_with(Duration::from_secs(30)));
        install_headers(&h.ring, &AVC_A);
        // Only seq 1 is ingested, so seq 2 is a gap that has to consult retention evidence.
        h.ingest(&build_gops(2, 0)[0], None);
        // Same file name the retention sweep writes (`spool::SWEEP_TOMBSTONE_FILE`).
        fs::write(h.dir.path().join("swept-spools.json"), b"{ not json").unwrap();

        let error = h.resolver().resolve(&TAKE, GEN).unwrap_err();
        assert!(
            matches!(error, TakeMediaError::RetentionEvidenceUnreadable { .. }),
            "unexpected error {error:?}"
        );
    }

    #[test]
    fn duration_mismatch_surfaces_the_time_map_error() {
        let h = Harness::new("duration", 1, 2, 2, ring_with(Duration::from_secs(30)));
        install_headers(&h.ring, &AVC_A);
        for gop in &build_gops(2, 0) {
            h.ingest(gop, None);
        }
        h.project.write().unwrap().segments[0].takes[0].duration_ms = 2 * GOP_MS + 1;
        let error = h.resolver().resolve(&TAKE, GEN).unwrap_err();
        assert!(matches!(error, TakeMediaError::TimeMap(_)), "{error:?}");
    }

    // Audio-only read path

    fn expected_audio(gop: &Gop) -> Vec<MediaFrame> {
        gop.frames
            .iter()
            .filter(|frame| !frame.is_video)
            .cloned()
            .collect()
    }

    fn assert_same_audio(actual: &[MediaFrame], expected: &[MediaFrame]) {
        assert_eq!(actual.len(), expected.len());
        for (left, right) in actual.iter().zip(expected) {
            assert!(!left.is_video);
            assert_eq!(left.data, right.data);
            assert_eq!(left.timestamp_ms, right.timestamp_ms);
        }
    }

    /// Ring and spool audio reads return only audio frames, with the served row's verified
    /// timing (stored pts/duration plus measured frame bounds that include the audio frame).
    #[test]
    fn read_audio_serves_only_audio_frames_from_ring_and_spool() {
        let h = Harness::new("audio", 1, 4, 4, ring_with(Duration::from_millis(2000)));
        install_headers(&h.ring, &AVC_A);
        h.set_active(h.new_spool("active"));
        let gops = build_gops(4, 0);
        for gop in &gops {
            h.ingest_active(gop);
        }
        // Seqs 1-2 are evicted from the ring (2000 ms cap), 3-4 are ring resident.
        assert_eq!(h.ring.seq_bounds(), Some((3, 4)));
        let resolver = h.resolver();
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();
        let mut reader = resolver.open_gop_reader(&snapshot);
        for (index, gop) in gops.iter().enumerate() {
            let seq = Seq(index as u64 + 1);
            let audio = reader.read_audio(seq).unwrap();
            assert_eq!(audio.seq, seq);
            assert_eq!(
                audio.source,
                snapshot.source_for(seq).unwrap().source,
                "audio row must be attributed like the GOP row"
            );
            assert_same_audio(&audio.audio_frames, &expected_audio(gop));
            assert_eq!(audio.timing, snapshot.timing_for(seq).unwrap());
            let coverage = audio.timing.raw_coverage.unwrap();
            assert_eq!(coverage.first.0, gop.pts.as_millis() as u64);
            assert_eq!(coverage.last.0, gop.end_pts().as_millis() as u64);
        }
        assert!(matches!(
            reader.read_audio(Seq(9)),
            Err(TakeMediaError::SeqOutsideSnapshot { seq: Seq(9) })
        ));
    }

    /// A huge video payload is never copied by the audio path: the spool read seeks over it and
    /// the ring projection copies only the audio frame.
    #[test]
    fn read_audio_skips_large_video_payloads() {
        let h = Harness::new("audio-skip", 1, 2, 2, ring_with(Duration::ZERO));
        install_headers(&h.ring, &AVC_A);
        h.set_active(h.new_spool("active"));
        let mut gops = build_gops(2, 0);
        // Inflate the keyframe payloads to 4 MiB each; the audio frame stays 4 bytes.
        for gop in &mut gops {
            gop.frames[0].data.resize(4 * 1024 * 1024, 0xEE);
        }
        for gop in &gops {
            h.ingest_active(gop);
        }
        let resolver = h.resolver();
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();
        assert!(snapshot
            .gop_sources
            .iter()
            .all(|row| matches!(row.source, TakeMediaSource::ActiveSpool(_))));
        let mut reader = resolver.open_gop_reader(&snapshot);
        for (index, gop) in gops.iter().enumerate() {
            let audio = reader.read_audio(Seq(index as u64 + 1)).unwrap();
            assert_same_audio(&audio.audio_frames, &expected_audio(gop));
            let copied: usize = audio.audio_frames.iter().map(|f| f.data.len()).sum();
            assert_eq!(copied, 4, "only the audio bytes may be materialized");
        }
    }

    /// The audio path enforces the same identity fence as the GOP path: a ring from another
    /// session with identical seqs/headers/PTS is a typed SourceMismatch, never audio.
    #[test]
    fn read_audio_refuses_ring_rows_from_another_session() {
        let h = Harness::new("audio-src", 1, 2, 2, ring_with(Duration::from_secs(30)));
        install_headers(&h.ring, &AVC_A);
        let gops = build_gops(2, 0);
        for gop in &gops {
            h.ingest(gop, None);
        }
        let snapshot = h.resolver().resolve(&TAKE, GEN).unwrap();
        let other = ring_with_source(Duration::from_secs(30), SOURCE_B);
        install_headers(&other, &AVC_A);
        for gop in &gops {
            other.push_next(gop.clone());
        }
        let error = snapshot
            .open_gop_reader(&other)
            .read_audio(Seq(1))
            .unwrap_err();
        assert_eq!(
            error,
            TakeMediaError::SourceMismatch {
                media_source: TakeMediaSource::Ring,
                seq: Seq(1),
                expected: SOURCE_A,
                actual: SOURCE_B,
            }
        );
    }

    /// Ring eviction after the snapshot falls back to the identity-matched pinned spool copy for
    /// audio too; without a copy it is a typed MediaUnavailable.
    #[test]
    fn read_audio_falls_back_to_pinned_spool_after_eviction() {
        let h = Harness::new(
            "audio-evict",
            1,
            2,
            2,
            ring_with(Duration::from_millis(2000)),
        );
        install_headers(&h.ring, &AVC_A);
        h.set_active(h.new_spool("active"));
        let gops = build_gops(4, 0);
        for gop in &gops[..2] {
            h.ingest_active(gop);
        }
        let resolver = h.resolver();
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();
        for gop in &gops[2..] {
            h.ingest_active(gop);
        }
        assert_eq!(h.ring.seq_bounds(), Some((3, 4)));
        let mut reader = resolver.open_gop_reader(&snapshot);
        let audio = reader.read_audio(Seq(1)).unwrap();
        assert!(matches!(audio.source, TakeMediaSource::ActiveSpool(_)));
        assert_same_audio(&audio.audio_frames, &expected_audio(&gops[0]));

        let h2 = Harness::new(
            "audio-evict2",
            1,
            2,
            2,
            ring_with(Duration::from_millis(2000)),
        );
        install_headers(&h2.ring, &AVC_A);
        for gop in &gops[..2] {
            h2.ingest(gop, None);
        }
        let resolver2 = h2.resolver();
        let snapshot2 = resolver2.resolve(&TAKE, GEN).unwrap();
        for gop in &gops[2..] {
            h2.ingest(gop, None);
        }
        let error = resolver2
            .open_gop_reader(&snapshot2)
            .read_audio(Seq(1))
            .unwrap_err();
        assert!(matches!(
            error,
            TakeMediaError::MediaUnavailable {
                media_source: TakeMediaSource::Ring,
                seq: Some(Seq(1)),
                ..
            }
        ));
    }

    /// A spool truncated inside the committed length fails EVERY audio read of that snapshot
    /// closed (the reader refuses to open a file shorter than the captured committed length, so
    /// even a record that physically survived the truncation is not served from an unproven
    /// file), before any audio buffer is allocated, with a typed MediaUnavailable naming the
    /// spool and the requested seq.
    #[test]
    fn read_audio_truncated_spool_is_media_unavailable() {
        let h = Harness::new("audio-trunc", 1, 2, 2, ring_with(Duration::ZERO));
        install_headers(&h.ring, &AVC_A);
        h.set_active(h.new_spool("active"));
        let gops = build_gops(2, 0);
        for gop in &gops {
            h.ingest_active(gop);
        }
        let resolver = h.resolver();
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();
        let path = snapshot.pinned_spool_paths()[0].to_path_buf();
        let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(record_len(&gops[0]) + 10).unwrap();
        drop(file);
        let mut reader = resolver.open_gop_reader(&snapshot);
        for seq in [Seq(1), Seq(2)] {
            let error = reader.read_audio(seq).unwrap_err();
            assert!(
                matches!(
                    &error,
                    TakeMediaError::MediaUnavailable {
                        media_source: TakeMediaSource::ActiveSpool(_),
                        seq: Some(s),
                        message,
                    } if *s == seq && message.contains("below captured committed length")
                ),
                "{error:?}"
            );
        }
    }
}
