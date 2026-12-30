//! Capture-safe audio extraction for transcription.
//!
//! One take's audio is streamed out of the proven media snapshot (`take_media`) GOP by GOP,
//! remuxed with the existing audio fMP4 muxer into ONE gap-free AAC stream, decoded by ONE bounded
//! FFmpeg subprocess to 16 kHz mono PCM16 in bounded temp storage, hashed while it streams, and
//! bound to a residual-validated `PcmTimingMap`. Nothing here is a user-facing command: it is the
//! service seam the transcription coordinator orchestrates.
//!
//! Capture safety:
//! * `CaptureHoldRegistry` lives on `AppState`. Every authoritative route that starts capture
//!   assignment (`project_start_recording`) or a Delay Loop session (`delay_session_start`) calls
//!   `begin_hold`, which bumps a monotonic hold epoch and trips the cancel token of the admitted
//!   job. The epoch is latched: a hold that begins AND ends between two polls is still observed as
//!   an epoch change and the job is refused at publication (`Preempted`). No requeue ever happens.
//! * `TranscriptionGate` admits one job at a time (mirrors `commands::DecodeGate`) and its wait is
//!   cancellation-aware.
//! * Every Project/ring/spool lock is released before muxing, disk streaming, FFmpeg, hashing, or
//!   any gate wait: the reader copies one GOP's audio frames per brief lock observation.
//! * Cleanup is RAII, independent of the `Result` path: `TempDirGuard` removes partial artifacts and
//!   `ChildReaper` kills and reaps the decoder on ANY early return, panic unwind, or drop. The body
//!   is synchronous and meant for a blocking worker thread; dropping an async wrapper future does
//!   NOT stop a running thread, so callers cancel through `CancelToken` and rely on the guards.

use crate::media_backend::{self, MediaBackend};
use crate::stitcher::fmp4::{
    create_audio_init_segment, create_audio_media_segment, parse_aac_config, AacConfig,
    AAC_SAMPLES_PER_FRAME,
};
use crate::take_media::{
    ResolvedGopAudio, SnapshotInterrupt, TakeMediaError, TakeMediaResolver, TakeMediaSnapshot,
};
use crate::timeaxis::{
    DurationMs, GopPcmSpan, PcmMapError, PcmTimingMap, Seq, TakeMediaRevision, TimingQualification,
    TimingQualificationError, APPROXIMATE_NAVIGATION_SOURCE_RATE_HZ,
};
use crate::transcription::artifact::{NormalizedAudioRevision, TranscriptArtifactEvidence};
use crate::types::TakeRef;
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use thiserror::Error;

/// Normalized output format (fixed for the transcript pipeline).
pub const NORMALIZED_SAMPLE_RATE_HZ: u32 = 16_000;
pub const NORMALIZED_CHANNELS: u8 = 1;
pub const NORMALIZED_SAMPLE_FORMAT: &str = "s16le";

/// Per-GOP residual bound (ms) between the decoded PCM span and the stored logical GOP span,
/// enforced by `PcmTimingMap::build`. Synthetic fixture evidence: a GOP's
/// audio is the AAC frames whose timestamps fall inside it (up to one 1024-sample frame of jitter,
/// 21.3 ms at 48 kHz, 23.2 ms at 44.1 kHz) while the stored logical span is
/// `last_video_pts - first_video_pts`, one video frame period short of the wall span (33.3 ms at
/// 30 fps, 41.7 ms at 24 fps). Those two effects bound the honest residual well under 100 ms; a
/// larger residual means dropped, duplicated, or drifting audio and is refused.
pub const PER_GOP_RESIDUAL_BOUND_MS: u64 = 100;

/// Intra-GOP audio timestamp skew bound: the span between a GOP's first and last audio frame
/// timestamps must match `(frames - 1) * 1024 / rate` within this many ms, so duplicated or
/// dropped frames inside a GOP are refused before any decode happens.
pub const INTRA_GOP_SKEW_BOUND_MS: u64 = 50;

/// Tolerance (16 kHz samples) between the frame-derived predicted output count and the decoder's
/// actual output count. Resampler rounding and the encoder's flush frame stay far below this; a
/// dropped or duplicated GOP (>= 16000 samples per second of audio) is far above it.
pub const OUTPUT_COUNT_TOLERANCE_SAMPLES: u64 = 1024;

/// Bytes read from the decoder's stdout per iteration (bounded memory, one cancellation poll each).
const DECODE_CHUNK_BYTES: usize = 64 * 1024;
/// Cap on retained decoder stderr text.
const STDERR_CAP_BYTES: usize = 16 * 1024;
/// Fixed disk safety margin added to every preflight estimate.
pub const DISK_SAFETY_MARGIN_BYTES: u64 = 64 * 1024 * 1024;
/// Poll interval for the cancellation-aware gate wait and child reaping.
const POLL_INTERVAL: Duration = Duration::from_millis(25);

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

// ---------------------------------------------------------------------------------------------
// Cancellation, hold registry, policy seam, gate
// ---------------------------------------------------------------------------------------------

/// Cooperative cancellation token shared between a job and its owner. Latched: once cancelled it
/// never resets.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    pub(crate) fn same_instance(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Capture-safety hold registry (one per `AppState`).
#[derive(Debug, Default)]
pub struct CaptureHoldRegistry {
    hold_epoch: AtomicU64,
    active: Mutex<Option<CancelToken>>,
}

impl CaptureHoldRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record an authoritative capture / Delay Loop start. Bumps the latched epoch and preempts
    /// the admitted job (if any) by tripping its token. Never blocks ingest: the only lock is the
    /// tiny token slot.
    pub fn begin_hold(&self, reason: &str) {
        let epoch = self.hold_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let preempted = match self.active.lock() {
            Ok(slot) => slot.as_ref().map(|token| {
                token.cancel();
                true
            }),
            Err(poison) => poison.into_inner().as_ref().map(|token| {
                token.cancel();
                true
            }),
        };
        tracing::debug!(
            target: "retakeforge::transcription",
            "capture hold {reason}: epoch {epoch}, preempted extraction: {}",
            preempted.unwrap_or(false)
        );
    }

    /// Monotonic count of holds that have BEGUN. A change between two observations proves a hold
    /// happened in between even if it already ended.
    pub fn hold_epoch(&self) -> u64 {
        self.hold_epoch.load(Ordering::SeqCst)
    }

    /// Register the admitted job's token so a later `begin_hold` preempts it. Returns `false`
    /// (and registers nothing) when another job is still registered.
    fn register_active(&self, token: &CancelToken) -> bool {
        let mut slot = self
            .active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if slot.is_some() {
            return false;
        }
        *slot = Some(token.clone());
        true
    }

    fn clear_active(&self, token: &CancelToken) {
        let mut slot = self
            .active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if slot
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(&active.0, &token.0))
        {
            *slot = None;
        }
    }
}

/// RAII registration of the active job token; cleared on any exit path.
struct ActiveRegistration<'r> {
    registry: &'r CaptureHoldRegistry,
    token: CancelToken,
}

impl Drop for ActiveRegistration<'_> {
    fn drop(&mut self) {
        self.registry.clear_active(&self.token);
    }
}

/// One observation of the capture hold state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoldObservation {
    /// `CaptureHoldRegistry::hold_epoch()` read BEFORE `held`, so a hold that starts between the
    /// two reads is seen either as `held` now or as an epoch change at the next observation.
    pub epoch: u64,
    /// True while recording assignment is armed (including a paused recording take) or a Delay
    /// Loop session is active.
    pub held: bool,
}

/// Policy seam: production is `AppState`; tests use doubles.
pub trait CaptureHoldPolicy: Sync {
    fn observe(&self) -> HoldObservation;
}

impl CaptureHoldPolicy for crate::AppState {
    fn observe(&self) -> HoldObservation {
        let epoch = self.capture_hold.hold_epoch();
        let held = self.hold_active();
        HoldObservation { epoch, held }
    }
}

/// Capacity-one admission gate for heavy transcript work. Same shape as `commands::DecodeGate`
/// but the wait is bounded and cancellation-aware.
pub struct TranscriptionGate {
    lock: Mutex<u32>,
    cv: Condvar,
    max: u32,
}

/// Process-wide gate; the transcription coordinator admits through this one instance.
pub static TRANSCRIPTION_GATE: TranscriptionGate = TranscriptionGate::new(1);

pub struct GatePermit<'g>(&'g TranscriptionGate);

impl Drop for GatePermit<'_> {
    fn drop(&mut self) {
        let mut n = self
            .0
            .lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        *n = n.saturating_sub(1);
        drop(n);
        self.0.cv.notify_one();
    }
}

impl TranscriptionGate {
    pub const fn new(max: u32) -> Self {
        Self {
            lock: Mutex::new(0),
            cv: Condvar::new(),
            max,
        }
    }

    /// Wait for a slot, polling `cancel` every `POLL_INTERVAL`.
    pub fn acquire(&self, cancel: &CancelToken) -> Result<GatePermit<'_>, ExtractionError> {
        let mut n = self
            .lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        loop {
            if cancel.is_cancelled() {
                return Err(ExtractionError::Cancelled {
                    stage: ExtractionStage::GateWait,
                });
            }
            if *n < self.max {
                *n += 1;
                return Ok(GatePermit(self));
            }
            let (guard, _) = self
                .cv
                .wait_timeout(n, POLL_INTERVAL)
                .unwrap_or_else(|poison| poison.into_inner());
            #[cfg(test)]
            if let Some(entered) = tests::GATE_WAITED.take() {
                let _ = entered.send(());
            }
            n = guard;
        }
    }

    /// Number of admitted jobs (tests).
    pub fn admitted(&self) -> u32 {
        *self
            .lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

/// Gap-free ownership for one extraction + inference attempt. The lease owns the capacity-one
/// permit and the one capture-preemption registration for the same latched cancellation token.
/// The coordinator can retain it across the extraction-to-inference handoff; standalone extraction
/// uses the same mechanism and simply drops the lease when extraction returns.
pub struct TranscriptionSessionLease<'a> {
    policy: &'a dyn CaptureHoldPolicy,
    registry: &'a CaptureHoldRegistry,
    gate: &'a TranscriptionGate,
    admitted_epoch: u64,
    cancel: CancelToken,
    _registration: ActiveRegistration<'a>,
    _permit: GatePermit<'a>,
}

impl<'a> TranscriptionSessionLease<'a> {
    /// Acquisition order is deliberate: observe hold, acquire the one heavy-work permit, register
    /// the cancellation token, then re-observe the latched epoch. No token is registered while
    /// waiting for the gate, and any hold in either admission race is detected.
    pub fn acquire(
        policy: &'a dyn CaptureHoldPolicy,
        registry: &'a CaptureHoldRegistry,
        gate: &'a TranscriptionGate,
        cancel: CancelToken,
    ) -> Result<Self, ExtractionError> {
        cancelled(&cancel, ExtractionStage::Admission)?;
        let admitted = policy.observe();
        if admitted.held {
            return Err(ExtractionError::Held);
        }
        let permit = gate.acquire(&cancel)?;
        if !registry.register_active(&cancel) {
            drop(permit);
            return Err(ExtractionError::Busy);
        }
        let registration = ActiveRegistration {
            registry,
            token: cancel.clone(),
        };
        let after_register = policy.observe();
        if after_register.held || after_register.epoch != admitted.epoch {
            return Err(ExtractionError::Preempted {
                admitted: admitted.epoch,
                observed: after_register.epoch,
            });
        }
        Ok(Self {
            policy,
            registry,
            gate,
            admitted_epoch: admitted.epoch,
            cancel,
            _registration: registration,
            _permit: permit,
        })
    }

    pub fn cancel_token(&self) -> &CancelToken {
        &self.cancel
    }

    pub fn admitted_epoch(&self) -> u64 {
        self.admitted_epoch
    }

    /// Recheck the cancellation latch and hold epoch at every heavy-work boundary. A capture/Delay
    /// Loop hold that starts and ends between checks still changes the epoch and fails closed.
    pub fn validate(&self, stage: ExtractionStage) -> Result<(), ExtractionError> {
        cancelled(&self.cancel, stage)?;
        let now = self.policy.observe();
        if now.held || now.epoch != self.admitted_epoch {
            return Err(ExtractionError::Preempted {
                admitted: self.admitted_epoch,
                observed: now.epoch,
            });
        }
        Ok(())
    }

    fn matches_request(&self, req: &ExtractionRequest<'_>) -> bool {
        std::ptr::eq(self.policy, req.policy)
            && std::ptr::eq(self.registry, req.registry)
            && std::ptr::eq(self.gate, req.gate)
            && self.cancel.same_instance(&req.cancel)
    }
}

// ---------------------------------------------------------------------------------------------
// Errors and result types
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractionStage {
    Admission,
    GateWait,
    Snapshot,
    /// Disk preflight (`df` subprocess) between the snapshot and the first temp write.
    Preflight,
    Streaming,
    Decode,
    Finalize,
    /// Sidecar inference under the same gap-free transcription session lease.
    Inference,
}

impl std::fmt::Display for ExtractionStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::Admission => "admission",
            Self::GateWait => "gate wait",
            Self::Snapshot => "snapshot",
            Self::Preflight => "disk preflight",
            Self::Streaming => "streaming",
            Self::Decode => "decode",
            Self::Finalize => "finalize",
            Self::Inference => "inference",
        };
        f.write_str(name)
    }
}

#[derive(Debug, Error)]
pub enum ExtractionError {
    #[error("extraction cancelled during {stage}")]
    Cancelled { stage: ExtractionStage },
    #[error("capture or Delay Loop is active; heavy transcript work is held")]
    Held,
    #[error("a capture hold began after admission (epoch {admitted} -> {observed}); result discarded, not requeued")]
    Preempted { admitted: u64, observed: u64 },
    #[error("another extraction or inference job is already admitted")]
    Busy,
    #[error("the extraction request does not match its transcription session lease")]
    MismatchedSessionLease,
    #[error(transparent)]
    TakeMedia(#[from] TakeMediaError),
    #[error("take media snapshot carries no AAC sequence header")]
    NoAudioHeader,
    #[error("AAC configuration is not usable: {0}")]
    AacConfig(String),
    #[error("the timing qualification carries no priming basis, so no shift can be applied")]
    UnqualifiedTiming,
    #[error("could not construct the canonical timing qualification: {0}")]
    InvalidTimingQualification(#[from] TimingQualificationError),
    #[error("AAC configuration is not qualified for transcript extraction ({reason}): object type {audio_object_type}, {sample_rate_hz} Hz, {channels} channel(s); qualified: AAC-LC (2), {qualified_sample_rate_hz} Hz, 1-2 channels")]
    UnqualifiedAudioConfig {
        audio_object_type: u8,
        sample_rate_hz: u32,
        channels: u8,
        qualified_sample_rate_hz: u32,
        reason: &'static str,
    },
    #[error("GOP {seq:?} holds no AAC frames; no timing can be fabricated for it")]
    MissingAudio { seq: Seq },
    #[error(
        "audio timestamp regression inside GOP {seq:?}: {actual_ms} ms after {previous_ms} ms"
    )]
    AudioTimestampRegression {
        seq: Seq,
        previous_ms: u32,
        actual_ms: u32,
    },
    #[error("audio skew inside GOP {seq:?}: {frames} frames span {actual_ms} ms, expected {expected_ms} ms (bound {bound_ms} ms)")]
    AudioSkew {
        seq: Seq,
        frames: u64,
        expected_ms: u64,
        actual_ms: u64,
        bound_ms: u64,
    },
    #[error("audio fMP4 mux failed: {0}")]
    Mux(String),
    #[error("free disk space on the temp volume could not be determined: {0}")]
    DiskSpaceUnknown(String),
    #[error("insufficient disk space: need {required_bytes} bytes, {available_bytes} available")]
    InsufficientDisk {
        required_bytes: u64,
        available_bytes: u64,
    },
    #[error("disk estimate overflowed")]
    EstimateOverflow,
    #[error("could not start ffmpeg: {0}")]
    DecodeSpawn(String),
    #[error("ffmpeg decode failed (status {status}): {stderr}")]
    DecodeFailed { status: String, stderr: String },
    #[error("decoder produced {bytes} bytes, not a whole number of s16le samples")]
    DecodeOutputMisaligned { bytes: u64 },
    #[error("decoded sample count {actual} differs from the frame-derived prediction {predicted} by more than {tolerance}")]
    SampleCountMismatch {
        predicted: u64,
        actual: u64,
        tolerance: u64,
    },
    #[error(transparent)]
    TimingMap(#[from] PcmMapError),
    #[error("arithmetic overflow computing {0}")]
    Overflow(&'static str),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Per-GOP evidence gathered while streaming (reported for qualification, not guessed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GopAudioEvidence {
    pub seq: Seq,
    pub aac_frames: u64,
    pub first_audio_ts_ms: u32,
    pub last_audio_ts_ms: u32,
    /// Raw-timestamp discontinuity at this GOP's start relative to a seamless continuation of the
    /// previous GOP's last frame (`first - previous_last - frame_period`, ms): 0 seamless,
    /// negative backward/repeat, positive gap. `None` for the first GOP. Evidence only (a
    /// pause-continued take legally carries any value here); it never enters the PCM coordinate.
    pub raw_discontinuity_ms: Option<i64>,
    /// Source-rate samples before this GOP's first frame (cumulative, gap-free mux position).
    pub source_sample_start: u64,
    /// Signed residual (ms, exact rational floored) between this GOP's PCM span and its stored
    /// logical span: `samples * 1000 / rate - stored_ms`.
    pub residual_ms: i64,
}

/// Temp artifact with explicit ownership of BOTH the file and the private directory that holds
/// it. The guard owns those two paths for its whole lifetime and gives out nothing but a
/// borrow: `path()` borrows `&self`, so a caller can read or copy the file only while the guard
/// is still alive, and dropping the guard (normally or on unwind) removes the file and the
/// directory. There is deliberately no transfer, persist, or disarm method: an owning move of
/// the file out of the guard would either hand back an orphan path or have to decide what to do
/// about an existing destination, and extraction needs neither. A consumer that wants a durable copy
/// reads `path()` and writes its own output under its own policy.
///
/// Crash-orphan limitation (documented, not solved): a SIGKILL or power loss between the temp
/// write and the drop leaves `.transcript-extract-*` directories under the temp root. No
/// automatic sweep exists; the coordinator owns any explicit, user-visible cleanup policy.
#[derive(Debug)]
pub struct TempArtifact {
    path: PathBuf,
    owned_dir: PathBuf,
}

impl TempArtifact {
    /// Borrow the artifact path. Valid only while the guard is alive, by construction.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempArtifact {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        let _ = fs::remove_dir_all(&self.owned_dir);
    }
}

/// Successful extraction output. Published only after the identity/hold recheck passed.
#[derive(Debug)]
pub struct ExtractedAudio {
    pub pcm: TempArtifact,
    pub revision: NormalizedAudioRevision,
    pub timing: PcmTimingMap,
    pub media_revision: TakeMediaRevision,
    pub timing_table_digest: u64,
    pub source_sample_rate_hz: u32,
    pub source_channels: u8,
    pub predicted_sample_count: u64,
    pub gop_evidence: Vec<GopAudioEvidence>,
}

impl ExtractedAudio {
    /// Copy the extraction-owned artifact evidence as one typed unit. Revision, timing digest, and
    /// qualification come from the same validated `PcmTimingMap`; normalized audio identity comes
    /// from this extraction result. Callers should apply this bundle rather than assigning
    /// the four artifact fields independently.
    pub fn artifact_evidence(&self) -> TranscriptArtifactEvidence {
        TranscriptArtifactEvidence::from_extraction(
            self.timing.revision().clone(),
            self.timing.timing_table_digest(),
            self.revision.clone(),
            self.timing.qualification().clone(),
        )
    }
}

// ---------------------------------------------------------------------------------------------
// RAII guards
// ---------------------------------------------------------------------------------------------

/// Removes the whole temp directory unless disarmed (fires on unwind too).
struct TempDirGuard {
    path: PathBuf,
    armed: bool,
}

impl TempDirGuard {
    fn create(root: &Path) -> std::io::Result<Self> {
        fs::create_dir_all(root)?;
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = root.join(format!(
            ".transcript-extract-{}-{counter}-{nanos}",
            std::process::id()
        ));
        fs::create_dir(&path)?;
        Ok(Self { path, armed: true })
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

/// Kills and reaps the decoder child on any exit path unless it was already waited for.
struct ChildReaper {
    child: Option<Child>,
}

impl ChildReaper {
    fn child(&mut self) -> &mut Child {
        self.child.as_mut().expect("child present until reaped")
    }

    /// Reap cooperatively: returns the exit status once the child has exited.
    fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        let status = self.child().wait()?;
        self.child = None;
        Ok(status)
    }
}

impl Drop for ChildReaper {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Disk preflight
// ---------------------------------------------------------------------------------------------

/// Peak temp footprint estimate for one extraction, computed with checked arithmetic from the
/// snapshot's logical duration and GOP count BEFORE any heavy temp write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskEstimate {
    /// Spec upper bound on the muxed AAC fMP4: AAC-LC raw data blocks are at most 6144 bits per
    /// channel per 1024-sample frame, plus per-sample trun entries and per-GOP box overhead.
    pub fmp4_peak_bytes: u64,
    /// Normalized PCM16 mono at 16 kHz for the predicted sample count plus priming/flush slack.
    pub pcm_bytes: u64,
    pub margin_bytes: u64,
    pub required_bytes: u64,
}

pub fn estimate_disk(
    duration_ms: u64,
    gop_count: u64,
    source_rate_hz: u32,
    channels: u8,
) -> Result<DiskEstimate, ExtractionError> {
    let overflow = |what| ExtractionError::Overflow(what);
    let rate = u64::from(source_rate_hz.max(1));
    // Frames: ceil(duration * rate / 1024 / 1000) plus one jitter frame per GOP plus one flush.
    let source_samples = duration_ms
        .checked_mul(rate)
        .ok_or(overflow("source samples"))?
        .div_ceil(1000);
    let frames = source_samples
        .div_ceil(u64::from(AAC_SAMPLES_PER_FRAME))
        .checked_add(gop_count)
        .and_then(|f| f.checked_add(1))
        .ok_or(overflow("aac frame count"))?;
    let per_frame = 768u64
        .checked_mul(u64::from(channels.max(1)))
        .and_then(|b| b.checked_add(8))
        .ok_or(overflow("aac frame bytes"))?;
    let fmp4_peak_bytes = frames
        .checked_mul(per_frame)
        .and_then(|b| b.checked_add(gop_count.checked_mul(256)?))
        .and_then(|b| b.checked_add(4096))
        .ok_or(overflow("fmp4 peak"))?;
    let normalized_samples = duration_ms
        .checked_mul(u64::from(NORMALIZED_SAMPLE_RATE_HZ))
        .ok_or(overflow("normalized samples"))?
        .div_ceil(1000)
        .checked_add(
            gop_count
                .checked_add(2)
                .and_then(|g| g.checked_mul(u64::from(AAC_SAMPLES_PER_FRAME)))
                .ok_or(overflow("normalized slack"))?,
        )
        .ok_or(overflow("normalized samples"))?;
    let pcm_bytes = normalized_samples
        .checked_mul(2)
        .ok_or(overflow("pcm bytes"))?;
    let required_bytes = fmp4_peak_bytes
        .checked_add(pcm_bytes)
        .and_then(|b| b.checked_add(DISK_SAFETY_MARGIN_BYTES))
        .ok_or(overflow("required bytes"))?;
    Ok(DiskEstimate {
        fmp4_peak_bytes,
        pcm_bytes,
        margin_bytes: DISK_SAFETY_MARGIN_BYTES,
        required_bytes,
    })
}

/// Drain a child pipe to EOF, keeping at most `cap` bytes; reports whether anything was dropped.
/// The pipe is always read to EOF so the child can never block on a full pipe.
fn drain_capped(mut pipe: impl Read, cap: usize) -> (Vec<u8>, bool) {
    let mut kept = Vec::new();
    let mut truncated = false;
    let mut buf = [0u8; 4096];
    loop {
        match pipe.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = cap.saturating_sub(kept.len());
                if n > room {
                    truncated = true;
                }
                kept.extend_from_slice(&buf[..n.min(room)]);
            }
        }
    }
    (kept, truncated)
}

/// Hard deadline for the `df` preflight subprocess (a hung network mount must not hang the job).
pub const DF_DEADLINE: Duration = Duration::from_secs(5);
/// Cap on retained `df` stdout/stderr (one mount line is well under 1 KiB).
const DF_OUTPUT_CAP_BYTES: usize = 8 * 1024;

/// `df` invocation seam (tests substitute scripts for hangs, oversize output, odd locales).
#[derive(Debug, Clone)]
pub struct DiskProbeProgram {
    pub program: PathBuf,
    /// Fixed arguments placed before the production `df -P -k <dir>` shape. Empty in production;
    /// tests use `sh <immutable-stub>` so Linux never execs a just-written script directly.
    pub prefix_args: Vec<OsString>,
}

impl Default for DiskProbeProgram {
    fn default() -> Self {
        Self {
            program: PathBuf::from("df"),
            prefix_args: Vec::new(),
        }
    }
}

/// Free bytes on the volume holding `dir`, via `df -P -k <dir>` run as a bounded child: spawned
/// with a null stdin, both pipes drained by threads into capped buffers, polled every
/// `POLL_INTERVAL` against `cancel` and `DF_DEADLINE`, and killed + reaped (`ChildReaper`) on
/// cancel, timeout, or any early return. Anything unparsable is `DiskSpaceUnknown` (fail closed);
/// no free-space value is ever assumed.
pub fn available_disk_bytes(dir: &Path, cancel: &CancelToken) -> Result<u64, ExtractionError> {
    available_disk_bytes_with(&DiskProbeProgram::default(), dir, cancel, DF_DEADLINE)
}

fn available_disk_bytes_with(
    probe: &DiskProbeProgram,
    dir: &Path,
    cancel: &CancelToken,
    deadline: Duration,
) -> Result<u64, ExtractionError> {
    if !cfg!(unix) {
        return Err(ExtractionError::DiskSpaceUnknown(
            "df preflight is only implemented for unix targets".into(),
        ));
    }
    let unknown = |message: String| ExtractionError::DiskSpaceUnknown(message);
    let child = retakeforge::host_command::host_command(&probe.program)
        .args(&probe.prefix_args)
        .arg("-P")
        .arg("-k")
        .arg(dir)
        // POSIX output regardless of the user's locale (header wording, digit grouping).
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| unknown(format!("df could not run: {e}")))?;
    #[cfg(all(test, unix))]
    tests::PROBE_PID.set(Some(child.id()));
    let mut reaper = ChildReaper { child: Some(child) };
    let stdout = reaper.child().stdout.take().expect("piped stdout");
    let stderr = reaper.child().stderr.take().expect("piped stderr");
    let out_thread = std::thread::spawn(move || drain_capped(stdout, DF_OUTPUT_CAP_BYTES));
    let err_thread = std::thread::spawn(move || drain_capped(stderr, DF_OUTPUT_CAP_BYTES).0);
    let started = Instant::now();
    let status = loop {
        let stop = if cancel.is_cancelled() {
            Some(ExtractionError::Cancelled {
                stage: ExtractionStage::Preflight,
            })
        } else if started.elapsed() >= deadline {
            Some(unknown(format!(
                "df did not finish within {} ms; killed",
                deadline.as_millis()
            )))
        } else {
            None
        };
        if let Some(error) = stop {
            // Dropping the reaper kills + waits the child; the closed pipes end both threads.
            drop(reaper);
            let _ = out_thread.join();
            let _ = err_thread.join();
            return Err(error);
        }
        match reaper.child().try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(POLL_INTERVAL),
            Err(e) => {
                drop(reaper);
                let _ = out_thread.join();
                let _ = err_thread.join();
                return Err(unknown(format!("df could not be waited for: {e}")));
            }
        }
    };
    let _ = reaper.wait();
    let (stdout, truncated) = out_thread
        .join()
        .map_err(|_| unknown("df stdout drain thread panicked".into()))?;
    let stderr = err_thread.join().unwrap_or_default();
    if !status.success() {
        return Err(unknown(format!(
            "df exited with {status}: {}",
            String::from_utf8_lossy(&stderr).trim()
        )));
    }
    if truncated {
        return Err(unknown(format!(
            "df output exceeded {DF_OUTPUT_CAP_BYTES} bytes; refusing to guess"
        )));
    }
    let text = String::from_utf8_lossy(&stdout);
    parse_df_available_kib(&text)
        .and_then(|kib| kib.checked_mul(1024))
        .ok_or_else(|| unknown(format!("unparsable df output: {text:?}")))
}

/// `df -P -k` prints a header then `<fs> <1K-blocks> <used> <available> <use%> <mount>`. Both
/// the filesystem name and the mount point may contain spaces, so neither end of the line is
/// stable; the `<use%>` token is the only anchor. The available count is the numeric token
/// immediately before the LAST token that ends in `%`, and the two tokens before it must be
/// numeric as well (blocks, used) so an odd line is refused rather than misread. Exactly one
/// data line is accepted (a directory names one volume).
fn parse_df_available_kib(stdout: &str) -> Option<u64> {
    let mut lines = stdout.lines().skip(1).filter(|l| !l.trim().is_empty());
    let line = lines.next()?;
    if lines.next().is_some() {
        return None;
    }
    let fields: Vec<&str> = line.split_whitespace().collect();
    // The first token that is a percentage preceded by three consistent counts and followed by
    // at least one mount token; a mount point that itself ends in '%' is therefore harmless.
    let mut candidates = (4..fields.len().saturating_sub(1)).filter_map(|i| {
        let pct: u8 = fields[i].strip_suffix('%')?.parse().ok()?;
        let blocks: u64 = fields[i - 3].parse().ok()?;
        let used: u64 = fields[i - 2].parse().ok()?;
        let available: u64 = fields[i - 1].parse().ok()?;
        (pct <= 100 && used <= blocks && available <= blocks).then_some(available)
    });
    candidates.next()
}

pub fn preflight_disk(
    dir: &Path,
    estimate: &DiskEstimate,
    cancel: &CancelToken,
) -> Result<u64, ExtractionError> {
    preflight_disk_with(
        &DiskProbeProgram::default(),
        dir,
        estimate,
        cancel,
        DF_DEADLINE,
    )
}

fn preflight_disk_with(
    probe: &DiskProbeProgram,
    dir: &Path,
    estimate: &DiskEstimate,
    cancel: &CancelToken,
    deadline: Duration,
) -> Result<u64, ExtractionError> {
    let available_bytes = available_disk_bytes_with(probe, dir, cancel, deadline)?;
    if available_bytes < estimate.required_bytes {
        return Err(ExtractionError::InsufficientDisk {
            required_bytes: estimate.required_bytes,
            available_bytes,
        });
    }
    Ok(available_bytes)
}

// ---------------------------------------------------------------------------------------------
// Extraction
// ---------------------------------------------------------------------------------------------

/// Decoder invocation seam. Production uses `ffmpeg` on PATH with the fixed normalization
/// arguments; tests may substitute a program (for example a script that sleeps) to exercise
/// cancellation and reaping without a real decode.
#[derive(Debug, Clone)]
pub struct DecoderProgram {
    pub program: PathBuf,
}

impl Default for DecoderProgram {
    fn default() -> Self {
        Self {
            program: PathBuf::from("ffmpeg"),
        }
    }
}

/// Everything one extraction needs. Locks are reached only through the resolver.
pub struct ExtractionRequest<'a> {
    pub resolver: &'a TakeMediaResolver<'a>,
    pub take_ref: TakeRef,
    pub media_generation: u64,
    pub policy: &'a dyn CaptureHoldPolicy,
    pub registry: &'a CaptureHoldRegistry,
    pub gate: &'a TranscriptionGate,
    pub temp_root: &'a Path,
    pub cancel: CancelToken,
    pub decoder: DecoderProgram,
    pub media_backend: MediaBackend,
    pub disk_probe: DiskProbeProgram,
}

fn cancelled(cancel: &CancelToken, stage: ExtractionStage) -> Result<(), ExtractionError> {
    if cancel.is_cancelled() {
        Err(ExtractionError::Cancelled { stage })
    } else {
        Ok(())
    }
}

/// Exact rational `value * 16000 / rate`, floored once.
fn to_normalized(value: u64, rate: u32) -> Result<u64, ExtractionError> {
    let scaled = u128::from(value)
        .checked_mul(u128::from(NORMALIZED_SAMPLE_RATE_HZ))
        .ok_or(ExtractionError::Overflow("normalized sample position"))?
        / u128::from(rate.max(1));
    u64::try_from(scaled).map_err(|_| ExtractionError::Overflow("normalized sample position"))
}

/// The canonical priming assumption, fixture identity, source rate, and cited examples live in
/// `timeaxis` with their validator. Extraction consumes that one allowlisted profile so its math
/// and the persisted disclosure cannot drift. Passing the profile remains configuration evidence,
/// never proof of the encoder that produced this take.

/// Gate the parsed AAC configuration BEFORE any mux, temp write, or decode (R2). Only the
/// configuration the fixtures qualified is accepted: AAC-LC (`audioObjectType == 2`) signalled by
/// a plain two-byte AudioSpecificConfig (so no implicit or explicit SBR/PS extension can hide
/// behind the same object type), a qualified sample rate, and one or two channels.
///
/// This is a PROFILE and RATE gate. It does not and cannot establish encoder provenance: the same
/// AudioSpecificConfig bytes are emitted by encoders with different priming. Passing it yields an
/// `ApproximateNavigation` qualification, never a measured one.
pub fn qualify_aac_config(aac: &AacConfig) -> Result<TimingQualification, ExtractionError> {
    let refuse = |reason: &'static str| ExtractionError::UnqualifiedAudioConfig {
        audio_object_type: aac.audio_object_type,
        sample_rate_hz: aac.sample_rate,
        channels: aac.channels,
        qualified_sample_rate_hz: APPROXIMATE_NAVIGATION_SOURCE_RATE_HZ,
        reason,
    };
    if aac.audio_object_type != 2 {
        return Err(refuse("audio object type is not AAC-LC"));
    }
    if aac.asc.len() != 2 {
        return Err(refuse(
            "AudioSpecificConfig carries extension data (SBR/PS or explicit rate); not qualified",
        ));
    }
    // GASpecificConfig tail of the two-byte ASC: frameLengthFlag (bit 2), dependsOnCoreCoder
    // (bit 1), extensionFlag (bit 0). A 960-sample frame length or a core coder would break the
    // 1024-samples-per-frame coordinate the mux and the count check rest on.
    if aac.asc[1] & 0x07 != 0 {
        return Err(refuse(
            "AudioSpecificConfig is not plain 1024-sample AAC-LC (frameLengthFlag/dependsOnCoreCoder/extensionFlag set)",
        ));
    }
    if aac.sample_rate != APPROXIMATE_NAVIGATION_SOURCE_RATE_HZ {
        return Err(refuse("sample rate not measured by any fixture"));
    }
    if !(1..=2).contains(&aac.channels) {
        return Err(refuse("channel configuration is not mono or stereo"));
    }
    Ok(TimingQualification::current_approximate_navigation(
        NORMALIZED_SAMPLE_RATE_HZ,
    )?)
}

/// The normalized priming the map must shift by, read back out of the qualification that will
/// travel with it. Reading it from one place is what keeps the arithmetic and the disclosure in
/// agreement: a qualification with no basis cannot silently become a zero shift.
fn assumed_normalized_priming(qualification: &TimingQualification) -> Result<u64, ExtractionError> {
    qualification
        .basis
        .as_ref()
        .map(|basis| basis.assumed_priming_normalized_samples)
        .ok_or(ExtractionError::UnqualifiedTiming)
}

/// Run one capture-safe extraction to completion (synchronous; run it on a blocking thread).
/// This compatibility wrapper acquires and drops a session lease around extraction only. Callers
/// that also run inference use `extract_take_audio_with_lease` and retain the same lease across
/// sidecar inference.
pub fn extract_take_audio(req: ExtractionRequest<'_>) -> Result<ExtractedAudio, ExtractionError> {
    let lease =
        TranscriptionSessionLease::acquire(req.policy, req.registry, req.gate, req.cancel.clone())?;
    extract_take_audio_with_lease(req, &lease)
}

/// Run extraction under an already-admitted gap-free session. This entry never reacquires the gate
/// or registers a second token, preventing handoff deadlock while keeping standalone behavior.
pub fn extract_take_audio_with_lease(
    req: ExtractionRequest<'_>,
    lease: &TranscriptionSessionLease<'_>,
) -> Result<ExtractedAudio, ExtractionError> {
    if !lease.matches_request(&req) {
        return Err(ExtractionError::MismatchedSessionLease);
    }
    lease.validate(ExtractionStage::Snapshot)?;
    let cancel = req.cancel.clone();
    let admitted_epoch = lease.admitted_epoch();

    // Snapshot: Project/ring/spool locks are taken and released inside the resolver. The resolver
    // polls this checkpoint before every spool gate wait slice, before every spool record it scans,
    // and periodically inside large records (R3), so a cancel or a capture hold that begins during
    // a long header scan aborts the snapshot itself instead of being noticed only afterwards.
    let policy = req.policy;
    let snapshot_checkpoint = move || -> Option<SnapshotInterrupt> {
        if cancel.is_cancelled() {
            return Some(SnapshotInterrupt::Cancelled);
        }
        let now = policy.observe();
        if now.held || now.epoch != admitted_epoch {
            return Some(SnapshotInterrupt::Preempted);
        }
        None
    };
    let snapshot = req
        .resolver
        .resolve_checked(&req.take_ref, req.media_generation, &snapshot_checkpoint)
        .map_err(|error| match error {
            TakeMediaError::Interrupted {
                reason: SnapshotInterrupt::Cancelled,
            } => ExtractionError::Cancelled {
                stage: ExtractionStage::Snapshot,
            },
            TakeMediaError::Interrupted {
                reason: SnapshotInterrupt::Preempted,
            } => ExtractionError::Preempted {
                admitted: admitted_epoch,
                observed: req.policy.observe().epoch,
            },
            other => ExtractionError::TakeMedia(other),
        })?;
    let cancel = req.cancel.clone();
    let aac_header = snapshot
        .aac_header
        .clone()
        .ok_or(ExtractionError::NoAudioHeader)?;
    let aac = parse_aac_config(&aac_header).map_err(ExtractionError::AacConfig)?;
    // R2: only the qualified AAC configuration is muxed; anything else is a typed refusal BEFORE
    // any temp write or decode, never a silently wrong coordinate.
    let timing_qualification = qualify_aac_config(&aac)?;
    let estimate = estimate_disk(
        snapshot.revision.duration_ms.0,
        snapshot.revision.gop_count,
        aac.sample_rate,
        aac.channels,
    )?;
    // The root must exist for `df` to name its volume; creating it is not a heavy write.
    fs::create_dir_all(req.temp_root)?;
    preflight_disk_with(
        &req.disk_probe,
        req.temp_root,
        &estimate,
        &cancel,
        DF_DEADLINE,
    )?;

    let mut temp = TempDirGuard::create(req.temp_root)?;
    let fmp4_path = temp.path.join("audio.fmp4");
    let pcm_path = temp.path.join("audio-16k-mono.s16le");

    let streamed = stream_audio_fmp4(
        req.resolver,
        &snapshot,
        &aac_header,
        aac.sample_rate,
        &fmp4_path,
        estimate.fmp4_peak_bytes,
        &cancel,
    )?;

    cancelled(&cancel, ExtractionStage::Decode)?;
    let decoded = media_backend::transcript_audio(req.media_backend, || {
        decode_to_pcm(&req.decoder, &fmp4_path, &pcm_path, &cancel)
    })?;
    // The fMP4 is no longer needed; free its bytes before finalization.
    let _ = fs::remove_file(&fmp4_path);

    cancelled(&cancel, ExtractionStage::Finalize)?;
    // Without an edit list the decoder emits exactly one 1024-sample block per AAC frame (measured
    // in synthetic fixtures: 189 frames -> 64512, 283 -> 96597, 376 -> 128341 samples at 16 kHz
    // from 48 kHz). The codec priming therefore SHIFTS the content by `priming` samples inside a
    // fixed total instead of adding samples: the first span grows by it and the last span shrinks
    // by it.
    // The map SHIFTS by the assumed priming; `timing_qualification` is the record that this
    // number is an assumption. The two come from one place so they cannot drift apart.
    let priming = assumed_normalized_priming(&timing_qualification)?;
    let predicted = to_normalized(streamed.total_source_samples, aac.sample_rate)?;
    let tolerance = OUTPUT_COUNT_TOLERANCE_SAMPLES;
    if decoded.sample_count.abs_diff(predicted) > tolerance {
        return Err(ExtractionError::SampleCountMismatch {
            predicted,
            actual: decoded.sample_count,
            tolerance,
        });
    }

    // Per-GOP normalized spans from cumulative source positions (rounding never accumulates).
    // The priming shift is folded into the first span (the decoded content really is delayed by
    // that much relative to the logical axis) and taken back out of the last span; any residual
    // decoder/resampler difference (bounded by `tolerance` above) is absorbed by the last span so
    // the spans cover exactly the samples that exist on disk.
    let mut spans = Vec::with_capacity(streamed.evidence.len());
    let mut cursor = 0u64;
    let mut evidence = streamed.evidence;
    let last_index = evidence.len().saturating_sub(1);
    for (index, gop) in evidence.iter_mut().enumerate() {
        let next_source = gop
            .source_sample_start
            .checked_add(
                gop.aac_frames
                    .checked_mul(u64::from(AAC_SAMPLES_PER_FRAME))
                    .ok_or(ExtractionError::Overflow("gop source samples"))?,
            )
            .ok_or(ExtractionError::Overflow("gop source samples"))?;
        let start_norm = to_normalized(gop.source_sample_start, aac.sample_rate)?;
        let end_norm = to_normalized(next_source, aac.sample_rate)?;
        let mut count = end_norm - start_norm;
        if index == 0 {
            count = count
                .checked_add(priming)
                .ok_or(ExtractionError::Overflow("first span"))?;
        }
        if index == last_index {
            // Exactly the samples that remain on disk after the earlier spans.
            count = decoded
                .sample_count
                .checked_sub(cursor)
                .filter(|remaining| *remaining > 0)
                .ok_or(ExtractionError::SampleCountMismatch {
                    predicted,
                    actual: decoded.sample_count,
                    tolerance,
                })?;
        }
        let stored_ms = snapshot.timings[index].duration.0;
        gop.residual_ms = i64::try_from(count * 1000 / u64::from(NORMALIZED_SAMPLE_RATE_HZ))
            .map_err(|_| ExtractionError::Overflow("residual"))?
            - i64::try_from(stored_ms).map_err(|_| ExtractionError::Overflow("residual"))?;
        spans.push(GopPcmSpan {
            seq: gop.seq,
            pcm_start_sample: cursor,
            pcm_sample_count: count,
        });
        cursor = cursor
            .checked_add(count)
            .ok_or(ExtractionError::Overflow("pcm cursor"))?;
    }
    let timing = PcmTimingMap::build(
        &snapshot.time_map,
        spans,
        NORMALIZED_SAMPLE_RATE_HZ,
        DurationMs(PER_GOP_RESIDUAL_BOUND_MS),
        timing_qualification,
    )?;

    // Publication recheck: identity, revision, hold epoch, hold state, cancellation. A hold that
    // began and ended during the job shows up as an epoch change.
    cancelled(&cancel, ExtractionStage::Finalize)?;
    let final_observation = req.policy.observe();
    if final_observation.epoch != admitted_epoch || final_observation.held {
        return Err(ExtractionError::Preempted {
            admitted: admitted_epoch,
            observed: final_observation.epoch,
        });
    }
    let current = req
        .resolver
        .resolve_take_media_revision(&req.take_ref, req.media_generation)?;
    if current != snapshot.revision {
        return Err(TakeMediaError::RevisionMismatch {
            take_id: req.take_ref.take,
            message: "persisted take revision changed during extraction".into(),
        }
        .into());
    }

    // Ownership handoff: the guard is disarmed and the artifact takes over the directory.
    temp.disarm();
    Ok(ExtractedAudio {
        pcm: TempArtifact {
            path: pcm_path,
            owned_dir: temp.path.clone(),
        },
        revision: NormalizedAudioRevision {
            sample_rate_hz: NORMALIZED_SAMPLE_RATE_HZ,
            channels: NORMALIZED_CHANNELS,
            sample_format: NORMALIZED_SAMPLE_FORMAT.to_string(),
            sample_count: decoded.sample_count,
            pcm_sha256: decoded.sha256,
        },
        timing,
        media_revision: snapshot.revision.clone(),
        timing_table_digest: snapshot.timing_table_digest,
        source_sample_rate_hz: aac.sample_rate,
        source_channels: aac.channels,
        predicted_sample_count: predicted,
        gop_evidence: evidence,
    })
}

struct StreamedAudio {
    total_source_samples: u64,
    evidence: Vec<GopAudioEvidence>,
}

/// Stream every GOP's AAC frames into one gap-free audio fMP4 on disk. Each GOP is read under
/// one brief lock observation (ring) or one gated spool read; the lock is released before the
/// bytes are muxed and written. Timestamp evidence is checked per GOP before anything is decoded.
fn stream_audio_fmp4(
    resolver: &TakeMediaResolver<'_>,
    snapshot: &TakeMediaSnapshot,
    aac_header: &[u8],
    source_rate: u32,
    fmp4_path: &Path,
    peak_bytes: u64,
    cancel: &CancelToken,
) -> Result<StreamedAudio, ExtractionError> {
    let init = create_audio_init_segment(aac_header).map_err(ExtractionError::Mux)?;
    let mut out = BufWriter::new(File::create(fmp4_path)?);
    let mut written = 0u64;
    out.write_all(&init)?;
    written += init.len() as u64;

    let mut reader = resolver.open_gop_reader(snapshot);
    let mut evidence = Vec::with_capacity(snapshot.gop_sources.len());
    let mut cumulative_frames = 0u64;
    let mut previous_last_ts: Option<u32> = None;
    // Nominal ms between consecutive AAC frames at the source rate (21 at 48 kHz), used only to
    // express the between-GOP raw discontinuity relative to "seamless".
    let frame_period_ms =
        u32::try_from(u64::from(AAC_SAMPLES_PER_FRAME) * 1000 / u64::from(source_rate.max(1)))
            .map_err(|_| ExtractionError::Overflow("frame period"))?;
    for (index, row) in snapshot.gop_sources.iter().enumerate() {
        cancelled(cancel, ExtractionStage::Streaming)?;
        let seq = row.seq;
        let ResolvedGopAudio { audio_frames, .. } = reader.read_audio(seq)?;
        // Same predicate as the muxer: raw AAC packets only.
        let frames: Vec<_> = audio_frames
            .into_iter()
            .filter(|f| !f.is_video && f.data.len() > 2 && f.data[1] == 0x01)
            .collect();
        let Some(first) = frames.first() else {
            return Err(ExtractionError::MissingAudio { seq });
        };
        let last = frames.last().expect("non-empty");
        let frame_count = frames.len() as u64;
        // Between GOPs the raw timestamp may legally jump backward, repeat, or leave a gap: a
        // pause-continued take (`resume_pending`) keeps its ordered GOP ownership while the
        // encoder clock restarts. The PCM coordinate never reads those numbers (frame k of the
        // take is muxed at k * 1024 samples, per-GOP counts are bound to the stored logical span
        // by the residual check), so a cross-GOP discontinuity is recorded as evidence, not
        // refused. Corruption WITHIN a GOP (regression or skew among its own frames) is the only
        // thing raw timestamps can prove and is still refused below.
        let raw_discontinuity_ms = previous_last_ts.map(|previous| {
            i64::from(first.timestamp_ms) - i64::from(previous) - i64::from(frame_period_ms)
        });
        for pair in frames.windows(2) {
            if pair[1].timestamp_ms < pair[0].timestamp_ms {
                return Err(ExtractionError::AudioTimestampRegression {
                    seq,
                    previous_ms: pair[0].timestamp_ms,
                    actual_ms: pair[1].timestamp_ms,
                });
            }
        }
        let expected_ms = (frame_count - 1)
            .checked_mul(u64::from(AAC_SAMPLES_PER_FRAME))
            .and_then(|s| s.checked_mul(1000))
            .ok_or(ExtractionError::Overflow("intra-gop span"))?
            / u64::from(source_rate.max(1));
        let actual_ms = u64::from(last.timestamp_ms - first.timestamp_ms);
        if expected_ms.abs_diff(actual_ms) > INTRA_GOP_SKEW_BOUND_MS {
            return Err(ExtractionError::AudioSkew {
                seq,
                frames: frame_count,
                expected_ms,
                actual_ms,
                bound_ms: INTRA_GOP_SKEW_BOUND_MS,
            });
        }
        let source_sample_start = cumulative_frames
            .checked_mul(u64::from(AAC_SAMPLES_PER_FRAME))
            .ok_or(ExtractionError::Overflow("source sample start"))?;
        let segment = create_audio_media_segment(
            &frames,
            (index as u32).saturating_add(1),
            source_sample_start,
            source_rate,
            // The next fragment's base advances by exactly the nominal frame count, so
            // the durations must span exactly that many ticks (scaled from the real
            // intra-GOP timestamp deltas; the skew bound above keeps the ratio ~1).
            Some(frame_count * u64::from(AAC_SAMPLES_PER_FRAME)),
        )
        .map_err(ExtractionError::Mux)?;
        written = written
            .checked_add(segment.len() as u64)
            .ok_or(ExtractionError::Overflow("fmp4 bytes"))?;
        if written > peak_bytes {
            return Err(ExtractionError::Mux(format!(
                "muxed audio exceeds the preflight peak estimate ({written} > {peak_bytes} bytes) at GOP {seq:?}"
            )));
        }
        out.write_all(&segment)?;
        evidence.push(GopAudioEvidence {
            seq,
            aac_frames: frame_count,
            first_audio_ts_ms: first.timestamp_ms,
            last_audio_ts_ms: last.timestamp_ms,
            raw_discontinuity_ms,
            source_sample_start,
            residual_ms: 0,
        });
        previous_last_ts = Some(last.timestamp_ms);
        cumulative_frames = cumulative_frames
            .checked_add(frame_count)
            .ok_or(ExtractionError::Overflow("frame count"))?;
    }
    out.flush()?;
    out.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    Ok(StreamedAudio {
        total_source_samples: cumulative_frames
            .checked_mul(u64::from(AAC_SAMPLES_PER_FRAME))
            .ok_or(ExtractionError::Overflow("total source samples"))?,
        evidence,
    })
}

struct DecodedPcm {
    sample_count: u64,
    sha256: String,
}

/// One bounded FFmpeg decode of the fMP4 to 16 kHz mono s16le, streamed to `pcm_path` while the
/// SHA-256 and sample count are computed. A pump thread owns stdout (64 KiB reads), a drain thread
/// caps stderr, and this thread polls cancellation + `try_wait`; cancellation kills the child
/// (closing the pipes so both threads finish) and `ChildReaper` reaps it on every exit path.
fn decode_to_pcm(
    decoder: &DecoderProgram,
    fmp4_path: &Path,
    pcm_path: &Path,
    cancel: &CancelToken,
) -> Result<DecodedPcm, ExtractionError> {
    let child = retakeforge::host_command::host_command(&decoder.program)
        .arg("-nostdin")
        .arg("-v")
        .arg("error")
        .arg("-i")
        .arg(fmp4_path)
        .arg("-vn")
        .arg("-f")
        .arg(NORMALIZED_SAMPLE_FORMAT)
        .arg("-ac")
        .arg(NORMALIZED_CHANNELS.to_string())
        .arg("-ar")
        .arg(NORMALIZED_SAMPLE_RATE_HZ.to_string())
        .arg("-")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| ExtractionError::DecodeSpawn(e.to_string()))?;
    let mut reaper = ChildReaper { child: Some(child) };
    let stdout = reaper.child().stdout.take().expect("piped stdout");
    let stderr = reaper.child().stderr.take().expect("piped stderr");
    let pcm_file = File::create(pcm_path)?;

    let pump = std::thread::spawn(move || -> std::io::Result<(u64, String)> {
        let mut stdout = stdout;
        let mut writer = BufWriter::new(pcm_file);
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; DECODE_CHUNK_BYTES];
        let mut bytes = 0u64;
        loop {
            let n = stdout.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            writer.write_all(&buf[..n])?;
            bytes += n as u64;
        }
        writer.flush()?;
        writer
            .into_inner()
            .map_err(|e| e.into_error())?
            .sync_all()?;
        Ok((bytes, format!("{:x}", hasher.finalize())))
    });
    let drain = std::thread::spawn(move || drain_capped(stderr, STDERR_CAP_BYTES).0);

    let status = loop {
        if cancel.is_cancelled() {
            // Dropping the reaper kills + waits the child; the closed pipes end both threads.
            drop(reaper);
            let _ = pump.join();
            let _ = drain.join();
            return Err(ExtractionError::Cancelled {
                stage: ExtractionStage::Decode,
            });
        }
        match reaper.child().try_wait()? {
            Some(status) => break status,
            None => std::thread::sleep(POLL_INTERVAL),
        }
    };
    let _ = reaper.wait();
    let stderr_text = drain
        .join()
        .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_string())
        .unwrap_or_default();
    let (bytes, sha256) = pump
        .join()
        .map_err(|_| std::io::Error::other("pcm pump thread panicked"))??;
    if !status.success() {
        return Err(ExtractionError::DecodeFailed {
            status: status.to_string(),
            stderr: stderr_text,
        });
    }
    if bytes % 2 != 0 {
        return Err(ExtractionError::DecodeOutputMisaligned { bytes });
    }
    Ok(DecodedPcm {
        sample_count: bytes / 2,
        sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::{BufferConfig, GopBuffer, RingBuffer, SourceId};
    use crate::spool::GopSpool;
    use crate::timeaxis::{PcmMs, TimingQualificationKind};
    use crate::types::{
        BufferRange, Project, ProjectStatus, ScopedSettings, Segment, Take, TakeState,
    };
    use crate::video::{Gop, MediaFrame};
    use std::collections::HashMap;
    use std::process::Command;
    use std::sync::{OnceLock, RwLock};
    use std::thread;

    thread_local! {
        pub(super) static GATE_WAITED: std::cell::Cell<Option<std::sync::mpsc::Sender<()>>> = const { std::cell::Cell::new(None) };
        #[cfg(unix)]
        pub(super) static PROBE_PID: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    }

    /// Every FFmpeg fixture here is synthetic and serial. The fixtures are REQUIRED: a missing
    /// `ffmpeg` fails the test loudly (CI installs it) instead of passing green with nothing
    /// measured. Set
    /// `RETAKEFORGE_SKIP_FFMPEG_FIXTURES=1` to opt out on a machine without it; the skip is then
    /// explicit in the run output and in this environment variable, never silent.
    fn require_ffmpeg() -> bool {
        static PRESENT: OnceLock<bool> = OnceLock::new();
        if *PRESENT.get_or_init(|| {
            Command::new("ffmpeg")
                .arg("-version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        }) {
            return true;
        }
        if std::env::var_os("RETAKEFORGE_SKIP_FFMPEG_FIXTURES").is_some() {
            eprintln!("SKIPPED (RETAKEFORGE_SKIP_FFMPEG_FIXTURES set): ffmpeg not on PATH; this fixture measured nothing");
            return false;
        }
        panic!("ffmpeg is required for this fixture and is not on PATH (set RETAKEFORGE_SKIP_FFMPEG_FIXTURES=1 to skip explicitly)");
    }

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "retakeforge-extraction-{label}-{}-{counter}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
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

    const SOURCE: SourceId = match SourceId::from_u128(0xE7_0000_0000_0000_0000_0000_0000_0001) {
        Some(id) => id,
        None => unreachable!(),
    };
    const GEN: u64 = 3;
    const TAKE: TakeRef = TakeRef {
        project: 1,
        segment: 10,
        take: 20,
    };
    const AVC: [u8; 4] = [0x01, 0x64, 0x00, 0x1f];
    const SOURCE_RATE: u32 = 48_000;
    /// Synthesize one AAC-LC ADTS stream and split it into raw frames + the RTMP sequence header.
    fn synth_aac(dir: &Path, name: &str, expr: &str, seconds: u32) -> (Vec<Vec<u8>>, Vec<u8>) {
        let path = dir.join(format!("{name}.aac"));
        let status = Command::new("ffmpeg")
            .args(["-y", "-v", "error", "-f", "lavfi", "-i"])
            .arg(format!("aevalsrc=exprs={expr}:s={SOURCE_RATE}:d={seconds}"))
            .args(["-c:a", "aac", "-b:a", "128k", "-f", "adts"])
            .arg(&path)
            .stdin(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "ffmpeg could not synthesize {name}");
        let data = fs::read(&path).unwrap();
        let mut frames = Vec::new();
        let mut i = 0usize;
        while i + 7 <= data.len() {
            assert_eq!(data[i], 0xFF);
            assert_eq!(data[i + 1] & 0xF0, 0xF0);
            let protection_absent = data[i + 1] & 1;
            let flen = (((data[i + 3] & 0x03) as usize) << 11)
                | ((data[i + 4] as usize) << 3)
                | ((data[i + 5] as usize) >> 5);
            let hdr = if protection_absent == 1 { 7 } else { 9 };
            frames.push(data[i + hdr..i + flen].to_vec());
            i += flen;
        }
        let profile = (data[2] >> 6) & 0x03;
        let freq_index = (data[2] >> 2) & 0x0F;
        let channels = ((data[2] & 1) << 2) | (data[3] >> 6);
        let aot = profile + 1;
        let asc = [
            (aot << 3) | (freq_index >> 1),
            ((freq_index & 1) << 7) | (channels << 3),
        ];
        (frames, [&[0xAFu8, 0x00][..], &asc[..]].concat())
    }

    /// One GOP arrangement: `frames_per_gop` AAC frames per GOP, GOP starts spaced by the audio
    /// they carry (wall time), video frames spanning `logical_ms` (the stored `Gop.duration`).
    #[derive(Clone, Copy)]
    struct Layout {
        frames_per_gop: usize,
        logical_ms: u64,
    }

    impl Layout {
        fn wall_ms(&self) -> u64 {
            self.frames_per_gop as u64 * 1024 * 1000 / u64::from(SOURCE_RATE)
        }

        fn audio_ts(&self, gop_index: u64, frame_index: u64) -> u32 {
            (gop_index * self.wall_ms() + frame_index * 1024 * 1000 / u64::from(SOURCE_RATE)) as u32
        }

        /// Build one GOP with a keyframe plus four inter frames spanning `logical_ms`, and the
        /// given raw AAC frames interleaved at their source-rate timestamps.
        fn build_gop(&self, gop_index: u64, aac_frames: &[Vec<u8>], video_bytes: usize) -> Gop {
            let start = gop_index * self.wall_ms();
            let mut gop = Gop::new(
                Duration::from_millis(start),
                Duration::from_millis(start),
                Duration::from_millis(self.logical_ms),
            );
            let mut frames: Vec<MediaFrame> = Vec::new();
            let mut key = vec![0x17, 0x01, 0x00, 0x00, 0x00];
            key.resize(video_bytes.max(5), 0xAB);
            frames.push(MediaFrame {
                data: key,
                timestamp_ms: start as u32,
                is_video: true,
            });
            for step in 1..=4u64 {
                let mut inter = vec![0x27, 0x01, 0x00, 0x00, 0x00];
                inter.resize(video_bytes.max(5), 0xCD);
                frames.push(MediaFrame {
                    data: inter,
                    timestamp_ms: (start + step * self.logical_ms / 4) as u32,
                    is_video: true,
                });
            }
            for (i, payload) in aac_frames.iter().enumerate() {
                frames.push(MediaFrame {
                    data: [&[0xAFu8, 0x01][..], payload].concat(),
                    timestamp_ms: self.audio_ts(gop_index, i as u64),
                    is_video: false,
                });
            }
            frames.sort_by_key(|f| f.timestamp_ms);
            gop.frames = frames;
            gop
        }
    }

    /// 94 frames x 1024 / 48000 = 2005.33 ms of audio per 2000 ms logical GOP.
    const LAYOUT_2S: Layout = Layout {
        frames_per_gop: 94,
        logical_ms: 2000,
    };
    /// 47 frames = 1002.67 ms of audio per 1000 ms logical GOP (finer split of the same stream).
    const LAYOUT_1S: Layout = Layout {
        frames_per_gop: 47,
        logical_ms: 1000,
    };
    /// 141 frames = 3008 ms of audio per 3000 ms logical GOP (coarser grouping).
    const LAYOUT_3S: Layout = Layout {
        frames_per_gop: 141,
        logical_ms: 3000,
    };

    fn project(first: u64, last: u64, duration_ms: u64) -> Project {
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
                    recorded_at: "2026-09-05T00:00:00Z".into(),
                    modified_at: "2026-09-05T00:00:00Z".into(),
                    press_started_ms: None,
                    press_ended_ms: None,
                    discarded_running: false,
                    media_source_id: Some(SOURCE.to_hex()),
                    media_generation: Some(GEN),
                    take_ownership_id: None,
                }],
                notes: Vec::new(),
                tags: Vec::new(),
                order: 0,
                created_at: "2026-09-05T00:00:00Z".into(),
                modified_at: "2026-09-05T00:00:00Z".into(),
            }],
            status: ProjectStatus::Draft,
            export_targets: Vec::new(),
            settings: ScopedSettings::default(),
            created_at: "2026-09-05T00:00:00Z".into(),
            modified_at: "2026-09-05T00:00:00Z".into(),
            last_opened_at: "2026-09-05T00:00:00Z".into(),
            recording_segment_id: None,
            recording_take_id: None,
            recording_insert_after: None,
            pending_press_started_ms: None,
            rewound: None,
            recording_run: 0,
        }
    }

    struct Harness {
        dir: TestDir,
        project: RwLock<Project>,
        ring: RingBuffer,
        active: Mutex<Option<GopSpool>>,
        archived: Mutex<Vec<GopSpool>>,
        registry: CaptureHoldRegistry,
        gate: TranscriptionGate,
        temp_root: PathBuf,
    }

    impl Harness {
        fn new(label: &str, gop_count: u64, logical_ms: u64, ring_window: Duration) -> Self {
            let ring = RingBuffer::with_source(
                BufferConfig {
                    max_duration: ring_window,
                    max_memory_bytes: usize::MAX,
                },
                SOURCE,
            );
            ring.reseed_next(1);
            let dir = TestDir::new(label);
            let temp_root = dir.path().join("extract-tmp");
            Self {
                dir,
                project: RwLock::new(project(1, gop_count, gop_count * logical_ms)),
                ring,
                active: Mutex::new(None),
                archived: Mutex::new(Vec::new()),
                registry: CaptureHoldRegistry::new(),
                gate: TranscriptionGate::new(1),
                temp_root,
            }
        }

        fn install_headers(&self, aac_header: &[u8]) {
            self.ring.set_avc_sequence_header(AVC.to_vec());
            self.ring.set_aac_sequence_header(aac_header.to_vec());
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

        /// Mirror ingest: ring identity first, then the spool copy stamped with the row's id.
        fn ingest(&self, gop: &Gop) -> u64 {
            let pushed = self.ring.push_next(gop.clone());
            let mut active = self.active.lock().unwrap();
            if let Some(spool) = active.as_mut() {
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

        fn with_spool(&self) {
            let path = self.dir.path().join("spool").join("session.gopspool");
            *self.active.lock().unwrap() =
                Some(GopSpool::create_with_source(&path, SOURCE).unwrap());
        }

        fn request<'a>(
            &'a self,
            resolver: &'a TakeMediaResolver<'a>,
            policy: &'a dyn CaptureHoldPolicy,
            cancel: CancelToken,
        ) -> ExtractionRequest<'a> {
            ExtractionRequest {
                resolver,
                take_ref: TAKE,
                media_generation: GEN,
                policy,
                registry: &self.registry,
                gate: &self.gate,
                temp_root: &self.temp_root,
                cancel,
                decoder: DecoderProgram::default(),
                media_backend: MediaBackend::default(),
                disk_probe: DiskProbeProgram::default(),
            }
        }
    }

    /// Test double: epoch mirrors a registry, `held` is a flag the test flips.
    struct FlagPolicy<'r> {
        registry: &'r CaptureHoldRegistry,
        held: AtomicBool,
    }

    impl CaptureHoldPolicy for FlagPolicy<'_> {
        fn observe(&self) -> HoldObservation {
            HoldObservation {
                epoch: self.registry.hold_epoch(),
                held: self.held.load(Ordering::SeqCst),
            }
        }
    }

    fn flag_policy(registry: &CaptureHoldRegistry) -> FlagPolicy<'_> {
        FlagPolicy {
            registry,
            held: AtomicBool::new(false),
        }
    }

    /// Tone frames, silence frames and their shared RTMP AAC sequence header.
    type ToneSources = (Vec<Vec<u8>>, Vec<Vec<u8>>, Vec<u8>);

    fn tone_sources(dir: &Path, seconds: u32) -> ToneSources {
        // Duration is the only variable encoder input. Release the map lock before encoding
        // so different durations can run in parallel. Cache only bytes, never test paths.
        type SourceSlot = Arc<OnceLock<ToneSources>>;
        static SOURCES: OnceLock<Mutex<HashMap<u32, SourceSlot>>> = OnceLock::new();
        let slot = SOURCES
            .get_or_init(Default::default)
            .lock()
            .unwrap()
            .entry(seconds)
            .or_default()
            .clone();
        slot.get_or_init(|| {
            let (tone, header) = synth_aac(dir, "tone", "0.8*sin(2*PI*440*t)", seconds);
            let (silence, header2) = synth_aac(dir, "silence", "0", seconds);
            assert_eq!(header, header2);
            (tone, silence, header)
        })
        .clone()
    }

    /// Frames for a whole take alternating tone/silence every `frames_per_burst` frames (burst k
    /// is tone for even k), skipping the encoder's leading frames so each burst is steady-state.
    fn burst_frames(
        tone: &[Vec<u8>],
        silence: &[Vec<u8>],
        total: usize,
        frames_per_burst: usize,
    ) -> Vec<Vec<u8>> {
        (0..total)
            .map(|i| {
                let src = if (i / frames_per_burst) % 2 == 0 {
                    tone
                } else {
                    silence
                };
                src[8 + i].clone()
            })
            .collect()
    }

    fn gops_for(layout: Layout, frames: &[Vec<u8>], video_bytes: usize) -> Vec<Gop> {
        frames
            .chunks(layout.frames_per_gop)
            .enumerate()
            .map(|(k, chunk)| layout.build_gop(k as u64, chunk, video_bytes))
            .collect()
    }

    fn read_pcm(path: &Path) -> Vec<i16> {
        let bytes = fs::read(path).unwrap();
        bytes
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect()
    }

    /// First sample index (searching from `from`) of a 64-sample window whose RMS is above
    /// `threshold` (`to_loud`) or below it (`!to_loud`).
    ///
    /// A tone/silence boundary in AAC is not a step: the decoder overlap-adds the tone frame's
    /// aliased second half against the silence frame's first half, so the level fades across one
    /// 1024-source-sample window that ENDS at the true (priming-shifted) boundary. Measuring the
    /// fade END (near-zero for a fade-out, near steady state for a fade-in) therefore locates the
    /// boundary; a mid-fade threshold only measures the window shape.
    fn find_transition(pcm: &[i16], from: usize, to_loud: bool, threshold: f64) -> Option<usize> {
        let win = 64usize;
        let mut i = from;
        while i + win <= pcm.len() {
            let rms = (pcm[i..i + win]
                .iter()
                .map(|s| f64::from(*s) * f64::from(*s))
                .sum::<f64>()
                / win as f64)
                .sqrt();
            if (rms > threshold) == to_loud {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    #[test]
    fn df_parsing_anchors_on_the_percent_column_so_spaces_on_either_side_cannot_shift_it() {
        let out = "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/mapper/my volume 1000 400 600 40% /home\n";
        assert_eq!(parse_df_available_kib(out), Some(600));
        // Device AND mount path with spaces (the old fields[len-3] parser read "600 40%" wrong).
        let spaced = "Filesystem 1024-blocks Used Available Capacity Mounted on\n//nas/My Share 2000 500 1500 25% /run/media/user/My Passport 2 TB\n";
        assert_eq!(parse_df_available_kib(spaced), Some(1500));
        // Locale-flavoured header wording and a trailing blank line still parse (LC_ALL=C is
        // forced on the child, but the parser must not depend on header text at all).
        let locale = "Dateisystem 1K-Blöcke Benutzt Verfügbar Verw% Eingehängt auf\n/dev/sda1 100 10 90 10% /\n\n";
        assert_eq!(parse_df_available_kib(locale), Some(90));
        assert_eq!(parse_df_available_kib("Filesystem\n"), None);
        assert_eq!(parse_df_available_kib(""), None);
        // Refusals: no percent anchor, non-numeric neighbours, available > blocks, two data
        // lines, a "percent" that is not a percentage, a mount name that ends in '%'.
        assert_eq!(parse_df_available_kib("h\n/dev/sda1 100 10 90 /\n"), None);
        assert_eq!(
            parse_df_available_kib("h\n/dev/sda1 100 x 90 10% /\n"),
            None
        );
        assert_eq!(
            parse_df_available_kib("h\n/dev/sda1 100 10 900 10% /\n"),
            None
        );
        assert_eq!(
            parse_df_available_kib("h\n/dev/sda1 100 10 90 10% /\n/dev/sdb1 100 10 90 10% /b\n"),
            None
        );
        assert_eq!(
            parse_df_available_kib("h\n/dev/sda1 100 10 90 300% /\n"),
            None
        );
        assert_eq!(
            parse_df_available_kib("h\n/dev/sda1 100 10 90 10% /odd%\n"),
            Some(90)
        );
        assert_eq!(parse_df_available_kib("h\n100 10 90 10% /\n"), None);
    }

    /// `df` stand-in script: `body` runs under `/bin/sh` with the df argv in `$@`. The stub is
    /// deliberately non-executable, proving the harness never races direct exec against its write.
    #[cfg(unix)]
    fn df_script(dir: &Path, name: &str, body: &str) -> DiskProbeProgram {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        fs::write(&path, format!("{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o111, 0);
        DiskProbeProgram {
            program: PathBuf::from("/bin/sh"),
            prefix_args: vec![path.into_os_string()],
        }
    }

    #[cfg(unix)]
    #[test]
    fn df_probe_is_deadline_bounded_cancellable_output_capped_and_always_reaped() {
        let dir = TestDir::new("df-probe");
        let idle = CancelToken::new();
        // Real df on a real directory: the one production call shape.
        let real = available_disk_bytes(dir.path(), &idle).unwrap();
        assert!(real > 0);
        assert!(matches!(
            available_disk_bytes(Path::new("/definitely/not/a/dir/rf-b3"), &idle),
            Err(ExtractionError::DiskSpaceUnknown(_))
        ));
        // Device + mount with spaces through the whole child path.
        let spaced = df_script(
            dir.path(),
            "df-spaced.sh",
            "printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n//nas/My Share 2000 500 1500 25%% /mnt/My Passport 2 TB\\n'",
        );
        assert_eq!(
            available_disk_bytes_with(&spaced, dir.path(), &idle, DF_DEADLINE).unwrap(),
            1500 * 1024
        );
        // Hang: killed at the deadline, reported unknown (fail closed), child reaped.
        let hang = df_script(dir.path(), "df-hang.sh", "exec sleep 30");
        PROBE_PID.set(None);
        let deadline = Duration::from_millis(200);
        let started = Instant::now();
        let err = available_disk_bytes_with(&hang, dir.path(), &idle, deadline).unwrap_err();
        assert!(
            matches!(&err, ExtractionError::DiskSpaceUnknown(m) if m.contains("did not finish")),
            "{err:?}"
        );
        assert!(
            (deadline..Duration::from_secs(5)).contains(&started.elapsed()),
            "deadline honoured"
        );
        // Observe the exact PID at spawn: the shell can die before its first instruction,
        // and /proc/thread-self/children is not enabled on every Linux kernel.
        let pid = i32::try_from(PROBE_PID.take().expect("df spawned")).unwrap();
        // SAFETY: probe only this child, without blocking or requesting a status buffer.
        let waited = unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
        let error = std::io::Error::last_os_error();
        assert_eq!(waited, -1, "hung df was not already reaped");
        assert_eq!(error.raw_os_error(), Some(libc::ECHILD));
        // Cancellation while the child runs: typed Preflight cancel, child reaped.
        let pidfile2 = dir.path().join("df2.pid");
        let hang2 = df_script(
            dir.path(),
            "df-hang2.sh",
            &format!("echo $$ > \"{}\"\nexec sleep 30", pidfile2.display()),
        );
        let cancel = CancelToken::new();
        let result = thread::scope(|s| {
            let job = {
                let cancel = cancel.clone();
                let (hang2, dir) = (&hang2, dir.path());
                s.spawn(move || {
                    available_disk_bytes_with(hang2, dir, &cancel, Duration::from_secs(30))
                })
            };
            let pid: u32 = wait_for_file(&pidfile2).parse().unwrap();
            cancel.cancel();
            let result = job.join().unwrap();
            assert!(
                !Path::new(&format!("/proc/{pid}")).exists(),
                "cancelled df reaped"
            );
            result
        });
        assert!(
            matches!(
                result,
                Err(ExtractionError::Cancelled {
                    stage: ExtractionStage::Preflight
                })
            ),
            "{result:?}"
        );
        // Oversize output: fully drained (the child never blocks), capped, refused.
        let oversize = df_script(
            dir.path(),
            "df-big.sh",
            "yes 'Filesystem 1024-blocks Used Available Capacity Mounted on' | head -c 200000",
        );
        let err = available_disk_bytes_with(&oversize, dir.path(), &idle, DF_DEADLINE).unwrap_err();
        assert!(
            matches!(&err, ExtractionError::DiskSpaceUnknown(m) if m.contains("exceeded")),
            "{err:?}"
        );
        // Non-zero exit is unknown, never a guessed value.
        let failing = df_script(dir.path(), "df-fail.sh", "echo boom >&2; exit 3");
        assert!(matches!(
            available_disk_bytes_with(&failing, dir.path(), &idle, DF_DEADLINE),
            Err(ExtractionError::DiskSpaceUnknown(m)) if m.contains("boom")
        ));
    }

    #[cfg(unix)]
    #[test]
    fn preflight_failure_releases_gate_and_registry_and_writes_nothing() {
        let layout = LAYOUT_2S;
        let h = Harness::new(
            "preflight-release",
            1,
            layout.logical_ms,
            Duration::from_secs(600),
        );
        h.install_headers(&synthetic_header());
        ingest_all(&h, &[layout.build_gop(0, &fake_frames(94), 64)]);
        let resolver = h.resolver();
        let policy = flag_policy(&h.registry);
        let mut req = h.request(&resolver, &policy, CancelToken::new());
        req.disk_probe = df_script(h.dir.path(), "df-fail.sh", "exit 1");
        let err = extract_take_audio(req).unwrap_err();
        assert!(
            matches!(err, ExtractionError::DiskSpaceUnknown(_)),
            "{err:?}"
        );
        assert_eq!(h.gate.admitted(), 0);
        assert!(h.registry.active.lock().unwrap().is_none());
        assert!(temp_root_is_clean(&h), "no temp directory was created");
    }

    #[test]
    fn disk_estimate_uses_checked_arithmetic_and_bounds_pcm() {
        let est = estimate_disk(60_000, 30, 48_000, 2).unwrap();
        // 60 s at 16 kHz mono s16 = 1.92 MB plus slack.
        assert!(
            est.pcm_bytes >= 1_920_000 && est.pcm_bytes < 2_100_000,
            "{est:?}"
        );
        // 60 s of 48 kHz audio = 2813 frames; the AAC container estimate is bounded per frame.
        assert!(
            est.fmp4_peak_bytes > 2_813 * 768 && est.fmp4_peak_bytes < 8_000_000,
            "{est:?}"
        );
        assert_eq!(
            est.required_bytes,
            est.fmp4_peak_bytes + est.pcm_bytes + DISK_SAFETY_MARGIN_BYTES
        );
        assert!(matches!(
            estimate_disk(u64::MAX, 1, 48_000, 2),
            Err(ExtractionError::Overflow(_))
        ));
    }

    #[test]
    fn insufficient_disk_is_typed_before_any_decode() {
        let dir = TestDir::new("disk");
        let est = DiskEstimate {
            fmp4_peak_bytes: u64::MAX / 4,
            pcm_bytes: u64::MAX / 4,
            margin_bytes: 0,
            required_bytes: u64::MAX / 2,
        };
        match preflight_disk(dir.path(), &est, &CancelToken::new()) {
            Err(ExtractionError::InsufficientDisk { required_bytes, .. }) => {
                assert_eq!(required_bytes, u64::MAX / 2)
            }
            Err(ExtractionError::DiskSpaceUnknown(m)) => panic!("df unavailable: {m}"),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn begin_hold_latches_the_epoch_and_preempts_the_registered_job() {
        let registry = CaptureHoldRegistry::new();
        let token = CancelToken::new();
        assert!(registry.register_active(&token));
        let other = CancelToken::new();
        assert!(!registry.register_active(&other), "capacity one");
        assert_eq!(registry.hold_epoch(), 0);
        registry.begin_hold("test");
        assert_eq!(registry.hold_epoch(), 1);
        assert!(token.is_cancelled(), "admitted job is preempted");
        assert!(!other.is_cancelled());
        registry.clear_active(&token);
        registry.begin_hold("again");
        assert_eq!(registry.hold_epoch(), 2, "epoch never resets");
        assert!(token.is_cancelled(), "latched");
    }

    #[test]
    fn gate_wait_is_cancellation_aware_and_releases_on_drop() {
        static GATE: TranscriptionGate = TranscriptionGate::new(1);
        let idle = CancelToken::new();
        let permit = GATE.acquire(&idle).unwrap();
        assert_eq!(GATE.admitted(), 1);
        let waiting = CancelToken::new();
        let (entered, ready) = std::sync::mpsc::channel();
        let (send, done) = std::sync::mpsc::channel();
        let waiter = {
            let waiting = waiting.clone();
            thread::spawn(move || {
                GATE_WAITED.set(Some(entered));
                let cancelled = matches!(
                    GATE.acquire(&waiting),
                    Err(ExtractionError::Cancelled {
                        stage: ExtractionStage::GateWait
                    })
                );
                let _ = send.send(cancelled);
            })
        };
        ready
            .recv_timeout(Duration::from_secs(5))
            .expect("waiter never completed a blocked gate poll");
        waiting.cancel();
        assert!(
            done.recv_timeout(Duration::from_secs(5))
                .expect("gate did not observe cancellation"),
            "waiter returned Cancelled while blocked"
        );
        waiter.join().unwrap();
        assert_eq!(GATE.admitted(), 1, "cancelled waiter took no slot");
        drop(permit);
        assert_eq!(GATE.admitted(), 0);
        let second = GATE.acquire(&CancelToken::new()).unwrap();
        assert_eq!(GATE.admitted(), 1);
        drop(second);
    }

    #[test]
    fn held_capture_refuses_admission_without_touching_the_gate() {
        let h = Harness::new("held", 1, 2000, Duration::from_secs(60));
        let policy = flag_policy(&h.registry);
        policy.held.store(true, Ordering::SeqCst);
        let resolver = h.resolver();
        let err =
            extract_take_audio(h.request(&resolver, &policy, CancelToken::new())).unwrap_err();
        assert!(matches!(err, ExtractionError::Held), "{err}");
        assert_eq!(h.gate.admitted(), 0);
        assert!(h.registry.active.lock().unwrap().is_none());
    }

    #[test]
    fn hold_that_starts_and_ends_between_observations_is_preempted_not_requeued() {
        // Production policy over a real AppState: assignment_started arm + disarm happens
        // entirely between the admission observation and the publication observation.
        let dir = TestDir::new("appstate-hold");
        let app = crate::AppState::new(dir.path().to_path_buf());
        let before = app.observe();
        assert!(!before.held);
        app.assignment_started.store(true, Ordering::SeqCst);
        app.capture_hold.begin_hold("project_start_recording");
        app.assignment_started.store(false, Ordering::SeqCst);
        let after = app.observe();
        assert!(!after.held, "hold already ended");
        assert_ne!(
            before.epoch, after.epoch,
            "latched epoch proves the hold happened"
        );
        // Delay Loop start is a hold too, including through a poisoned slot.
        *app.delay_session.lock().unwrap() = Some(crate::delay::DelaySession::new(5_000));
        app.capture_hold.begin_hold("delay_session_start");
        assert!(app.observe().held);
        *app.delay_session.lock().unwrap() = None;
        assert!(!app.observe().held);
        // A recording take that is PAUSED still holds: assignment stays armed while paused.
        app.assignment_started.store(true, Ordering::SeqCst);
        app.is_paused.store(true, Ordering::SeqCst);
        assert!(app.observe().held);
    }

    // -----------------------------------------------------------------------------------------
    // Synthetic (no decoder) fixtures and helpers
    // -----------------------------------------------------------------------------------------

    /// RTMP AAC sequence header for AAC-LC, 48 kHz, mono (no encoder needed).
    fn synthetic_header() -> Vec<u8> {
        vec![0xAF, 0x00, 0x11, 0x88]
    }

    fn fake_frames(n: usize) -> Vec<Vec<u8>> {
        (0..n).map(|i| vec![0x21, i as u8, 0x00, 0x5A]).collect()
    }

    /// Executable decoder stand-in. `body` runs under `/bin/sh` with the ffmpeg argv in `$@`.
    #[cfg(unix)]
    fn script(dir: &Path, name: &str, body: &str) -> DecoderProgram {
        let path = dir.join(name);
        crate::transcription::process::script_fixture::write_script(&path, body);
        DecoderProgram { program: path }
    }

    #[cfg(unix)]
    fn wait_for_file(path: &Path) -> String {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(text) = fs::read_to_string(path) {
                if !text.trim().is_empty() {
                    return text.trim().to_string();
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{} never appeared",
                path.display()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn temp_root_is_clean(h: &Harness) -> bool {
        match fs::read_dir(&h.temp_root) {
            Ok(entries) => entries.count() == 0,
            Err(_) => true,
        }
    }

    /// Policy double with its own epoch counter (independent of any registry) so a hold that
    /// began and ended between observations can be simulated without tripping the token.
    #[cfg(unix)]
    struct CounterPolicy {
        epoch: AtomicU64,
    }

    #[cfg(unix)]
    impl CaptureHoldPolicy for CounterPolicy {
        fn observe(&self) -> HoldObservation {
            HoldObservation {
                epoch: self.epoch.load(Ordering::SeqCst),
                held: false,
            }
        }
    }

    fn ingest_all(h: &Harness, gops: &[Gop]) {
        for gop in gops {
            h.ingest(gop);
        }
    }

    // -----------------------------------------------------------------------------------------
    // Pre-decode refusals (synthetic bytes, no decoder involved)
    // -----------------------------------------------------------------------------------------

    #[test]
    fn missing_audio_gop_is_refused_before_any_decode() {
        let layout = LAYOUT_2S;
        let h = Harness::new(
            "missing-audio",
            2,
            layout.logical_ms,
            Duration::from_secs(600),
        );
        h.install_headers(&synthetic_header());
        let frames = fake_frames(94);
        let first = layout.build_gop(0, &frames, 64);
        let mut second = layout.build_gop(1, &frames, 64);
        second.frames.retain(|f| f.is_video);
        ingest_all(&h, &[first, second]);
        let resolver = h.resolver();
        let policy = flag_policy(&h.registry);
        let err =
            extract_take_audio(h.request(&resolver, &policy, CancelToken::new())).unwrap_err();
        assert!(
            matches!(err, ExtractionError::MissingAudio { seq: Seq(2) }),
            "{err}"
        );
        assert!(temp_root_is_clean(&h), "partial fmp4 must be removed");
        assert!(h.registry.active.lock().unwrap().is_none());
        assert_eq!(h.gate.admitted(), 0);
    }

    #[test]
    fn duplicated_or_regressing_audio_timestamps_are_refused_before_any_decode() {
        let layout = LAYOUT_2S;
        let frames = fake_frames(94);
        // Intra-GOP skew: every audio frame stamped at the same instant.
        {
            let h = Harness::new("skew", 1, layout.logical_ms, Duration::from_secs(600));
            h.install_headers(&synthetic_header());
            let mut gop = layout.build_gop(0, &frames, 64);
            for f in gop.frames.iter_mut().filter(|f| !f.is_video) {
                f.timestamp_ms = 0;
            }
            ingest_all(&h, &[gop]);
            let resolver = h.resolver();
            let policy = flag_policy(&h.registry);
            let err =
                extract_take_audio(h.request(&resolver, &policy, CancelToken::new())).unwrap_err();
            match err {
                ExtractionError::AudioSkew {
                    seq: Seq(1),
                    frames: 94,
                    expected_ms: 1984,
                    actual_ms: 0,
                    bound_ms: INTRA_GOP_SKEW_BOUND_MS,
                } => {}
                other => panic!("unexpected {other:?}"),
            }
            assert!(temp_root_is_clean(&h));
        }
        // Intra-GOP regression: one frame inside a GOP stamped earlier than its predecessor.
        {
            let h = Harness::new("regress", 1, layout.logical_ms, Duration::from_secs(600));
            h.install_headers(&synthetic_header());
            let mut gop = layout.build_gop(0, &frames, 64);
            let audio_index: Vec<usize> = gop
                .frames
                .iter()
                .enumerate()
                .filter(|(_, f)| !f.is_video)
                .map(|(i, _)| i)
                .collect();
            gop.frames[audio_index[40]].timestamp_ms = gop.frames[audio_index[39]].timestamp_ms - 1;
            // Keep the frames in stored order so the regression is a raw evidence fact, not an
            // ordering artefact of the fixture.
            ingest_all(&h, &[gop]);
            let resolver = h.resolver();
            let policy = flag_policy(&h.registry);
            let err =
                extract_take_audio(h.request(&resolver, &policy, CancelToken::new())).unwrap_err();
            assert!(
                matches!(
                    err,
                    ExtractionError::AudioTimestampRegression { seq: Seq(1), .. }
                ),
                "{err:?}"
            );
            assert!(temp_root_is_clean(&h));
        }
    }

    /// A raw timestamp discontinuity BETWEEN GOPs is legal (a pause-continued take keeps
    /// ordered GOP ownership while the encoder clock restarts): the stream is muxed and the
    /// discontinuity is reported as evidence. Uses the synthetic decoder stand-in so this stays a
    /// no-ffmpeg test of the streaming stage: the mux must reach the decoder.
    #[cfg(unix)]
    #[test]
    fn cross_gop_raw_discontinuity_is_evidence_not_a_refusal() {
        let layout = LAYOUT_2S;
        let frames = fake_frames(94);
        // Shifts of GOP 2's clock (its first audio frame nominally sits 21 ms after GOP 1's last):
        // backward (-100 ms), repeat of the previous timestamp (-21 ms), forward gap (+700 ms).
        for (label, shift) in [("backward", -100i64), ("repeat", -21), ("gap", 700)] {
            let h = Harness::new(label, 2, layout.logical_ms, Duration::from_secs(600));
            h.install_headers(&synthetic_header());
            let first = layout.build_gop(0, &frames, 64);
            let mut second = layout.build_gop(1, &frames, 64);
            for f in second.frames.iter_mut() {
                f.timestamp_ms = (i64::from(f.timestamp_ms) + shift) as u32;
            }
            second.pts = Duration::from_millis((second.pts.as_millis() as i64 + shift) as u64);
            second.dts = second.pts;
            ingest_all(&h, &[first, second]);
            let reached = h.dir.path().join("reached");
            let decoder = script(
                h.dir.path(),
                "reached.sh",
                &format!("echo reached > \"{}\"\nexit 1", reached.display()),
            );
            let resolver = h.resolver();
            let policy = flag_policy(&h.registry);
            let mut req = h.request(&resolver, &policy, CancelToken::new());
            req.decoder = decoder;
            let err = extract_take_audio(req).unwrap_err();
            assert!(
                matches!(err, ExtractionError::DecodeFailed { .. }),
                "{label}: streaming accepted the take and reached the decoder: {err:?}"
            );
            assert_eq!(wait_for_file(&reached), "reached", "{label}");
            assert!(temp_root_is_clean(&h));
        }
    }

    #[test]
    fn stale_media_generation_input_is_rejected_at_snapshot() {
        let layout = LAYOUT_2S;
        let h = Harness::new(
            "stale-input",
            1,
            layout.logical_ms,
            Duration::from_secs(600),
        );
        h.install_headers(&synthetic_header());
        ingest_all(&h, &[layout.build_gop(0, &fake_frames(94), 64)]);
        let resolver = h.resolver();
        let policy = flag_policy(&h.registry);
        let mut req = h.request(&resolver, &policy, CancelToken::new());
        req.media_generation = GEN + 1;
        let err = extract_take_audio(req).unwrap_err();
        assert!(
            matches!(
                err,
                ExtractionError::TakeMedia(TakeMediaError::StaleMediaRevision {
                    take_id: 20,
                    expected: GEN,
                    supplied: 4
                })
            ),
            "{err:?}"
        );
        assert!(temp_root_is_clean(&h));
    }

    #[test]
    fn a_registered_job_makes_the_next_admission_busy_and_a_precancelled_job_never_admits() {
        let h = Harness::new("busy", 1, 2000, Duration::from_secs(600));
        let resolver = h.resolver();
        let policy = flag_policy(&h.registry);
        let occupant = CancelToken::new();
        assert!(h.registry.register_active(&occupant));
        let err =
            extract_take_audio(h.request(&resolver, &policy, CancelToken::new())).unwrap_err();
        assert!(matches!(err, ExtractionError::Busy), "{err}");
        h.registry.clear_active(&occupant);
        let cancelled = CancelToken::new();
        cancelled.cancel();
        let err = extract_take_audio(h.request(&resolver, &policy, cancelled)).unwrap_err();
        assert!(
            matches!(
                err,
                ExtractionError::Cancelled {
                    stage: ExtractionStage::Admission
                }
            ),
            "{err}"
        );
        assert!(h.registry.active.lock().unwrap().is_none());
    }

    #[test]
    fn temp_artifact_owns_its_file_and_directory_for_its_whole_lifetime() {
        let dir = TestDir::new("artifact");
        let make = |name: &str| -> (PathBuf, PathBuf) {
            let owned_dir = dir.path().join(name);
            let file = owned_dir.join("pcm.s16le");
            fs::create_dir_all(&owned_dir).unwrap();
            fs::write(&file, b"ab").unwrap();
            (file, owned_dir)
        };
        // Drop: file and directory removed.
        let (file, owned_dir) = make("a");
        drop(TempArtifact {
            path: file.clone(),
            owned_dir: owned_dir.clone(),
        });
        assert!(!file.exists());
        assert!(!owned_dir.exists(), "owned directory removed too");
        // Borrowed read: a consumer reads through `path()` while the guard is alive, and the
        // guard still owns both paths afterwards (no transfer, no orphan).
        let (file, owned_dir) = make("b");
        let artifact = TempArtifact {
            path: file.clone(),
            owned_dir: owned_dir.clone(),
        };
        assert_eq!(artifact.path(), file.as_path());
        assert_eq!(fs::read(artifact.path()).unwrap(), b"ab");
        let copy = dir.path().join("consumer-copy.pcm");
        fs::copy(artifact.path(), &copy).unwrap();
        assert!(
            file.exists(),
            "a borrowed read leaves the artifact in place"
        );
        drop(artifact);
        assert!(!file.exists());
        assert!(!owned_dir.exists());
        assert_eq!(
            fs::read(&copy).unwrap(),
            b"ab",
            "the consumer's own output is untouched by the guard"
        );
        // Unwind: a panic while the artifact is alive still cleans it (Drop runs on unwind).
        let (file, owned_dir) = make("c");
        let artifact = TempArtifact {
            path: file.clone(),
            owned_dir: owned_dir.clone(),
        };
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _keep = artifact;
            panic!("unwind with artifact alive");
        }));
        assert!(outcome.is_err());
        assert!(!file.exists());
        assert!(!owned_dir.exists());
    }

    // -----------------------------------------------------------------------------------------
    // Cancellation, reaping, lock freedom, preemption (sleeping decoder stand-in)
    // -----------------------------------------------------------------------------------------

    /// Runs the extraction on a scoped thread against a decoder that records its pid and then
    /// `exec`s `sleep`, so the recorded pid IS the process the reaper must kill. `during` runs
    /// while the decoder is alive; its return value decides how the job is ended.
    #[cfg(unix)]
    fn with_sleeping_decoder(
        label: &str,
        during: impl FnOnce(&Harness, &CancelToken),
    ) -> (Result<(), ExtractionError>, bool, bool) {
        let layout = LAYOUT_2S;
        let h = Harness::new(label, 2, layout.logical_ms, Duration::from_secs(600));
        h.install_headers(&synthetic_header());
        let frames = fake_frames(94);
        ingest_all(
            &h,
            &[
                layout.build_gop(0, &frames, 64),
                layout.build_gop(1, &frames, 64),
            ],
        );
        let pidfile = h.dir.path().join("decoder.pid");
        let decoder = script(
            h.dir.path(),
            "sleeping-decoder.sh",
            &format!("echo $$ > \"{}\"\nexec sleep 30", pidfile.display()),
        );
        let resolver = h.resolver();
        let policy = flag_policy(&h.registry);
        let cancel = CancelToken::new();
        let (result, reaped) = thread::scope(|s| {
            let job = {
                let cancel = cancel.clone();
                let decoder = decoder.clone();
                let (h, resolver, policy) = (&h, &resolver, &policy);
                s.spawn(move || {
                    let mut req = h.request(resolver, policy, cancel);
                    req.decoder = decoder;
                    extract_take_audio(req).map(|_| ())
                })
            };
            let pid: u32 = wait_for_file(&pidfile).parse().unwrap();
            let proc_dir = PathBuf::from(format!("/proc/{pid}"));
            assert!(proc_dir.exists(), "decoder is running");
            during(&h, &cancel);
            let result = job.join().unwrap();
            // A zombie still has a /proc entry; the reaper waits, so after join it is gone.
            let reaped = !proc_dir.exists();
            (result, reaped)
        });
        let clean = temp_root_is_clean(&h);
        (result, reaped, clean)
    }

    #[cfg(unix)]
    #[test]
    fn cancellation_during_decode_kills_and_reaps_the_child_and_removes_partial_artifacts() {
        let (result, reaped, clean) = with_sleeping_decoder("cancel-decode", |_h, cancel| {
            thread::sleep(Duration::from_millis(100));
            cancel.cancel();
        });
        assert!(
            matches!(
                result,
                Err(ExtractionError::Cancelled {
                    stage: ExtractionStage::Decode
                })
            ),
            "{result:?}"
        );
        assert!(
            reaped,
            "decoder process must be gone (killed + waited), not orphaned"
        );
        assert!(clean, "temp dir with fmp4 + partial pcm must be removed");
    }

    #[cfg(unix)]
    #[test]
    fn no_project_ring_or_spool_lock_is_held_while_the_decoder_runs() {
        let (result, reaped, clean) = with_sleeping_decoder("lock-free", |h, cancel| {
            // Every owner lock is free while the decoder runs: writers succeed immediately.
            assert!(
                h.project.try_write().is_ok(),
                "project lock free during decode"
            );
            assert!(
                h.active.try_lock().is_ok(),
                "active spool lock free during decode"
            );
            assert!(
                h.archived.try_lock().is_ok(),
                "archived spools lock free during decode"
            );
            let (_, generation) = h.ring.clear_and_reseed(0);
            assert!(generation >= 1, "ring write lock free during decode");
            // Ingest keeps flowing: a new row is accepted while the job is alive.
            let pushed = h
                .ring
                .push_next(LAYOUT_2S.build_gop(5, &fake_frames(94), 64));
            assert!(pushed.seq > 2);
            cancel.cancel();
        });
        assert!(
            matches!(result, Err(ExtractionError::Cancelled { .. })),
            "{result:?}"
        );
        assert!(reaped);
        assert!(clean);
    }

    #[cfg(unix)]
    #[test]
    fn capture_hold_during_decode_preempts_the_job_and_nothing_is_requeued() {
        let (result, reaped, clean) = with_sleeping_decoder("hold-preempt", |h, _cancel| {
            // The authoritative capture-start site trips the admitted token.
            h.registry.begin_hold("project_start_recording");
        });
        assert!(
            matches!(
                result,
                Err(ExtractionError::Cancelled {
                    stage: ExtractionStage::Decode
                })
            ),
            "{result:?}"
        );
        assert!(reaped);
        assert!(clean);
    }

    #[cfg(unix)]
    #[test]
    fn preempted_job_leaves_registry_and_gate_idle() {
        let h = Harness::new("no-requeue", 2, 2000, Duration::from_secs(600));
        h.install_headers(&synthetic_header());
        let frames = fake_frames(94);
        ingest_all(
            &h,
            &[
                LAYOUT_2S.build_gop(0, &frames, 64),
                LAYOUT_2S.build_gop(1, &frames, 64),
            ],
        );
        let decoder = script(h.dir.path(), "never.sh", "exec sleep 30");
        let resolver = h.resolver();
        let policy = flag_policy(&h.registry);
        let cancel = CancelToken::new();
        thread::scope(|s| {
            let job = {
                let cancel = cancel.clone();
                let (h, resolver, policy, decoder) = (&h, &resolver, &policy, decoder.clone());
                s.spawn(move || {
                    let mut req = h.request(resolver, policy, cancel);
                    req.decoder = decoder;
                    extract_take_audio(req).map(|_| ())
                })
            };
            // Wait until the job is registered, then hold.
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while h.registry.active.lock().unwrap().is_none() {
                assert!(std::time::Instant::now() < deadline);
                thread::sleep(Duration::from_millis(10));
            }
            h.registry.begin_hold("delay_session_start");
            assert!(job.join().unwrap().is_err());
        });
        assert!(
            h.registry.active.lock().unwrap().is_none(),
            "no job stays registered"
        );
        assert_eq!(h.gate.admitted(), 0, "no job is requeued or waiting");
        assert_eq!(h.registry.hold_epoch(), 1);
        assert!(temp_root_is_clean(&h));
    }

    // -----------------------------------------------------------------------------------------
    // Real decoder fixtures (serial, synthetic media).
    // -----------------------------------------------------------------------------------------

    struct Run {
        sample_count: u64,
        predicted: u64,
        sha: String,
        pcm: Vec<i16>,
        evidence: Vec<GopAudioEvidence>,
        /// Normalized PCM sample at which each GOP span begins (priming folded into span 0).
        span_starts: Vec<u64>,
        /// `pcm_to_take_ms` at each span start (whole-ms floor of the span start).
        take_ms_at_span_start: Vec<u64>,
        sources: Vec<String>,
        timing: PcmTimingMap,
        artifact_evidence: TranscriptArtifactEvidence,
        raw_status: crate::timeaxis::RawMappingStatus,
    }

    fn run_layout(
        label: &str,
        layout: Layout,
        frames: &[Vec<u8>],
        header: &[u8],
        video_bytes: usize,
        use_spool: bool,
        ring_window: Duration,
    ) -> Run {
        assert_eq!(frames.len() % layout.frames_per_gop, 0, "whole GOPs only");
        run_gops(
            label,
            layout,
            gops_for(layout, frames, video_bytes),
            header,
            use_spool,
            ring_window,
        )
    }

    fn run_gops(
        label: &str,
        layout: Layout,
        gops: Vec<Gop>,
        header: &[u8],
        use_spool: bool,
        ring_window: Duration,
    ) -> Run {
        let gop_count = gops.len() as u64;
        let h = Harness::new(label, gop_count, layout.logical_ms, ring_window);
        h.install_headers(header);
        if use_spool {
            h.with_spool();
        }
        ingest_all(&h, &gops);
        let resolver = h.resolver();
        let policy = flag_policy(&h.registry);
        let out = extract_take_audio(h.request(&resolver, &policy, CancelToken::new()))
            .unwrap_or_else(|e| panic!("{label}: {e}"));
        let snapshot = resolver.resolve(&TAKE, GEN).unwrap();
        assert!(out.timing.matches(&snapshot.time_map));
        assert_eq!(out.media_revision, snapshot.revision);
        assert_eq!(out.revision.sample_rate_hz, 16_000);
        assert_eq!(out.revision.channels, 1);
        assert_eq!(out.revision.sample_format, "s16le");
        assert_eq!(out.revision.pcm_sha256.len(), 64);
        let pcm = read_pcm(out.pcm.path());
        assert_eq!(pcm.len() as u64, out.revision.sample_count);
        assert_eq!(
            format!("{:x}", Sha256::digest(fs::read(out.pcm.path()).unwrap())),
            out.revision.pcm_sha256,
            "stream-computed digest equals the digest of the file on disk"
        );
        // The qualification travels ON the map, not beside it, and says approximate navigation.
        let qualification = out.timing.qualification().clone();
        assert_eq!(
            qualification.kind,
            TimingQualificationKind::ApproximateNavigation
        );
        assert!(qualification.authorizes_navigation());
        assert!(
            !out.timing.authorizes_precision_edits(),
            "B3 evidence never authorizes precision edits"
        );
        let basis = qualification.basis.as_ref().expect("approximate basis");
        assert_eq!(basis.assumed_priming_source_samples, 1024);
        assert_eq!(basis.assumed_priming_normalized_samples, 341);
        assert_eq!(basis.measured_configuration_source_rate_hz, SOURCE_RATE);
        assert_eq!(basis.measured_configuration_encoder, "ffmpeg-aac");
        // Citations, plural, each tied to a named encoder: examples, never a maximum.
        assert_eq!(basis.cited_delay_examples.len(), 2);
        assert_eq!(basis.cited_delay_examples[0].delay_source_samples, 2048);
        assert_eq!(basis.cited_delay_examples[0].shift_normalized_samples, 341);
        assert_eq!(basis.cited_delay_examples[1].delay_source_samples, 2112);
        assert_eq!(basis.cited_delay_examples[1].shift_normalized_samples, 362);
        let priming = basis.assumed_priming_normalized_samples;
        let mut span_starts = Vec::new();
        let mut take_ms_at_span_start = Vec::new();
        for (index, gop) in out.gop_evidence.iter().enumerate() {
            let start = if index == 0 {
                0
            } else {
                to_normalized(gop.source_sample_start, SOURCE_RATE).unwrap() + priming
            };
            span_starts.push(start);
            let at = PcmMs(start.div_ceil(16));
            take_ms_at_span_start.push(out.timing.pcm_to_take_ms(at).unwrap().0);
        }
        let sources = snapshot
            .gop_sources
            .iter()
            .map(|g| format!("{:?}", g.source))
            .collect();
        let artifact_evidence = out.artifact_evidence();
        assert_eq!(
            artifact_evidence.media_revision(),
            &out.media_revision,
            "the supported artifact seam uses the map's exact media revision"
        );
        assert_eq!(
            artifact_evidence.timing_table_digest(),
            out.timing_table_digest,
            "the supported artifact seam uses the map's exact timing digest"
        );
        assert_eq!(
            fs::read_dir(&h.temp_root).unwrap().count(),
            1,
            "exactly the artifact's owned directory remains while it is alive"
        );
        drop(out.pcm);
        assert!(
            temp_root_is_clean(&h),
            "dropping the artifact leaves nothing"
        );
        Run {
            sample_count: out.revision.sample_count,
            predicted: out.predicted_sample_count,
            sha: out.revision.pcm_sha256.clone(),
            pcm,
            evidence: out.gop_evidence.clone(),
            span_starts,
            take_ms_at_span_start,
            sources,
            timing: out.timing,
            artifact_evidence,
            raw_status: snapshot.time_map.raw_mapping_status(),
        }
    }

    /// Shift one GOP's raw clock (every frame timestamp plus the GOP's own pts/dts) by `shift_ms`
    /// without touching its stored logical duration: the shape of a pause-continued boundary.
    fn shift_gop_clock(gop: &mut Gop, shift_ms: i64) {
        for f in gop.frames.iter_mut() {
            f.timestamp_ms = u32::try_from(i64::from(f.timestamp_ms) + shift_ms).unwrap();
        }
        gop.pts =
            Duration::from_millis(u64::try_from(gop.pts.as_millis() as i64 + shift_ms).unwrap());
        gop.dts = gop.pts;
    }

    // The same AAC frames arranged contiguously and with a legal raw discontinuity between
    // GOPs (backward jump, repeated timestamp, forward gap) decode to byte-identical PCM with an
    // identical PcmMs -> TakeMs map; only the raw-time status and the per-GOP evidence differ.
    #[test]
    fn pause_boundary_raw_discontinuity_yields_the_same_pcm_and_timing_map_as_contiguous() {
        if !require_ffmpeg() {
            return;
        }
        use crate::timeaxis::RawMappingStatus;
        let dir = TestDir::new("fixture-pause-boundary");
        let (tone, silence, header) = tone_sources(dir.path(), 10);
        let frames = burst_frames(&tone, &silence, 376, 94);
        let contiguous = run_gops(
            "pause-contiguous",
            LAYOUT_2S,
            gops_for(LAYOUT_2S, &frames, 64),
            &header,
            false,
            Duration::from_secs(600),
        );
        assert_eq!(contiguous.raw_status, RawMappingStatus::Valid);
        assert!(contiguous
            .evidence
            .iter()
            .skip(1)
            .all(|g| g.raw_discontinuity_ms == Some(0)));
        // GOPs 3-4 restart their raw clock at GOP 3: backward by 3 s (a resume that re-based the
        // encoder clock; stream_start falls below the previous GOP's), a repeat of the previous
        // last timestamp (zero delta, treated as a raw overlap), or a 5 s forward gap.
        for (label, shift, expected_status) in [
            ("backward", -3000i64, RawMappingStatus::NonMonotonic),
            ("repeat", -21, RawMappingStatus::Overlapping),
            ("gap", 5000, RawMappingStatus::Valid),
        ] {
            let mut gops = gops_for(LAYOUT_2S, &frames, 64);
            for gop in gops.iter_mut().skip(2) {
                shift_gop_clock(gop, shift);
            }
            let shifted = run_gops(
                &format!("pause-{label}"),
                LAYOUT_2S,
                gops,
                &header,
                false,
                Duration::from_secs(600),
            );
            eprintln!(
                "B3 evidence: {label} shift {shift:+} ms -> raw status {:?}, discontinuity {:?}",
                shifted.raw_status,
                shifted
                    .evidence
                    .iter()
                    .map(|g| g.raw_discontinuity_ms)
                    .collect::<Vec<_>>()
            );
            assert_eq!(shifted.raw_status, expected_status, "{label}");
            assert_eq!(shifted.sha, contiguous.sha, "{label}: PCM bytes differ");
            assert_eq!(shifted.sample_count, contiguous.sample_count, "{label}");
            assert_eq!(
                shifted.timing, contiguous.timing,
                "{label}: PcmMs -> TakeMs map differs"
            );
            assert_eq!(shifted.span_starts, contiguous.span_starts, "{label}");
            assert_eq!(
                shifted.take_ms_at_span_start, contiguous.take_ms_at_span_start,
                "{label}"
            );
            for (a, b) in shifted.evidence.iter().zip(&contiguous.evidence) {
                assert_eq!(a.seq, b.seq);
                assert_eq!(a.aac_frames, b.aac_frames, "{label}");
                assert_eq!(a.source_sample_start, b.source_sample_start, "{label}");
                assert_eq!(a.residual_ms, b.residual_ms, "{label}");
            }
            assert_eq!(
                shifted.evidence[2].raw_discontinuity_ms,
                Some(shift),
                "{label}"
            );
            assert_eq!(shifted.evidence[3].raw_discontinuity_ms, Some(0), "{label}");
        }
    }

    // (R2) Only the qualified AAC configuration is muxed. Everything else is a typed refusal
    // before any temp write; qualified mono and stereo 48 kHz AAC-LC pass.
    #[test]
    fn unqualified_aac_configurations_are_refused_before_any_temp_write() {
        fn asc(aot: u8, rate_index: u8, channels: u8) -> Vec<u8> {
            let b0 = (aot << 3) | (rate_index >> 1);
            let b1 = ((rate_index & 1) << 7) | (channels << 3);
            vec![0xAF, 0x00, b0, b1]
        }
        let ok_stereo = parse_aac_config(&asc(2, 3, 2)).unwrap();
        assert_eq!((ok_stereo.sample_rate, ok_stereo.channels), (48_000, 2));
        let qualified = qualify_aac_config(&ok_stereo).unwrap();
        assert_eq!(
            qualified.kind,
            TimingQualificationKind::ApproximateNavigation,
            "a profile and rate gate yields approximate navigation, never a measured coordinate"
        );
        assert!(!qualified.authorizes_precision_edits());
        // The qualification the gate mints is self-consistent by the same rules the artifact
        // validator applies, so nothing can be persisted that the map itself would reject.
        qualified.check_shape(NORMALIZED_SAMPLE_RATE_HZ).unwrap();
        let basis = qualified.basis.as_ref().expect("approximate basis");
        assert_eq!(basis.assumed_priming_source_samples, 1024);
        assert_eq!(basis.assumed_priming_normalized_samples, 341);
        assert_eq!(basis.measured_configuration_encoder, "ffmpeg-aac");
        assert_eq!(
            basis
                .cited_delay_examples
                .iter()
                .map(|example| (example.encoder.as_str(), example.delay_source_samples))
                .collect::<Vec<_>>(),
            vec![("libfdk_aac", 2048), ("common-hardware", 2112)],
            "cited examples stay named and plural so no single number reads as a bound"
        );
        assert!(qualify_aac_config(&parse_aac_config(&asc(2, 3, 1)).unwrap()).is_ok());
        let cases: [(&str, Vec<u8>); 7] = [
            ("HE-AAC (aot 5)", asc(5, 3, 2)),
            ("HE-AACv2 (aot 29)", asc(29, 3, 2)),
            ("44.1 kHz", asc(2, 4, 2)),
            ("channel config 0", asc(2, 3, 0)),
            ("5.1 (config 6)", asc(2, 3, 6)),
            ("960-sample frames", {
                let mut a = asc(2, 3, 2);
                a[3] |= 0x04;
                a
            }),
            ("ASC with extension bytes", {
                let mut a = asc(2, 3, 2);
                a.extend_from_slice(&[0x56, 0xE5, 0x00]);
                a
            }),
        ];
        for (label, header) in &cases {
            let parsed = parse_aac_config(header).unwrap();
            let err = qualify_aac_config(&parsed).unwrap_err();
            assert!(
                matches!(err, ExtractionError::UnqualifiedAudioConfig { .. }),
                "{label}: {err:?}"
            );
            eprintln!("B3 evidence: {label} -> {err}");
        }
        // End to end: the refusal happens before the temp root, the gate, or the decoder is touched.
        let layout = LAYOUT_2S;
        let h = Harness::new(
            "unqualified-44k",
            1,
            layout.logical_ms,
            Duration::from_secs(600),
        );
        h.install_headers(&asc(2, 4, 2));
        ingest_all(&h, &[layout.build_gop(0, &fake_frames(94), 64)]);
        let resolver = h.resolver();
        let policy = flag_policy(&h.registry);
        let req = h.request(&resolver, &policy, CancelToken::new());
        #[cfg(unix)]
        let reached = h.dir.path().join("reached");
        #[cfg(unix)]
        let req = ExtractionRequest {
            decoder: script(
                h.dir.path(),
                "reached.sh",
                &format!("echo reached > \"{}\"\nexit 1", reached.display()),
            ),
            ..req
        };
        let err = extract_take_audio(req).unwrap_err();
        assert!(
            matches!(
                err,
                ExtractionError::UnqualifiedAudioConfig {
                    audio_object_type: 2,
                    sample_rate_hz: 44_100,
                    channels: 2,
                    ..
                }
            ),
            "{err:?}"
        );
        #[cfg(unix)]
        assert!(!reached.exists(), "decoder must never start");
        assert!(!h.temp_root.exists(), "temp root is not even created");
        assert!(h.registry.active.lock().unwrap().is_none());
        assert_eq!(h.gate.admitted(), 0);
    }

    /// Policy double for the snapshot-stage tests: counts observations and runs a hook on the
    /// k-th one (the resolver polls the extraction checkpoint before every spool record).
    struct ObservingPolicy<'r> {
        registry: &'r CaptureHoldRegistry,
        observations: AtomicU64,
        trip_at: u64,
        on_trip: Box<dyn Fn() + Sync + 'r>,
    }

    impl CaptureHoldPolicy for ObservingPolicy<'_> {
        fn observe(&self) -> HoldObservation {
            let n = self.observations.fetch_add(1, Ordering::SeqCst) + 1;
            if n == self.trip_at {
                (self.on_trip)();
            }
            HoldObservation {
                epoch: self.registry.hold_epoch(),
                held: false,
            }
        }
    }

    /// Spool-served take of `gop_count` GOPs (ring window evicts everything) whose decoder records
    /// whether it was ever started. Returns the harness and the decoder's marker path.
    fn spool_backed_take(label: &str, gop_count: u64) -> (Harness, PathBuf) {
        let layout = LAYOUT_2S;
        let h = Harness::new(
            label,
            gop_count,
            layout.logical_ms,
            Duration::from_millis(1),
        );
        h.install_headers(&synthetic_header());
        h.with_spool();
        let frames = fake_frames(94);
        let gops: Vec<Gop> = (0..gop_count)
            .map(|k| layout.build_gop(k, &frames, 64))
            .collect();
        ingest_all(&h, &gops);
        let reached = h.dir.path().join("reached");
        fs::write(
            h.dir.path().join("reached.sh"),
            format!(
                "#!/bin/sh\necho reached > \"{}\"\nexit 1\n",
                reached.display()
            ),
        )
        .unwrap();
        (h, reached)
    }

    // (R3) Cancellation that trips while the resolver is scanning spool records (after k < N
    // records) aborts the SNAPSHOT stage itself: typed Cancelled { Snapshot }, no decoder, no
    // temp write, gate and registry released.
    #[test]
    fn cancel_during_spool_header_scan_aborts_the_snapshot_stage_before_any_decode() {
        let (h, reached) = spool_backed_take("snapshot-cancel", 12);
        let resolver = h.resolver();
        // Observation 1 = admission, 2 = after registration, 3 = the pre-scan poll, then one
        // poll before each record: trip on the 6th observation (after 3 of 12 records).
        let cancel = CancelToken::new();
        let policy = ObservingPolicy {
            registry: &h.registry,
            observations: AtomicU64::new(0),
            trip_at: 6,
            on_trip: Box::new({
                let cancel = cancel.clone();
                move || cancel.cancel()
            }),
        };
        let mut req = h.request(&resolver, &policy, cancel.clone());
        req.decoder = DecoderProgram {
            program: h.dir.path().join("reached.sh"),
        };
        let err = extract_take_audio(req).unwrap_err();
        assert!(
            matches!(
                err,
                ExtractionError::Cancelled {
                    stage: ExtractionStage::Snapshot
                }
            ),
            "{err:?}"
        );
        let polls = policy.observations.load(Ordering::SeqCst);
        eprintln!("B3 evidence: snapshot cancelled after {polls} observations of 12 records");
        assert!(polls < 3 + 12, "scan stopped early, not after all records");
        assert!(!reached.exists());
        assert!(!h.temp_root.exists());
        assert!(h.registry.active.lock().unwrap().is_none());
        assert_eq!(h.gate.admitted(), 0);
        // The spool read gate and the reader handle were released: a fresh resolve succeeds.
        assert!(resolver.resolve(&TAKE, GEN).is_ok());
    }

    // (R3) A capture hold that begins AND ends while the resolver scans spool records (epoch
    // bump, token tripped by begin_hold) surfaces as a typed Preempted at the snapshot stage.
    #[test]
    fn latched_capture_start_and_stop_during_spool_scan_preempts_the_snapshot() {
        let (h, reached) = spool_backed_take("snapshot-preempt", 12);
        let resolver = h.resolver();
        let policy = ObservingPolicy {
            registry: &h.registry,
            observations: AtomicU64::new(0),
            trip_at: 7,
            on_trip: Box::new(|| {
                h.registry.begin_hold("project_start_recording");
                // The hold ends immediately: only the latched epoch remembers it.
            }),
        };
        let admitted = h.registry.hold_epoch();
        let mut req = h.request(&resolver, &policy, CancelToken::new());
        req.decoder = DecoderProgram {
            program: h.dir.path().join("reached.sh"),
        };
        let err = extract_take_audio(req).unwrap_err();
        match err {
            ExtractionError::Preempted {
                admitted: a,
                observed,
            } => {
                assert_eq!(a, admitted);
                assert_eq!(observed, admitted + 1);
            }
            other => panic!("{other:?}"),
        }
        assert!(policy.observations.load(Ordering::SeqCst) < 3 + 12);
        assert!(!reached.exists());
        assert!(!h.temp_root.exists());
        assert!(h.registry.active.lock().unwrap().is_none());
        assert_eq!(h.gate.admitted(), 0);
        assert!(resolver.resolve(&TAKE, GEN).is_ok());
    }

    #[test]
    fn ring_extraction_matches_frame_evidence_and_every_measured_boundary_is_within_one_frame() {
        if !require_ffmpeg() {
            return;
        }
        let dir = TestDir::new("fixture-ring");
        let (tone, silence, header) = tone_sources(dir.path(), 10);
        let frames = burst_frames(&tone, &silence, 376, 94);
        let run = run_layout(
            "ring-2s",
            LAYOUT_2S,
            &frames,
            &header,
            64,
            false,
            Duration::from_secs(600),
        );
        // Output count: frame-derived prediction (376 x 1024 x 16000 / 48000, floored).
        assert_eq!(run.predicted, 128_341);
        let delta = run.sample_count as i64 - run.predicted as i64;
        eprintln!(
            "B3 evidence: decoded {} samples, predicted {}, delta {delta}",
            run.sample_count, run.predicted
        );
        assert!(delta.unsigned_abs() <= OUTPUT_COUNT_TOLERANCE_SAMPLES);
        // Per-GOP residuals versus the stored logical span.
        for (index, gop) in run.evidence.iter().enumerate() {
            eprintln!(
                "B3 evidence: GOP {:?} frames {} residual {:+} ms span_start {} take_ms {}",
                gop.seq,
                gop.aac_frames,
                gop.residual_ms,
                run.span_starts[index],
                run.take_ms_at_span_start[index]
            );
            assert_eq!(gop.aac_frames, 94);
            assert!(gop.residual_ms.unsigned_abs() <= PER_GOP_RESIDUAL_BOUND_MS);
            assert_eq!(run.take_ms_at_span_start[index], index as u64 * 2000);
            if index > 0 && run.span_starts[index] % 16 != 0 {
                // One millisecond earlier lies in the previous span: the map's boundary sits
                // exactly at the predicted sample, not merely near it.
                let before = PcmMs(run.span_starts[index] / 16);
                assert!(run.timing.pcm_to_take_ms(before).unwrap().0 < index as u64 * 2000);
            }
        }
        assert_eq!(
            run.evidence[0].residual_ms, 26,
            "5 ms audio excess + 21 ms priming"
        );
        assert!(run.evidence[1..3].iter().all(|g| g.residual_ms == 5));
        // The last span absorbs the priming shift (-21 ms) and the decoder's count delta.
        assert!(
            (-40..=10).contains(&run.evidence[3].residual_ms),
            "{}",
            run.evidence[3].residual_ms
        );
        // Measured splice windows at every GOP boundary versus the predicted span starts. A splice
        // between independently encoded AAC frames decodes as ONE overlap-add window of 1024 source
        // samples (341 normalized) that ENDS at the boundary: a tone-to-silence splice fades out
        // and reaches silence AT the boundary; a silence-to-tone splice begins rising 341 samples
        // BEFORE the boundary. The quiet edge of that window (RMS crossing 3% of the 0.8 tone's
        // steady RMS of about 18500) is the measurable anchor on both sides.
        let mut worst = 0i64;
        for k in 1..4usize {
            let expected = run.span_starts[k] as usize;
            let to_loud = k % 2 == 0;
            let search_from = expected.saturating_sub(700);
            let quiet_edge =
                find_transition(&run.pcm, search_from, to_loud, 600.0).expect("transition present");
            let anchor = if to_loud { expected - 341 } else { expected };
            let deviation = quiet_edge as i64 - anchor as i64;
            let mid = find_transition(&run.pcm, search_from, to_loud, 4_000.0).unwrap() as i64
                - expected as i64;
            eprintln!(
                "B3 evidence: boundary {k} predicted {expected} {} quiet edge {quiet_edge} (anchor {anchor}) deviation {deviation:+} samples; mid-fade crossing at {mid:+}",
                if to_loud { "fade-in" } else { "fade-out" }
            );
            worst = worst.max(deviation.abs());
            assert!(
                deviation.unsigned_abs() <= 128,
                "boundary {k} splice window edge off by {deviation} samples"
            );
            assert!(
                (-341..=0).contains(&mid),
                "mid-fade crossing lies inside the one-window splice before the boundary"
            );
        }
        // The stream begins mid-tone (steady-state frames), so the first 341 samples are frame 0's
        // half-window against nothing: present, not silent. Report, do not assert, its level.
        let head_rms = (run.pcm[..341]
            .iter()
            .map(|s| f64::from(*s) * f64::from(*s))
            .sum::<f64>()
            / 341.0)
            .sqrt();
        eprintln!(
            "B3 evidence: worst fade-end deviation {worst} samples; RMS of the first 341 (priming) samples {head_rms:.0}"
        );
    }

    #[test]
    fn same_audio_split_into_different_gop_arrangements_yields_identical_pcm_and_bounded_residuals()
    {
        if !require_ffmpeg() {
            return;
        }
        let dir = TestDir::new("fixture-layouts");
        let (tone, silence, header) = tone_sources(dir.path(), 10);
        let frames_376 = burst_frames(&tone, &silence, 376, 94);
        let one = run_layout(
            "split-1s",
            LAYOUT_1S,
            &frames_376,
            &header,
            64,
            false,
            Duration::from_secs(600),
        );
        let two = run_layout(
            "split-2s",
            LAYOUT_2S,
            &frames_376,
            &header,
            64,
            false,
            Duration::from_secs(600),
        );
        assert_eq!(
            one.sha, two.sha,
            "grouping must not change the decoded stream"
        );
        assert_eq!(one.sample_count, two.sample_count);
        assert_eq!(one.evidence.len(), 8);
        assert_eq!(two.evidence.len(), 4);
        // Shared boundaries land on the same normalized sample in both arrangements.
        for k in 0..4 {
            assert_eq!(one.span_starts[2 * k], two.span_starts[k]);
            assert_eq!(
                one.take_ms_at_span_start[2 * k],
                two.take_ms_at_span_start[k]
            );
        }
        let frames_282 = burst_frames(&tone, &silence, 282, 94);
        let fine = run_layout(
            "split-1s-282",
            LAYOUT_1S,
            &frames_282,
            &header,
            64,
            false,
            Duration::from_secs(600),
        );
        let coarse = run_layout(
            "split-3s",
            LAYOUT_3S,
            &frames_282,
            &header,
            64,
            false,
            Duration::from_secs(600),
        );
        assert_eq!(fine.sha, coarse.sha);
        assert_eq!(coarse.evidence.len(), 2);
        assert_eq!(fine.span_starts[3], coarse.span_starts[1]);
        for run in [&one, &two, &fine, &coarse] {
            for gop in &run.evidence {
                eprintln!(
                    "B3 evidence: {} frames/GOP residual {:+} ms",
                    gop.aac_frames, gop.residual_ms
                );
                assert!(gop.residual_ms.unsigned_abs() <= PER_GOP_RESIDUAL_BOUND_MS);
            }
        }
        // The rounding carry never accumulates: the last GOP's source end scales to the
        // whole-stream prediction, and both arrangements predicted the same count.
        let total = to_normalized(376 * 1024, SOURCE_RATE).unwrap();
        let last = &two.evidence[3];
        assert_eq!(
            to_normalized(last.source_sample_start + 94 * 1024, SOURCE_RATE).unwrap(),
            total
        );
        assert_eq!(one.predicted, two.predicted);
        assert_eq!(one.predicted, total);
    }

    #[test]
    fn spool_streaming_skips_video_payloads_and_decodes_identically_to_the_ring() {
        if !require_ffmpeg() {
            return;
        }
        let dir = TestDir::new("fixture-spool");
        let (tone, silence, header) = tone_sources(dir.path(), 8);
        let frames = burst_frames(&tone, &silence, 188, 94);
        let ring = run_layout(
            "spool-ring",
            LAYOUT_2S,
            &frames,
            &header,
            64,
            false,
            Duration::from_secs(600),
        );
        // 1 MiB per video frame x 5 frames x 2 GOPs = 10 MiB of video the audio reader must skip;
        // the ring window evicts everything so rows are served from the spool.
        let spool = run_layout(
            "spool-disk",
            LAYOUT_2S,
            &frames,
            &header,
            1 << 20,
            true,
            Duration::from_millis(1),
        );
        assert!(
            spool.sources.iter().any(|s| s.contains("ActiveSpool")),
            "{:?}",
            spool.sources
        );
        assert_eq!(
            ring.sha, spool.sha,
            "audio bytes are identical whichever tier serves them"
        );
        assert_eq!(ring.sample_count, spool.sample_count);
        assert_eq!(ring.evidence, spool.evidence);
    }

    // Do not start FFmpeg until the test has changed the publication evidence. The
    // wrapper also times out so unwinding a scoped test cannot strand the decoder.
    #[cfg(unix)]
    fn gated_ffmpeg(dir: &Path) -> DecoderProgram {
        script(
            dir,
            "gated-ffmpeg.sh",
            r#"set -eu
dir=${0%/*}
printf ready > "$dir/started"
tries=500
while [ ! -s "$dir/release" ]; do
    [ "$tries" -gt 0 ] || exit 1
    tries=$((tries - 1))
    sleep 0.02
done
exec ffmpeg "$@""#,
        )
    }

    #[cfg(unix)]
    #[test]
    fn hold_epoch_change_between_observations_is_preempted_at_publication() {
        if !require_ffmpeg() {
            return;
        }
        let dir = TestDir::new("fixture-preempt");
        let (tone, silence, header) = tone_sources(dir.path(), 6);
        let frames = burst_frames(&tone, &silence, 94, 94);
        let h = Harness::new("preempt-publish", 1, 2000, Duration::from_secs(600));
        h.install_headers(&header);
        ingest_all(&h, &gops_for(LAYOUT_2S, &frames, 64));
        let decoder = gated_ffmpeg(h.dir.path());
        let policy = CounterPolicy {
            epoch: AtomicU64::new(7),
        };
        let resolver = h.resolver();
        let result = thread::scope(|s| {
            let job = {
                let (h, resolver, policy, decoder) = (&h, &resolver, &policy, decoder.clone());
                s.spawn(move || {
                    let mut req = h.request(resolver, policy, CancelToken::new());
                    req.decoder = decoder;
                    extract_take_audio(req).map(|_| ())
                })
            };
            assert_eq!(wait_for_file(&h.dir.path().join("started")), "ready");
            // A hold that begins and ends while the decoder runs: no token trip, epoch bump only.
            policy.epoch.fetch_add(1, Ordering::SeqCst);
            fs::write(h.dir.path().join("release"), "go").unwrap();
            job.join().unwrap()
        });
        assert!(
            matches!(
                result,
                Err(ExtractionError::Preempted {
                    admitted: 7,
                    observed: 8
                })
            ),
            "{result:?}"
        );
        assert!(
            temp_root_is_clean(&h),
            "finished pcm discarded, not published"
        );
        assert!(h.registry.active.lock().unwrap().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn persisted_revision_change_during_decode_is_rejected_at_publication() {
        if !require_ffmpeg() {
            return;
        }
        let dir = TestDir::new("fixture-revision");
        let (tone, silence, header) = tone_sources(dir.path(), 6);
        let frames = burst_frames(&tone, &silence, 94, 94);
        let h = Harness::new("revision-publish", 1, 2000, Duration::from_secs(600));
        h.install_headers(&header);
        ingest_all(&h, &gops_for(LAYOUT_2S, &frames, 64));
        let decoder = gated_ffmpeg(h.dir.path());
        let resolver = h.resolver();
        let policy = flag_policy(&h.registry);
        let result = thread::scope(|s| {
            let job = {
                let (h, resolver, policy, decoder) = (&h, &resolver, &policy, decoder.clone());
                s.spawn(move || {
                    let mut req = h.request(resolver, policy, CancelToken::new());
                    req.decoder = decoder;
                    extract_take_audio(req).map(|_| ())
                })
            };
            assert_eq!(wait_for_file(&h.dir.path().join("started")), "ready");
            // Ownership changed under the job (repair/relink bumps the persisted revision).
            {
                let mut project = h.project.write().unwrap();
                project.segments[0].takes[0].media_generation = Some(GEN + 1);
            }
            fs::write(h.dir.path().join("release"), "go").unwrap();
            job.join().unwrap()
        });
        assert!(
            matches!(
                result,
                Err(ExtractionError::TakeMedia(
                    TakeMediaError::StaleMediaRevision {
                        take_id: 20,
                        expected: 4,
                        supplied: GEN
                    }
                ))
            ),
            "{result:?}"
        );
        assert!(temp_root_is_clean(&h));
    }

    /// End-to-end approximate-navigation timing qualification without ASR: the qualification
    /// a real extraction mints travels on the map, into the persisted artifact representation,
    /// through serialization, and back out still saying the same thing.
    ///
    /// This proves the representation and extraction-to-artifact seam independent of ASR.
    #[test]
    fn extracted_qualification_reaches_the_artifact_and_survives_read_back() {
        use crate::transcription::artifact::{
            validate_transcript_artifact, EvidenceRunId, TranscriptArtifact,
            TranscriptEngineProvenance, TranscriptLanguage, TranscriptLanguageSource,
            TranscriptModelProvenance, TranscriptPolicyIdentity, TranscriptStatus,
            TRANSCRIPT_SCHEMA_VERSION,
        };
        if !require_ffmpeg() {
            return;
        }
        let dir = TestDir::new("fixture-artifact-seam");
        let (tone, silence, header) = tone_sources(dir.path(), 10);
        let frames = burst_frames(&tone, &silence, 188, 94);
        let run = run_layout(
            "artifact-seam",
            LAYOUT_2S,
            &frames,
            &header,
            64,
            false,
            Duration::from_secs(600),
        );
        let other = run_layout(
            "artifact-seam-other-revision",
            LAYOUT_2S,
            &frames[..94],
            &header,
            64,
            false,
            Duration::from_secs(600),
        );
        let qualification = run.timing.qualification().clone();
        assert_eq!(
            qualification.kind,
            TimingQualificationKind::ApproximateNavigation
        );
        assert_eq!(
            run.artifact_evidence.media_revision(),
            run.timing.revision()
        );
        assert_eq!(
            run.artifact_evidence.timing_table_digest(),
            run.timing.timing_table_digest()
        );
        assert_eq!(
            run.artifact_evidence.timing_qualification(),
            run.timing.qualification()
        );
        assert_ne!(
            run.artifact_evidence.media_revision(),
            other.artifact_evidence.media_revision(),
            "the second extraction must represent a distinct media revision"
        );
        assert_ne!(
            run.artifact_evidence.timing_table_digest(),
            other.artifact_evidence.timing_table_digest(),
            "the second extraction must carry its own timing table"
        );

        // Start with another extraction's complete evidence, then replace it through the one
        // supported apply operation. No revision/digest/audio/qualification field is assigned
        // independently at the extraction-to-artifact seam.
        let mut artifact = TranscriptArtifact {
            schema_version: TRANSCRIPT_SCHEMA_VERSION,
            run_id: EvidenceRunId("run-seam".into()),
            take_ownership_id: None,
            media_revision: other.artifact_evidence.media_revision().clone(),
            timing_table_digest: other.artifact_evidence.timing_table_digest(),
            normalized_audio: other.artifact_evidence.normalized_audio().clone(),
            timing_qualification: other.artifact_evidence.timing_qualification().clone(),
            language: TranscriptLanguage {
                requested: None,
                resolved: "en".into(),
                source: TranscriptLanguageSource::EngineDefault,
            },
            engine: TranscriptEngineProvenance {
                engine_id: "fixture".into(),
                adapter_version: 1,
                runtime_name: "fixture".into(),
                runtime_version: "v0".into(),
                runtime_revision: "0".repeat(8),
                word_time_unit_ms: 10,
                word_grouping_version: 1,
                chunk_policy: Some(TranscriptPolicyIdentity {
                    id: "fixture-policy".into(),
                    version: 1,
                }),
                confidence_method: "geometric-mean-v1".into(),
                precision_qualification: None,
                precision_edits_authorized: false,
            },
            model: TranscriptModelProvenance {
                model_id: "fixture".into(),
                artifact_name: "fixture.bin".into(),
                format: "fixture".into(),
                quantization: "none".into(),
                byte_length: 1,
                sha256: "b".repeat(64),
                source_revision: "rev".into(),
                license: "CC0-1.0".into(),
            },
            generated_at: "2026-09-05T00:00:00Z".into(),
            status: TranscriptStatus::Ok,
            text: String::new(),
            segments: Vec::new(),
            words: Vec::new(),
        };
        run.artifact_evidence.apply_to(&mut artifact);
        assert_eq!(
            &artifact.media_revision,
            run.artifact_evidence.media_revision()
        );
        assert_eq!(
            artifact.timing_table_digest,
            run.artifact_evidence.timing_table_digest()
        );
        assert_eq!(
            &artifact.normalized_audio,
            run.artifact_evidence.normalized_audio()
        );
        assert_eq!(&artifact.timing_qualification, &qualification);
        validate_transcript_artifact(&artifact).unwrap();

        let restored: TranscriptArtifact =
            serde_json::from_slice(&serde_json::to_vec(&artifact).unwrap()).unwrap();
        assert_eq!(restored.media_revision, artifact.media_revision);
        assert_eq!(restored.timing_table_digest, artifact.timing_table_digest);
        assert_eq!(restored.normalized_audio, artifact.normalized_audio);
        assert_eq!(
            restored.timing_qualification, qualification,
            "the assumption survives the persisted representation byte for byte"
        );
        validate_transcript_artifact(&restored).unwrap();
        assert!(restored.timing_qualification.authorizes_navigation());
        assert!(!restored.effective_precision_edits_authorized());

        // A qualified engine axis stays readable but cannot authorize precision on approximate
        // timing; readers consume the artifact-level conjunction, never the raw engine flag.
        artifact.engine.precision_qualification = Some("rf-word-start-v1".into());
        artifact.engine.precision_edits_authorized = true;
        validate_transcript_artifact(&artifact).unwrap();
        assert!(!artifact.effective_precision_edits_authorized());

        // Applying another extraction replaces all four evidence fields together.
        other.artifact_evidence.apply_to(&mut artifact);
        assert_eq!(
            &artifact.media_revision,
            other.artifact_evidence.media_revision()
        );
        assert_eq!(
            artifact.timing_table_digest,
            other.artifact_evidence.timing_table_digest()
        );
        assert_eq!(
            &artifact.normalized_audio,
            other.artifact_evidence.normalized_audio()
        );
        assert_eq!(
            &artifact.timing_qualification,
            other.artifact_evidence.timing_qualification()
        );
    }
}
