//! Ring Buffer Implementation
//!
//! Uses VecDeque for indexed access and proper rewind support.

use super::{
    BufferConfig, CodecEpoch, FrameBounds, GopBuffer, GopIngestEvidence, GopSummary, PushedGop,
    RingObservation, RingRangeSnapshot, RingSnapshotEntry, RingSnapshotLockPoisoned, SequencedGop,
    SourceId,
};
use crate::video::{Gop, MediaFrame};
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
struct CodecPair {
    avc: Option<Vec<u8>>,
    aac: Option<Vec<u8>>,
}

impl CodecPair {
    fn absent() -> Self {
        Self {
            avc: None,
            aac: None,
        }
    }

    fn epoch(&self, epoch_id: u32) -> CodecEpoch {
        CodecEpoch::from_headers(epoch_id, self.avc.as_deref(), self.aac.as_deref())
    }
}

#[derive(Debug)]
struct CodecRegistry {
    epochs: Vec<CodecEpoch>,
    pending: Option<CodecPair>,
}

impl CodecRegistry {
    fn new() -> Self {
        Self {
            epochs: vec![CodecPair::absent().epoch(0)],
            pending: None,
        }
    }

    fn current_pair(&self) -> CodecPair {
        let current = self.epochs.last().expect("codec epoch zero always exists");
        let (avc, aac) = current
            .header_bytes()
            .expect("in-memory codec epochs are self-validated");
        CodecPair { avc, aac }
    }

    fn observe_avc(&mut self, header: Vec<u8>) {
        self.observe_header(true, header);
    }

    fn observe_aac(&mut self, header: Vec<u8>) {
        self.observe_header(false, header);
    }

    fn observe_header(&mut self, is_avc: bool, header: Vec<u8>) {
        let mut current = self.current_pair();
        let established_member = if is_avc {
            &mut current.avc
        } else {
            &mut current.aac
        };

        match established_member {
            None => {
                // Completion of an absent established member is independent of pending change
                // tracking. The same delayed observation also completes an absent pending member.
                *established_member = Some(header.clone());
                let id = self.epochs.last().unwrap().epoch_id;
                *self.epochs.last_mut().unwrap() = current.epoch(id);
                if let Some(pending) = self.pending.as_mut() {
                    let pending_member = if is_avc {
                        &mut pending.avc
                    } else {
                        &mut pending.aac
                    };
                    if pending_member.is_none() {
                        *pending_member = Some(header);
                    }
                }
            }
            Some(existing) if *existing == header => {
                // An observed flip back to the established member updates pending independently;
                // equality with the full current pair below cancels the pending epoch.
                if let Some(pending) = self.pending.as_mut() {
                    let pending_member = if is_avc {
                        &mut pending.avc
                    } else {
                        &mut pending.aac
                    };
                    *pending_member = Some(header);
                }
            }
            Some(_) => {
                let pending = self.pending.get_or_insert_with(|| current.clone());
                let pending_member = if is_avc {
                    &mut pending.avc
                } else {
                    &mut pending.aac
                };
                *pending_member = Some(header);
            }
        }

        if self
            .pending
            .as_ref()
            .is_some_and(|pending| *pending == current)
        {
            self.pending = None;
        }
    }

    fn epoch_for_next_gop(&mut self) -> u32 {
        if let Some(pending) = self.pending.take() {
            if pending != self.current_pair() {
                let epoch_id = u32::try_from(self.epochs.len())
                    .expect("codec epoch registry cannot exceed u32::MAX entries");
                self.epochs.push(pending.epoch(epoch_id));
            }
        }
        self.epochs.last().unwrap().epoch_id
    }
}

#[derive(Debug)]
struct RingInner {
    /// Rewinds intentionally leave holes in global seq-space.
    gops: VecDeque<Arc<SequencedGop>>,
    /// Process-lifetime allocator. Clear never moves this backward.
    next_seq: u64,
    /// Clear-buffer fence carried by every pushed GOP event.
    generation: u64,
    codec_registry: CodecRegistry,
}

/// A ring buffer for storing GOPs with rewind support.
pub struct RingBuffer {
    /// GOP order, sequence allocation, generation, and codec evidence share one lock.
    inner: RwLock<RingInner>,

    /// Current memory usage tracking.
    memory_bytes: AtomicUsize,

    /// Configuration.
    config: BufferConfig,

    /// First AVC sequence header, preserved for legacy capture/playback behavior.
    avc_sequence_header: RwLock<Option<Vec<u8>>>,

    /// First AAC sequence header, preserved for legacy capture/playback behavior.
    aac_sequence_header: RwLock<Option<Vec<u8>>>,

    /// Immutable source identity stamped on every row this ring commits.
    source_id: SourceId,
}

impl RingBuffer {
    /// Create a new ring buffer with the given configuration and a freshly minted source
    /// identity. Fails only when OS entropy is unavailable; there is deliberately no fallback id.
    pub fn new(config: BufferConfig) -> Self {
        // Entropy failure at construction is unrecoverable for this process: a ring without a
        // unique identity could authorize the wrong media, so panicking here (before any capture
        // starts) is the fail-closed choice for the legacy infallible constructor.
        let source_id = SourceId::mint().expect("OS entropy unavailable for media source identity");
        Self::with_source(config, source_id)
    }

    /// Create with an explicit source identity (production passes the id also given to the spool).
    pub fn with_source(config: BufferConfig, source_id: SourceId) -> Self {
        // Estimate capacity: assume ~2 second GOPs.
        let estimated_capacity = (config.max_duration.as_secs() as usize / 2).max(16);

        Self {
            inner: RwLock::new(RingInner {
                gops: VecDeque::with_capacity(estimated_capacity),
                next_seq: 0,
                generation: 0,
                codec_registry: CodecRegistry::new(),
            }),
            memory_bytes: AtomicUsize::new(0),
            config,
            avc_sequence_header: RwLock::new(None),
            aac_sequence_header: RwLock::new(None),
            source_id,
        }
    }

    /// Create with default configuration.
    pub fn with_defaults() -> Self {
        Self::new(BufferConfig::default())
    }

    /// The identity every row of this ring is committed under.
    pub fn source_id(&self) -> SourceId {
        self.source_id
    }

    /// Observe one row with a payload projection under one read guard (avoiding TOCTOU). The
    /// generation and source id returned are the ones stored with the row itself, and the
    /// caller also receives the ring's live generation to compare against its snapshot.
    fn observe_with<T>(
        &self,
        seq: u64,
        project: impl FnOnce(&Gop) -> T,
    ) -> Result<Option<(RingObservation<T>, u64)>, RingSnapshotLockPoisoned> {
        let (observed, live_generation) =
            self.observe_fenced_with(seq, |item| project(&item.gop))?;
        Ok(observed.map(|observation| (observation, live_generation)))
    }

    /// Like `observe_with`, but the live generation is returned even when the row is absent, so
    /// a reader can tell "evicted from the same session" apart from "cleared and reseeded" from
    /// the same guard observation.
    fn observe_fenced_with<T>(
        &self,
        seq: u64,
        project: impl FnOnce(&Arc<SequencedGop>) -> T,
    ) -> Result<(Option<RingObservation<T>>, u64), RingSnapshotLockPoisoned> {
        let inner = self.inner.read().map_err(|_| RingSnapshotLockPoisoned)?;
        let live_generation = inner.generation;
        let observed = inner
            .gops
            .iter()
            .find(|item| item.seq == seq)
            .map(|item| RingObservation {
                seq: item.seq,
                generation: item.generation,
                epoch_id: item.epoch_id,
                source_id: item.source_id,
                pts: item.gop.pts,
                duration: item.gop.duration,
                frame_bounds: FrameBounds::of(&item.gop),
                payload: project(item),
            });
        Ok((observed, live_generation))
    }

    /// Observe a full GOP clone plus the live ring generation under one read guard.
    /// `Ok(None)` means the seq is not stored (evicted, rewound, or never pushed).
    pub fn observe_seq(
        &self,
        seq: u64,
    ) -> Result<Option<(RingObservation<Gop>, u64)>, RingSnapshotLockPoisoned> {
        self.observe_with(seq, Gop::clone)
    }

    /// Full GOP observation that also reports the live generation when the row is absent.
    pub fn observe_seq_fenced(
        &self,
        seq: u64,
    ) -> Result<(Option<RingObservation<Gop>>, u64), RingSnapshotLockPoisoned> {
        self.observe_fenced_with(seq, |item| item.gop.clone())
    }

    /// A read can pin one immutable row without copying its encoded payload under the guard.
    pub fn observe_shared_seq_fenced(
        &self,
        seq: u64,
    ) -> Result<(Option<RingObservation<Arc<SequencedGop>>>, u64), RingSnapshotLockPoisoned> {
        self.observe_fenced_with(seq, Arc::clone)
    }

    // Only the private DVR ring uses these transitions. Its head is always locked first.
    // No creator first-header cache, pending epoch or tail survives a DVR rotation.
    pub(crate) fn rotate_dvr(&self, init: Option<&CodecEpoch>) -> Option<u64> {
        let mut inner = self.inner.write().ok()?;
        inner.generation = inner.generation.checked_add(1)?;
        inner.gops.clear();
        inner.codec_registry = CodecRegistry {
            epochs: init.iter().map(|e| (*e).clone()).collect(),
            pending: None,
        };
        self.memory_bytes.store(0, Ordering::SeqCst);
        Some(inner.generation)
    }

    pub(crate) fn push_dvr(
        &self,
        generation: u64,
        init: &CodecEpoch,
        gop: Gop,
        max_rows: usize,
    ) -> Option<(RingSnapshotEntry, u64)> {
        let mut inner = self.inner.write().ok()?;
        if inner.generation != generation || init.epoch_id != 0 {
            return None;
        }
        if inner.codec_registry.epochs.is_empty() {
            inner.codec_registry.epochs.push(init.clone());
        }
        if inner.codec_registry.epochs.first() != Some(init) {
            return None;
        }
        let seq = inner.next_seq;
        inner.next_seq = seq.checked_add(1)?;
        let entry = RingSnapshotEntry {
            seq,
            generation,
            epoch_id: 0,
            source_id: self.source_id,
            pts: gop.pts,
            duration: gop.duration,
            frame_bounds: FrameBounds::of(&gop),
        };
        self.memory_bytes
            .fetch_add(gop.total_size(), Ordering::SeqCst);
        inner.gops.push_back(Arc::new(SequencedGop {
            seq,
            generation,
            epoch_id: 0,
            source_id: self.source_id,
            gop,
        }));
        self.enforce_limits(&mut inner.gops);
        while inner.gops.len() > max_rows {
            let old = inner.gops.pop_front()?;
            self.memory_bytes
                .fetch_sub(old.gop.total_size(), Ordering::SeqCst);
        }
        Some((entry, inner.gops.front()?.seq))
    }

    /// Observe only the audio frames of one GOP (bounded copy for audio extraction) plus the
    /// live ring generation under one read guard. Video payloads are never cloned.
    pub fn observe_seq_audio(
        &self,
        seq: u64,
    ) -> Result<Option<(RingObservation<Vec<MediaFrame>>, u64)>, RingSnapshotLockPoisoned> {
        self.observe_with(seq, |gop| {
            gop.frames
                .iter()
                .filter(|frame| !frame.is_video)
                .cloned()
                .collect()
        })
    }

    /// Audio-only observation that also reports the live generation when the row is absent.
    pub fn observe_seq_audio_fenced(
        &self,
        seq: u64,
    ) -> Result<(Option<RingObservation<Vec<MediaFrame>>>, u64), RingSnapshotLockPoisoned> {
        self.observe_fenced_with(seq, |item| {
            item.gop
                .frames
                .iter()
                .filter(|frame| !frame.is_video)
                .cloned()
                .collect()
        })
    }

    /// Enforce max duration by removing oldest GOPs.
    fn enforce_limits(&self, gops: &mut VecDeque<Arc<SequencedGop>>) {
        let mut current_duration: Duration = gops.iter().map(|item| item.gop.duration).sum();

        // CRITICAL: decrement `current_duration` as we pop. It used to be computed once
        // and compared unchanged inside the loop, so the instant total duration crossed
        // max_duration the condition stayed true forever and the loop drained the entire
        // buffer. It now evicts exactly the oldest GOPs needed for a rolling window.
        while current_duration > self.config.max_duration && !gops.is_empty() {
            if let Some(old_gop) = gops.pop_front() {
                current_duration = current_duration.saturating_sub(old_gop.gop.duration);
                self.memory_bytes
                    .fetch_sub(old_gop.gop.total_size(), Ordering::SeqCst);
            }
        }

        while self.memory_bytes.load(Ordering::SeqCst) > self.config.max_memory_bytes
            && !gops.is_empty()
        {
            if let Some(old_gop) = gops.pop_front() {
                self.memory_bytes
                    .fetch_sub(old_gop.gop.total_size(), Ordering::SeqCst);
            }
        }
    }

    /// Move the process-lifetime allocator forward under the ingest write lock.
    pub fn reseed_next(&self, min_next: u64) -> u64 {
        let mut inner = self.inner.write().unwrap();
        inner.next_seq = inner.next_seq.max(min_next);
        inner.next_seq
    }

    /// Clear live items, advance the generation, and reseed without releasing the ingest lock.
    pub fn clear_and_reseed(&self, min_next: u64) -> (u64, u64) {
        let mut inner = self.inner.write().unwrap();
        inner.gops.clear();
        inner.next_seq = inner.next_seq.max(min_next);
        inner.generation = inner
            .generation
            .checked_add(1)
            .expect("ingest generation exhausted");
        self.memory_bytes.store(0, Ordering::SeqCst);
        (inner.next_seq, inner.generation)
    }

    pub fn next_seq(&self) -> u64 {
        self.inner.read().unwrap().next_seq
    }

    /// Clone the GOP stored under an exact global sequence identity.
    pub fn get_gop_by_seq(&self, seq: u64) -> Option<Gop> {
        self.inner
            .read()
            .unwrap()
            .gops
            .iter()
            .find(|item| item.seq == seq)
            .map(|item| item.gop.clone())
    }

    /// Same lookup as `get_gop_by_seq`, but a poisoned ingest lock is returned instead of
    /// panicking. Read paths that must fail closed for one caller (snapshot payload streaming)
    /// use this so an unrelated ingest panic cannot take the reading thread down with it.
    pub fn try_get_gop_by_seq(&self, seq: u64) -> Result<Option<Gop>, RingSnapshotLockPoisoned> {
        let inner = self.inner.read().map_err(|_| RingSnapshotLockPoisoned)?;
        Ok(inner
            .gops
            .iter()
            .find(|item| item.seq == seq)
            .map(|item| item.gop.clone()))
    }

    /// Current clear-buffer generation without panicking on a poisoned ingest lock.
    pub fn try_ingest_generation(&self) -> Result<u64, RingSnapshotLockPoisoned> {
        let inner = self.inner.read().map_err(|_| RingSnapshotLockPoisoned)?;
        Ok(inner.generation)
    }

    /// Snapshot every stored GOP whose identity is in the inclusive sequence range.
    /// Rewind-created holes stay absent rather than shifting neighboring GOP identities.
    pub fn collect_seq_range(&self, first_seq: u64, last_seq: u64) -> Vec<SequencedGop> {
        if first_seq > last_seq {
            return Vec::new();
        }
        self.inner
            .read()
            .unwrap()
            .gops
            .iter()
            .filter(|item| item.seq >= first_seq && item.seq <= last_seq)
            .map(|item| item.as_ref().clone())
            .collect()
    }

    /// Like `collect_seq_range`, but the groups are shared with the ring and not copied.
    pub fn share_seq_range(&self, first_seq: u64, last_seq: u64) -> Vec<Arc<SequencedGop>> {
        self.inner
            .read()
            .unwrap()
            .gops
            .iter()
            .filter(|item| (first_seq..=last_seq).contains(&item.seq))
            .cloned()
            .collect()
    }

    /// Copy only requested timing/identity rows and exact codec evidence under one brief lock.
    /// Media frame payloads stay in the ring and are never cloned by this metadata snapshot.
    pub fn snapshot_seq_range(
        &self,
        first_seq: u64,
        last_seq: u64,
    ) -> Result<RingRangeSnapshot, RingSnapshotLockPoisoned> {
        if first_seq > last_seq {
            return Ok(RingRangeSnapshot {
                entries: Vec::new(),
                codec_epochs: Vec::new(),
            });
        }

        let inner = self.inner.read().map_err(|_| RingSnapshotLockPoisoned)?;
        let entries: Vec<_> = inner
            .gops
            .iter()
            .filter(|item| item.seq >= first_seq && item.seq <= last_seq)
            .map(|item| RingSnapshotEntry {
                seq: item.seq,
                generation: item.generation,
                epoch_id: item.epoch_id,
                source_id: item.source_id,
                pts: item.gop.pts,
                duration: item.gop.duration,
                frame_bounds: FrameBounds::of(&item.gop),
            })
            .collect();
        let epoch_ids: HashSet<_> = entries.iter().map(|item| item.epoch_id).collect();
        let codec_epochs = inner
            .codec_registry
            .epochs
            .iter()
            .filter(|epoch| epoch_ids.contains(&epoch.epoch_id))
            .cloned()
            .collect();

        Ok(RingRangeSnapshot {
            entries,
            codec_epochs,
        })
    }

    /// Ordered distinct epoch IDs represented by stored GOPs in an inclusive range.
    pub fn epoch_ids_for_seq_range(&self, first_seq: u64, last_seq: u64) -> Vec<u32> {
        let inner = self.inner.read().unwrap();
        let mut ids = Vec::new();
        for item in inner
            .gops
            .iter()
            .filter(|item| item.seq >= first_seq && item.seq <= last_seq)
        {
            if ids.last().copied() != Some(item.epoch_id) {
                ids.push(item.epoch_id);
            }
        }
        ids
    }

    pub fn codec_epochs(&self) -> Vec<CodecEpoch> {
        self.inner.read().unwrap().codec_registry.epochs.clone()
    }

    pub fn codec_epoch(&self, epoch_id: u32) -> Option<CodecEpoch> {
        self.inner
            .read()
            .unwrap()
            .codec_registry
            .epochs
            .get(epoch_id as usize)
            .filter(|epoch| epoch.epoch_id == epoch_id)
            .cloned()
    }

    pub fn codec_headers_for_epoch(
        &self,
        epoch_id: u32,
    ) -> Option<(Option<Vec<u8>>, Option<Vec<u8>>)> {
        self.codec_epoch(epoch_id)
            .and_then(|epoch| epoch.header_bytes())
    }

    /// Oldest and newest stored identities. The interval may contain rewind-created holes.
    pub fn seq_bounds(&self) -> Option<(u64, u64)> {
        let inner = self.inner.read().unwrap();
        Some((inner.gops.front()?.seq, inner.gops.back()?.seq))
    }

    /// Truncate every GOP after the exact stored identity under one write lock.
    pub fn rewind_to_seq(&self, seq: u64) -> Result<Duration, String> {
        let mut inner = self.inner.write().unwrap();
        let keep_count = inner
            .gops
            .iter()
            .position(|item| item.seq == seq)
            .map(|index| index + 1)
            .ok_or_else(|| format!("GOP seq {seq} is not currently stored"))?;
        let mut removed_duration = Duration::ZERO;

        while inner.gops.len() > keep_count {
            if let Some(item) = inner.gops.pop_back() {
                removed_duration += item.gop.duration;
                self.memory_bytes
                    .fetch_sub(item.gop.total_size(), Ordering::SeqCst);
            }
        }

        tracing::info!(
            "Rewind to seq {}: removed {:?}, {} GOPs remaining",
            seq,
            removed_duration,
            inner.gops.len()
        );

        Ok(removed_duration)
    }
}

impl GopBuffer for RingBuffer {
    fn push_shared(&self, gop: Gop) -> (PushedGop, Arc<SequencedGop>) {
        let gop_size = gop.total_size();
        let mut inner = self.inner.write().unwrap();
        let seq = inner.next_seq;
        inner.next_seq = inner
            .next_seq
            .checked_add(1)
            .expect("global GOP sequence exhausted");
        let epoch_id = inner.codec_registry.epoch_for_next_gop();
        let generation = inner.generation;
        // Publication evidence is fixed before retention runs. The newly inserted GOP may be
        // immediately evicted by a zero, duration, or memory cap, but its identity remains valid.
        let source_id = self.source_id;
        let pushed = PushedGop {
            seq,
            generation,
            epoch_id,
            source_id,
        };

        if let Some(newest) = inner.gops.back() {
            assert!(
                seq > newest.seq,
                "ring sequence allocator regressed: next {seq}, newest {}",
                newest.seq
            );
        }
        let item = Arc::new(SequencedGop {
            seq,
            generation,
            epoch_id,
            source_id,
            gop,
        });
        inner.gops.push_back(item.clone());
        self.memory_bytes.fetch_add(gop_size, Ordering::SeqCst);
        self.enforce_limits(&mut inner.gops);

        tracing::debug!(
            "Buffer: {} GOPs, {:?} duration, {} bytes",
            inner.gops.len(),
            inner
                .gops
                .iter()
                .map(|item| item.gop.duration)
                .sum::<Duration>(),
            self.memory_bytes.load(Ordering::SeqCst)
        );
        (pushed, item)
    }

    fn ingest_evidence(&self, seq: u64) -> Option<GopIngestEvidence> {
        self.inner
            .read()
            .unwrap()
            .gops
            .iter()
            .find(|item| item.seq == seq)
            .map(|item| GopIngestEvidence {
                generation: item.generation,
                epoch_id: item.epoch_id,
            })
    }

    fn ingest_generation(&self) -> u64 {
        self.inner.read().unwrap().generation
    }

    fn duration(&self) -> Duration {
        self.inner
            .read()
            .unwrap()
            .gops
            .iter()
            .map(|item| item.gop.duration)
            .sum()
    }

    fn len(&self) -> usize {
        self.inner.read().unwrap().gops.len()
    }

    fn rewind(&self, target_duration: Duration) -> Duration {
        let mut inner = self.inner.write().unwrap();
        let mut removed_duration = Duration::ZERO;

        while removed_duration < target_duration {
            if let Some(item) = inner.gops.pop_back() {
                removed_duration += item.gop.duration;
                self.memory_bytes
                    .fetch_sub(item.gop.total_size(), Ordering::SeqCst);
                tracing::info!(
                    "Rewound GOP: {:?} (total removed: {:?})",
                    item.gop.duration,
                    removed_duration
                );
            } else {
                break;
            }
        }

        tracing::info!(
            "Rewind complete: removed {:?}, {} GOPs remaining",
            removed_duration,
            inner.gops.len()
        );
        removed_duration
    }

    fn get_kept_gops(&self) -> Vec<Gop> {
        self.inner
            .read()
            .unwrap()
            .gops
            .iter()
            .map(|item| item.gop.clone())
            .collect()
    }

    fn clear(&self) {
        self.clear_and_reseed(0);
    }

    fn memory_usage(&self) -> usize {
        self.memory_bytes.load(Ordering::SeqCst)
    }

    fn set_avc_sequence_header(&self, header: Vec<u8>) {
        {
            let mut stored = self.avc_sequence_header.write().unwrap();
            if stored.is_none() {
                tracing::info!("Storing AVC sequence header ({} bytes)", header.len());
                *stored = Some(header.clone());
            }
        }
        self.inner
            .write()
            .unwrap()
            .codec_registry
            .observe_avc(header);
    }

    fn get_avc_sequence_header(&self) -> Option<Vec<u8>> {
        self.avc_sequence_header.read().unwrap().clone()
    }

    fn set_aac_sequence_header(&self, header: Vec<u8>) {
        {
            let mut stored = self.aac_sequence_header.write().unwrap();
            if stored.is_none() {
                tracing::info!("Storing AAC sequence header ({} bytes)", header.len());
                *stored = Some(header.clone());
            }
        }
        self.inner
            .write()
            .unwrap()
            .codec_registry
            .observe_aac(header);
    }

    fn get_aac_sequence_header(&self) -> Option<Vec<u8>> {
        self.aac_sequence_header.read().unwrap().clone()
    }

    fn get_gop_summaries(&self) -> Vec<GopSummary> {
        let inner = self.inner.read().unwrap();
        inner
            .gops
            .iter()
            .enumerate()
            .map(|(i, item)| GopSummary {
                index: i,
                seq: item.seq,
                pts_ms: item.gop.pts.as_millis() as u64,
                duration_ms: item.gop.duration.as_millis() as u64,
                size_bytes: item.gop.total_size(),
                video_frames: item.gop.frames.iter().filter(|f| f.is_picture()).count(),
                audio_frames: item
                    .gop
                    .frames
                    .iter()
                    .filter(|f| !f.is_video && f.is_media())
                    .count(),
                is_excluded: false,
            })
            .collect()
    }

    fn get_exportable_gops(&self, excluded: &HashSet<u64>) -> Vec<Gop> {
        self.inner
            .read()
            .unwrap()
            .gops
            .iter()
            .filter(|item| !excluded.contains(&(item.gop.pts.as_millis() as u64)))
            .map(|item| item.gop.clone())
            .collect()
    }

    fn get_keyframe_data(&self, pts_ms: u64) -> Option<Vec<u8>> {
        let inner = self.inner.read().unwrap();
        let gop = inner
            .gops
            .iter()
            .find(|item| item.gop.pts.as_millis() as u64 == pts_ms)?;
        gop.gop.keyframe().map(|frame| frame.data.clone())
    }

    fn rewind_to_index(&self, keep_count: usize) -> Duration {
        let mut inner = self.inner.write().unwrap();
        let mut removed_duration = Duration::ZERO;

        while inner.gops.len() > keep_count {
            if let Some(item) = inner.gops.pop_back() {
                removed_duration += item.gop.duration;
                self.memory_bytes
                    .fetch_sub(item.gop.total_size(), Ordering::SeqCst);
            }
        }

        tracing::info!(
            "Rewind to index {}: removed {:?}, {} GOPs remaining",
            keep_count,
            removed_duration,
            inner.gops.len()
        );
        removed_duration
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::MediaFrame;
    use std::sync::{Arc, Barrier};
    use std::thread;

    fn make_test_gop(size: usize, pts_ms: u64, duration_ms: u64) -> Gop {
        let mut gop = Gop::new(
            Duration::from_millis(pts_ms),
            Duration::from_millis(pts_ms),
            Duration::from_millis(duration_ms),
        );
        gop.frames.push(MediaFrame {
            data: vec![0u8; size],
            timestamp_ms: pts_ms as u32,
            is_video: true,
        });
        gop
    }

    fn push(buffer: &RingBuffer, size: usize, pts_ms: u64, duration_ms: u64) -> u64 {
        buffer
            .push_next(make_test_gop(size, pts_ms, duration_ms))
            .seq
    }

    #[test]
    fn test_push_and_len() {
        let buffer = RingBuffer::with_defaults();
        assert!(buffer.is_empty());
        assert_eq!(push(&buffer, 1000, 0, 2000), 0);
        assert_eq!(buffer.len(), 1);
        assert_eq!(push(&buffer, 1000, 2000, 2000), 1);
        assert_eq!(buffer.len(), 2);
    }

    #[test]
    fn two_tasks_allocate_and_store_one_strict_sequence() {
        let buffer = Arc::new(RingBuffer::with_defaults());
        let barrier = Arc::new(Barrier::new(3));
        let mut joins = Vec::new();
        for marker in [10u64, 20] {
            let buffer = Arc::clone(&buffer);
            let barrier = Arc::clone(&barrier);
            joins.push(thread::spawn(move || {
                barrier.wait();
                buffer.push_next(make_test_gop(1, marker, 1000)).seq
            }));
        }
        barrier.wait();
        let mut returned = joins
            .into_iter()
            .map(|join| join.join().unwrap())
            .collect::<Vec<_>>();
        returned.sort_unstable();
        let stored = buffer
            .collect_seq_range(0, u64::MAX)
            .into_iter()
            .map(|item| item.seq)
            .collect::<Vec<_>>();
        assert_eq!(returned, vec![0, 1]);
        assert_eq!(stored, returned);
    }

    #[test]
    fn push_racing_clear_never_reuses_sequence() {
        let buffer = Arc::new(RingBuffer::with_defaults());
        let before = buffer.push_next(make_test_gop(1, 0, 1000)).seq;
        let barrier = Arc::new(Barrier::new(3));

        let pushing = {
            let buffer = Arc::clone(&buffer);
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                buffer.push_next(make_test_gop(1, 1000, 1000)).seq
            })
        };
        let clearing = {
            let buffer = Arc::clone(&buffer);
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                buffer.clear_and_reseed(0)
            })
        };
        barrier.wait();
        let raced = pushing.join().unwrap();
        let _ = clearing.join().unwrap();
        let after = buffer.push_next(make_test_gop(1, 2000, 1000)).seq;

        assert_eq!(before, 0);
        assert_eq!(raced, 1);
        assert_eq!(after, 2);
        assert!(after > before.max(raced));
    }

    #[test]
    fn test_duration_tracking() {
        let buffer = RingBuffer::with_defaults();
        push(&buffer, 1000, 0, 2000);
        assert_eq!(buffer.duration(), Duration::from_secs(2));
        push(&buffer, 1000, 2000, 2000);
        assert_eq!(buffer.duration(), Duration::from_secs(4));
        push(&buffer, 1000, 4000, 3000);
        assert_eq!(buffer.duration(), Duration::from_secs(7));
    }

    #[test]
    fn test_memory_tracking() {
        let buffer = RingBuffer::with_defaults();
        push(&buffer, 1000, 0, 2000);
        assert_eq!(buffer.memory_usage(), 1000);
        push(&buffer, 2000, 2000, 2000);
        assert_eq!(buffer.memory_usage(), 3000);
    }

    #[test]
    fn enforce_limits_rolls_window_never_clears_to_zero() {
        let cfg = BufferConfig {
            max_duration: Duration::from_secs(10),
            max_memory_bytes: 100 * 1024 * 1024,
        };
        let buffer = RingBuffer::new(cfg);
        let mut min_after_cap = usize::MAX;
        for i in 0..30u64 {
            push(&buffer, 1000, i * 1000, 1000);
            if i >= 10 {
                let len = buffer.len();
                assert!(len > 1, "buffer collapsed to {len} at push {i}");
                min_after_cap = min_after_cap.min(len);
            }
        }
        assert!((9..=11).contains(&buffer.len()));
        assert!(min_after_cap >= 9);
        assert!(buffer.duration() <= Duration::from_secs(10));
    }

    #[test]
    fn push_returns_evidence_when_single_gop_exceeds_duration_limit() {
        let buffer = RingBuffer::new(BufferConfig {
            max_duration: Duration::from_millis(500),
            max_memory_bytes: usize::MAX,
        });
        buffer.set_avc_sequence_header(vec![1]);
        let pushed = buffer.push_next(make_test_gop(16, 0, 1_000));

        assert_eq!(
            pushed,
            PushedGop {
                seq: 0,
                generation: 0,
                epoch_id: 0,
                source_id: buffer.source_id(),
            }
        );
        assert!(buffer.is_empty());
        assert_eq!(buffer.ingest_evidence(pushed.seq), None);
    }

    #[test]
    fn source_id_is_nonzero_unique_per_ring_and_stamped_on_every_row() {
        let a = RingBuffer::with_defaults();
        let b = RingBuffer::with_defaults();
        assert_ne!(a.source_id(), b.source_id());
        assert_eq!(
            SourceId::parse_hex(&a.source_id().to_hex()),
            Ok(a.source_id())
        );
        assert!(SourceId::parse_hex("00000000000000000000000000000000").is_err());
        assert!(SourceId::parse_hex("abc").is_err());

        let pushed = a.push_next(make_test_gop(1, 0, 1000));
        assert_eq!(pushed.source_id, a.source_id());
        let snapshot = a.snapshot_seq_range(0, 0).unwrap();
        assert_eq!(snapshot.entries[0].source_id, a.source_id());
        let (observed, live_generation) = a.observe_seq(0).unwrap().unwrap();
        assert_eq!(observed.source_id, a.source_id());
        assert_eq!(observed.generation, live_generation);
        assert_eq!(
            observed.frame_bounds,
            Some(FrameBounds {
                first_ms: 0,
                last_ms: 0,
                picture_end_ms: 0,
                sound_end_ms: 0
            })
        );
    }

    #[test]
    fn shared_observation_pins_only_the_observed_row_and_fences_misses() {
        let ring = RingBuffer::with_defaults();
        let seq = push(&ring, 12, 0, 1000);
        let (a, generation) = ring.observe_shared_seq_fenced(seq).unwrap();
        let b = ring.observe_shared_seq_fenced(seq).unwrap().0.unwrap();
        assert!(Arc::ptr_eq(&a.unwrap().payload, &b.payload));
        ring.clear();
        let (missing, next) = ring.observe_shared_seq_fenced(seq).unwrap();
        assert!(missing.is_none());
        assert_ne!(generation, next);
        assert_eq!(b.payload.gop.total_size(), 12);
    }

    #[test]
    fn observe_seq_reports_row_generation_and_live_generation_from_one_guard() {
        let buffer = RingBuffer::with_defaults();
        buffer.push_next(make_test_gop(1, 0, 1000));
        buffer.clear_and_reseed(0);
        assert_eq!(buffer.observe_seq(0).unwrap().map(|_| ()), None);
        buffer.push_next(make_test_gop(1, 1000, 1000));
        let (observed, live_generation) = buffer.observe_seq(1).unwrap().unwrap();
        assert_eq!(observed.generation, 1);
        assert_eq!(live_generation, 1);
    }

    #[test]
    fn observe_seq_audio_copies_only_audio_frames_and_measures_frame_bounds() {
        let buffer = RingBuffer::with_defaults();
        let mut gop = make_test_gop(4096, 1000, 1000);
        gop.frames.push(MediaFrame {
            data: vec![7; 8],
            timestamp_ms: 1005,
            is_video: false,
        });
        gop.frames.push(MediaFrame {
            data: vec![7; 8],
            timestamp_ms: 2020,
            is_video: false,
        });
        buffer.push_next(gop);
        let (observed, _) = buffer.observe_seq_audio(0).unwrap().unwrap();
        assert_eq!(observed.payload.len(), 2);
        assert!(observed.payload.iter().all(|frame| !frame.is_video));
        assert_eq!(
            observed.frame_bounds,
            Some(FrameBounds {
                first_ms: 1000,
                last_ms: 2020,
                picture_end_ms: 1000,
                sound_end_ms: 3035
            })
        );
    }

    #[test]
    fn push_returns_evidence_under_zero_and_small_duration_caps() {
        for max_duration in [Duration::ZERO, Duration::from_millis(1)] {
            let buffer = RingBuffer::new(BufferConfig {
                max_duration,
                max_memory_bytes: usize::MAX,
            });
            let first = buffer.push_next(make_test_gop(1, 0, 2));
            let second = buffer.push_next(make_test_gop(1, 2, 2));
            assert_eq!(first.seq, 0);
            assert_eq!(second.seq, 1);
            assert_eq!(first.generation, second.generation);
            assert!(buffer.is_empty());
        }
    }

    #[test]
    fn push_returns_evidence_when_memory_cap_evicts_just_pushed_item() {
        let buffer = RingBuffer::new(BufferConfig {
            max_duration: Duration::from_secs(60),
            max_memory_bytes: 4,
        });
        let pushed = buffer.push_next(make_test_gop(8, 0, 1));

        assert_eq!(pushed.seq, 0);
        assert_eq!(pushed.generation, 0);
        assert_eq!(pushed.epoch_id, 0);
        assert!(buffer.is_empty());
        assert_eq!(buffer.memory_usage(), 0);
    }

    #[test]
    fn test_rewind() {
        let buffer = RingBuffer::with_defaults();
        for i in 0..5 {
            push(&buffer, 1000, i * 2000, 2000);
        }
        let removed = buffer.rewind(Duration::from_secs(5));
        assert!(removed >= Duration::from_secs(4));
        assert!(buffer.len() < 5);
    }

    #[test]
    fn test_rewind_all() {
        let buffer = RingBuffer::with_defaults();
        push(&buffer, 1000, 0, 2000);
        push(&buffer, 1000, 2000, 2000);
        assert_eq!(
            buffer.rewind(Duration::from_secs(100)),
            Duration::from_secs(4)
        );
        assert!(buffer.is_empty());
    }

    #[test]
    fn test_clear_preserves_next_sequence() {
        let buffer = RingBuffer::with_defaults();
        push(&buffer, 1000, 0, 2000);
        push(&buffer, 1000, 2000, 2000);
        let generation = buffer.ingest_generation();
        buffer.clear();
        assert_eq!(buffer.ingest_generation(), generation + 1);
        assert!(buffer.is_empty());
        assert_eq!(buffer.memory_usage(), 0);
        assert_eq!(buffer.duration(), Duration::ZERO);
        assert_eq!(push(&buffer, 1, 3000, 1000), 2);
    }

    #[test]
    fn reseed_is_forward_only() {
        let buffer = RingBuffer::with_defaults();
        assert_eq!(buffer.reseed_next(10), 10);
        assert_eq!(buffer.reseed_next(3), 10);
        assert_eq!(push(&buffer, 1, 0, 1000), 10);
    }

    #[test]
    fn test_get_kept_gops() {
        let buffer = RingBuffer::with_defaults();
        push(&buffer, 100, 0, 2000);
        push(&buffer, 200, 2000, 2000);
        push(&buffer, 300, 4000, 2000);
        let gops = buffer.get_kept_gops();
        assert_eq!(
            gops.iter().map(Gop::total_size).collect::<Vec<_>>(),
            vec![100, 200, 300]
        );
    }

    #[test]
    fn rewind_then_push_preserves_explicit_seq_holes() {
        let buffer = RingBuffer::with_defaults();
        buffer.reseed_next(10);
        for seq in 10..15 {
            assert_eq!(push(&buffer, seq as usize, seq * 1000, 1000), seq);
        }
        assert_eq!(
            buffer.rewind(Duration::from_secs(2)),
            Duration::from_secs(2)
        );
        assert_eq!(push(&buffer, 150, 15_000, 1000), 15);
        assert_eq!(push(&buffer, 160, 16_000, 1000), 16);
        assert_eq!(
            buffer
                .collect_seq_range(11, 16)
                .iter()
                .map(|item| item.seq)
                .collect::<Vec<_>>(),
            vec![11, 12, 15, 16]
        );
    }

    #[test]
    fn rewind_to_index_then_push_preserves_explicit_seq_holes() {
        let buffer = RingBuffer::with_defaults();
        buffer.reseed_next(20);
        for seq in 20..25 {
            assert_eq!(push(&buffer, seq as usize, seq * 1000, 1000), seq);
        }
        assert_eq!(buffer.rewind_to_index(3), Duration::from_secs(2));
        assert_eq!(push(&buffer, 250, 25_000, 1000), 25);
        assert_eq!(push(&buffer, 260, 26_000, 1000), 26);
        assert_eq!(buffer.seq_bounds(), Some((20, 26)));
    }

    #[test]
    fn rewind_to_seq_survives_front_eviction_after_selection() {
        let buffer = RingBuffer::new(BufferConfig {
            max_duration: Duration::from_secs(3),
            max_memory_bytes: usize::MAX,
        });
        buffer.reseed_next(10);
        for seq in 10..=12 {
            push(&buffer, 100, seq * 1_000, 1_000);
        }
        let selected_seq = buffer.get_gop_summaries()[1].seq;
        push(&buffer, 100, 13_000, 1_000);
        assert_eq!(buffer.seq_bounds(), Some((11, 13)));
        assert_eq!(
            buffer.rewind_to_seq(selected_seq),
            Ok(Duration::from_secs(2))
        );
        assert_eq!(buffer.seq_bounds(), Some((11, 11)));
        assert!(buffer.rewind_to_seq(12).is_err());
    }

    #[test]
    fn eviction_preserves_survivor_sequence_identity() {
        let buffer = RingBuffer::new(BufferConfig {
            max_duration: Duration::from_secs(3),
            max_memory_bytes: usize::MAX,
        });
        buffer.reseed_next(30);
        for seq in 30..36 {
            push(&buffer, seq as usize, seq * 1000, 1000);
        }
        assert_eq!(buffer.seq_bounds(), Some((33, 35)));
        assert!(buffer.get_gop_by_seq(32).is_none());
        assert_eq!(buffer.get_gop_by_seq(33).unwrap().total_size(), 33);
    }

    #[test]
    fn changed_header_pair_creates_one_new_epoch_at_next_gop() {
        let buffer = RingBuffer::with_defaults();
        buffer.set_avc_sequence_header(vec![1, 2]);
        buffer.set_aac_sequence_header(vec![3, 4]);
        assert_eq!(push(&buffer, 1, 0, 1000), 0);
        assert_eq!(buffer.ingest_evidence(0).unwrap().epoch_id, 0);

        buffer.set_avc_sequence_header(vec![5, 6]);
        buffer.set_aac_sequence_header(vec![7, 8]);
        assert_eq!(push(&buffer, 1, 1000, 1000), 1);
        assert_eq!(buffer.ingest_evidence(1).unwrap().epoch_id, 1);
        assert_eq!(buffer.codec_epochs().len(), 2);
        assert_eq!(buffer.epoch_ids_for_seq_range(0, 1), vec![0, 1]);
        assert_eq!(
            buffer.codec_headers_for_epoch(1),
            Some((Some(vec![5, 6]), Some(vec![7, 8])))
        );
    }

    #[test]
    fn delayed_aac_completes_epoch_zero_without_new_identity() {
        let buffer = RingBuffer::with_defaults();
        buffer.set_avc_sequence_header(vec![1, 2]);
        push(&buffer, 1, 0, 1000);
        assert_eq!(buffer.codec_epochs().len(), 1);
        assert_eq!(buffer.codec_headers_for_epoch(0).unwrap().1, None);

        buffer.set_aac_sequence_header(vec![3, 4]);
        assert_eq!(buffer.codec_epochs().len(), 1);
        assert_eq!(
            buffer.codec_headers_for_epoch(0),
            Some((Some(vec![1, 2]), Some(vec![3, 4])))
        );
    }

    #[test]
    fn delayed_aac_completes_established_and_pending_avc_epochs() {
        let buffer = RingBuffer::with_defaults();
        buffer.set_avc_sequence_header(vec![1]);
        push(&buffer, 1, 0, 1_000);
        buffer.set_avc_sequence_header(vec![2]);
        buffer.set_aac_sequence_header(vec![3]);

        assert_eq!(
            buffer.codec_headers_for_epoch(0),
            Some((Some(vec![1]), Some(vec![3])))
        );
        let pushed = buffer.push_next(make_test_gop(1, 1_000, 1_000));
        assert_eq!(pushed.epoch_id, 1);
        assert_eq!(
            buffer.codec_headers_for_epoch(1),
            Some((Some(vec![2]), Some(vec![3])))
        );
    }

    #[test]
    fn delayed_avc_completes_established_and_pending_aac_epochs() {
        let buffer = RingBuffer::with_defaults();
        buffer.set_aac_sequence_header(vec![1]);
        push(&buffer, 1, 0, 1_000);
        buffer.set_aac_sequence_header(vec![2]);
        buffer.set_avc_sequence_header(vec![3]);

        assert_eq!(
            buffer.codec_headers_for_epoch(0),
            Some((Some(vec![3]), Some(vec![1])))
        );
        let pushed = buffer.push_next(make_test_gop(1, 1_000, 1_000));
        assert_eq!(pushed.epoch_id, 1);
        assert_eq!(
            buffer.codec_headers_for_epoch(1),
            Some((Some(vec![3]), Some(vec![2])))
        );
    }

    #[test]
    fn reconnect_with_identical_headers_keeps_epoch_zero() {
        let buffer = RingBuffer::with_defaults();
        for _ in 0..2 {
            buffer.set_avc_sequence_header(vec![1, 2]);
            buffer.set_aac_sequence_header(vec![3, 4]);
            push(&buffer, 1, 0, 1000);
        }
        assert_eq!(buffer.codec_epochs().len(), 1);
        assert_eq!(buffer.epoch_ids_for_seq_range(0, 1), vec![0]);
    }

    /// A new recording begins with its codec header, some relays send it with time 0, and some
    /// senders close with an end mark. None of them is a picture.
    #[test]
    fn headers_and_end_marks_are_neither_shown_nor_counted_nor_measured() {
        let frame = |data: Vec<u8>, timestamp_ms, is_video| MediaFrame {
            data,
            timestamp_ms,
            is_video,
        };
        let mut gop = make_test_gop(0, 5_000, 1_000);
        gop.frames = vec![
            frame(vec![0x17, 0, 0, 0, 0], 0, true),
            frame(vec![0xAF, 0, 1], 0, false),
            frame(vec![0x17, 1, 0, 0, 0, 9], 5_000, true),
            frame(vec![0xAF, 1, 7], 5_010, false),
            frame(vec![0x27, 1, 0, 0, 0, 8], 5_500, true),
            frame(vec![0x17, 2, 0, 0, 0], 9_000, true),
        ];
        let buffer = RingBuffer::with_defaults();
        buffer.push_next(gop);
        assert_eq!(buffer.get_keyframe_data(5_000).unwrap()[5], 9);
        let summary = &buffer.get_gop_summaries()[0];
        assert_eq!((summary.video_frames, summary.audio_frames), (2, 1));
        let (observed, _) = buffer.observe_seq(0).unwrap().unwrap();
        assert_eq!(
            observed.frame_bounds,
            Some(FrameBounds {
                first_ms: 5_000,
                last_ms: 5_500,
                picture_end_ms: 6_000,
                sound_end_ms: 5_010
            })
        );
    }
}
