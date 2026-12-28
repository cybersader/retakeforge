//! Pilot history has no archive fallback. The only possible source is a locked DVR view.
use super::playhead::Target;
use super::wire::{self, Plan, ReadError, StagePlan, StageRow};
use super::{walk_back_to_delay, DelayLockState, DelaySession, GopEntry};
use crate::buffer::{CodecEpoch, SequencedGop, SourceId};
use crate::rtmp::dvr::{self, View, MAX_BYTES, MAX_MS, MAX_PENDING, MAX_ROWS, MAX_STAGE_GOP_MS};
pub use crate::rtmp::dvr::{Clock, MonoMs, RowEvidence};
use crate::stitcher::fmp4::stage;
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use ReadError::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct ContinuityFence {
    #[serde(deserialize_with = "wire::source")]
    pub source_id: SourceId,
    #[serde(with = "wire::decimal")]
    pub ring_generation: u64,
    #[serde(with = "wire::decimal")]
    pub publisher_epoch: u64,
    #[serde(with = "wire::decimal")]
    pub codec_epoch: u64,
}
wire::object_only!(ContinuityFence);
impl ContinuityFence {
    /// Names one uninterrupted run of a source. After a restart the same times mean other footage.
    /// The app writes it the same way, see `streamRun` in delaySave.ts.
    pub fn run(&self) -> String {
        format!(
            "{}:{}:{}",
            self.ring_generation, self.publisher_epoch, self.codec_epoch
        )
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct StreamAxis {
    #[serde(deserialize_with = "wire::station")]
    pub station_id: String,
    #[serde(deserialize_with = "wire::session")]
    pub session_id: String,
    pub fence: ContinuityFence,
}
wire::object_only!(StreamAxis);
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", try_from = "RangeFields")]
pub struct StreamRange {
    pub axis: StreamAxis,
    pub start_ms: u64,
    pub end_ms: u64,
}
wire::object_only!(StreamRange);
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RangeFields {
    axis: StreamAxis,
    #[serde(deserialize_with = "wire::ms")]
    start_ms: u64,
    #[serde(deserialize_with = "wire::ms")]
    end_ms: u64,
}
impl TryFrom<RangeFields> for StreamRange {
    type Error = &'static str;
    fn try_from(r: RangeFields) -> Result<Self, Self::Error> {
        if r.start_ms >= r.end_ms {
            return Err("empty range");
        }
        Ok(Self {
            axis: r.axis,
            start_ms: r.start_ms,
            end_ms: r.end_ms,
        })
    }
}

#[derive(Clone)]
pub(super) struct ScopedReadPlan {
    pub target: Target,
    pub dto: Plan,
    pub init: CodecEpoch,
    pub evidence: Vec<RowEvidence>,
}
pub(super) struct ReadBudget {
    pub seq: u64,
    pub max_bytes: usize,
}
pub(super) struct OwnedBatch {
    pub row: Arc<SequencedGop>,
    _permit: OwnedSemaphorePermit,
}
pub(super) fn validate_row_frames(
    row: &SequencedGop,
    proof: &RowEvidence,
    init: &CodecEpoch,
) -> Result<(), ReadError> {
    let (Some(avc), Some(aac)) = init.header_bytes().ok_or(MissingInit)? else {
        return Err(MissingInit);
    };
    if CodecEpoch::from_headers(0, Some(&avc), Some(&aac)) != *init {
        return Err(CodecChanged);
    }
    let avc = dvr::avc_config(&avc).ok_or(InvalidMedia)?;
    let aac = dvr::aac_config(&aac).ok_or(InvalidMedia)?;
    let mut video = proof.video_ms.iter();
    let mut audio = proof.audio_ms.iter();
    for frame in &row.gop.frames {
        let ms = if frame.is_video {
            let first = video.len() == proof.video_ms.len();
            if dvr::avc_sample(&frame.data, &avc)? != first {
                return Err(InvalidMedia);
            }
            video.next()
        } else {
            dvr::aac_sample(&frame.data, aac)?;
            audio.next()
        };
        if ms.map(|t| *t as u32) != Some(frame.timestamp_ms) {
            return Err(InvalidMedia);
        }
    }
    if video.len() != 0 || audio.len() != 0 {
        return Err(InvalidMedia);
    }
    Ok(())
}

impl OwnedBatch {
    /// Lengths, contents and hashes are checked outside registry/head/ring locks.
    pub fn validate(&self, plan: &ScopedReadPlan) -> Result<(), ReadError> {
        let proof = plan.proof(self.row.seq)?;
        validate_row_frames(&self.row, proof, &plan.init)
    }
}

pub(super) trait History {
    fn coverage(&self, axis: &StreamAxis) -> Result<Coverage, ReadError>;
    fn try_acquire(
        &self,
        plan: &ScopedReadPlan,
        budget: ReadBudget,
    ) -> Result<OwnedBatch, ReadError>;
    fn confirm(&self, plan: &ScopedReadPlan, seq: u64) -> Result<(), ReadError>;
}
/// A short-lived transaction. The guard is retained through publication or final handoff.
pub(super) struct LiveHistory<'a> {
    pub view: View<'a>,
    pub target: &'a Target,
    pub media: &'a Arc<Semaphore>,
}
impl LiveHistory<'_> {
    pub fn axis(&self) -> StreamAxis {
        StreamAxis {
            station_id: self.target.station_id.clone(),
            session_id: self.target.session_id.clone(),
            fence: ContinuityFence {
                source_id: self.view.source(),
                ring_generation: self.view.generation(),
                publisher_epoch: self.view.publisher_epoch(),
                codec_epoch: self.view.codec_epoch(),
            },
        }
    }
    pub(super) fn check(&self, axis: &StreamAxis) -> Result<(), ReadError> {
        let live = self.axis();
        if live.station_id != axis.station_id
            || live.session_id != axis.session_id
            || live.fence.source_id != axis.fence.source_id
        {
            return Err(SourceChanged);
        }
        if live.fence.ring_generation != axis.fence.ring_generation {
            return Err(self.view.last_break().unwrap_or(Cleared));
        }
        if live.fence.publisher_epoch != axis.fence.publisher_epoch {
            return Err(PublisherChanged);
        }
        if live.fence.codec_epoch != axis.fence.codec_epoch {
            return Err(CodecChanged);
        }
        Ok(())
    }
    pub(super) fn fresh_edge(&self) -> Result<u64, ReadError> {
        let (edge, arrived) = self.view.edge().ok_or(SignalLost)?;
        if self.view.now.checked_sub(arrived).ok_or(Unavailable)? > 250 {
            return Err(SignalLost);
        }
        Ok(edge)
    }
    pub(super) fn acquire_reserved(
        &self,
        plan: &ScopedReadPlan,
        seq: u64,
        permit: OwnedSemaphorePermit,
    ) -> Result<OwnedBatch, ReadError> {
        if plan.proof(seq)?.size > MAX_PENDING {
            return Err(Limit);
        }
        Ok(OwnedBatch {
            row: self.observe(plan, seq)?,
            _permit: permit,
        })
    }
    fn observe(&self, plan: &ScopedReadPlan, seq: u64) -> Result<Arc<SequencedGop>, ReadError> {
        if &plan.target != self.target {
            return Err(SourceChanged);
        }
        if self.view.now >= plan.dto.expires_node_ms {
            return Err(Expired);
        }
        self.check(&plan.dto.range.axis)?;
        if plan.dto.stage.is_some() {
            self.fresh_edge()?;
        }
        let proof = plan.proof(seq)?;
        self.view.observe(proof, &plan.init)
    }
}
impl History for LiveHistory<'_> {
    fn coverage(&self, axis: &StreamAxis) -> Result<Coverage, ReadError> {
        self.check(axis)?;
        let rows = self.view.snapshot()?;
        let coverage = Coverage::measure(axis, rows, self.view.edge())?;
        if coverage.bytes != self.view.bytes() {
            return Err(InvalidMedia);
        }
        Ok(coverage)
    }
    fn try_acquire(
        &self,
        plan: &ScopedReadPlan,
        budget: ReadBudget,
    ) -> Result<OwnedBatch, ReadError> {
        if plan.proof(budget.seq)?.size > budget.max_bytes.min(MAX_PENDING) {
            return Err(Limit);
        }
        let permit = self
            .media
            .clone()
            .try_acquire_owned()
            .map_err(|_| Unavailable)?;
        self.acquire_reserved(plan, budget.seq, permit)
    }
    fn confirm(&self, plan: &ScopedReadPlan, seq: u64) -> Result<(), ReadError> {
        self.observe(plan, seq).map(drop)
    }
}
impl ScopedReadPlan {
    pub(super) fn proof(&self, seq: u64) -> Result<&RowEvidence, ReadError> {
        let p = &self.dto;
        let index: usize = seq
            .checked_sub(p.first_seq)
            .ok_or(InvalidMedia)?
            .try_into()
            .map_err(|_| InvalidMedia)?;
        let proof = self.evidence.get(index).ok_or(InvalidMedia)?;
        if seq != proof.row.seq || seq > p.last_seq {
            return Err(InvalidMedia);
        }
        if let Some(stage) = &p.stage {
            let row = stage.rows.get(index).ok_or(InvalidMedia)?;
            if row.seq != seq
                || row.video_pts_ms != proof.video_ms
                || Some(&row.a_start_ms) != proof.audio_ms.first()
                || row.v_end_ms != proof.next_video_ms
                || row.a_end_ms != proof.next_audio_ms
            {
                return Err(InvalidMedia);
            }
        } else if self.evidence.len() != 1
            || seq != p.target_seq
            || seq != p.last_seq
            || p.range.start_ms != p.planned_target_ms
            || proof.row.pts.as_millis() != u128::from(p.range.start_ms)
            || proof.next_video_ms != p.range.end_ms
        {
            return Err(InvalidMedia);
        }
        if self.init.avc_sha256.as_ref() != Some(&p.avc_sha256)
            || self.init.aac_sha256.as_ref() != Some(&p.aac_sha256)
            || self.init.pair_sha256 != p.pair_sha256
        {
            return Err(CodecChanged);
        }
        Ok(proof)
    }
}

pub(super) struct Coverage {
    axis: StreamAxis,
    pub rows: Vec<Arc<RowEvidence>>,
    pub completed_start_ms: Option<u64>,
    pub edge: Option<(u64, MonoMs)>,
    pub depth_ms: u64,
    pub duration_ms: u64,
    pub bytes: usize,
    pub peak_bps: u64,
    pub boundary_ms: u64,
    pub limits: (u64, usize, usize),
}
impl Coverage {
    pub fn measure(
        axis: &StreamAxis,
        rows: Vec<Arc<RowEvidence>>,
        edge: Option<(u64, MonoMs)>,
    ) -> Result<Self, ReadError> {
        let mut c = Self {
            axis: axis.clone(),
            rows,
            completed_start_ms: None,
            edge,
            depth_ms: 0,
            duration_ms: 0,
            bytes: 0,
            peak_bps: 0,
            boundary_ms: 0,
            limits: (MAX_MS, MAX_BYTES, MAX_ROWS),
        };
        let mut previous: Option<&RowEvidence> = None;
        for proof in &c.rows {
            let row = proof.row;
            if row.source_id != axis.fence.source_id {
                return Err(SourceChanged);
            }
            if row.generation != axis.fence.ring_generation {
                return Err(Cleared);
            }
            if row.epoch_id != 0 {
                return Err(CodecChanged);
            }
            let start = u64::try_from(row.pts.as_millis()).map_err(|_| Limit)?;
            let span = u64::try_from(row.duration.as_millis()).map_err(|_| Limit)?;
            if span == 0
                || span > 2000
                || start.checked_add(span) != Some(proof.next_video_ms)
                || proof.next_audio_ms < proof.next_video_ms
                || !proof.idr
                || proof.video_ms.first() != Some(&start)
                || proof.size == 0
                || proof.size > MAX_PENDING
            {
                return Err(InvalidMedia);
            }
            for track in [&proof.video_ms, &proof.audio_ms] {
                if track.is_empty()
                    || track
                        .iter()
                        .any(|ms| *ms < start || *ms >= proof.next_video_ms)
                    || track.windows(2).any(|p| p[0] >= p[1])
                {
                    return Err(Gap);
                }
            }
            if let Some(older) = previous {
                if older.row.seq.checked_add(1) != Some(row.seq)
                    || older.next_video_ms != start
                    || proof.audio_ms.first() != Some(&older.next_audio_ms)
                {
                    return Err(Gap);
                }
                c.depth_ms += older.row.duration.as_millis() as u64;
            }
            c.completed_start_ms = Some(start);
            c.duration_ms += span;
            c.bytes += proof.size;
            c.peak_bps = c.peak_bps.max(proof.size as u64 * 8000 / span);
            c.boundary_ms = c.boundary_ms.max(stage::even_ms(proof));
            previous = Some(proof);
        }
        if c.duration_ms > c.limits.0 || c.bytes > c.limits.1 || c.rows.len() > c.limits.2 {
            return Err(Limit);
        }
        if previous.is_some_and(|p| edge.is_none_or(|(e, _)| e < p.next_video_ms)) {
            return Err(Gap);
        }
        Ok(c)
    }
    pub fn select(&self, delay: &mut DelaySession) -> Result<Option<&RowEvidence>, ReadError> {
        self.select_at(delay, delay.configured_delay_ms())
    }
    fn select_at(
        &self,
        delay: &mut DelaySession,
        distance: u64,
    ) -> Result<Option<&RowEvidence>, ReadError> {
        let mut weight = 0;
        let entries: Vec<_> = self
            .rows
            .iter()
            .map(|proof| {
                let entry = GopEntry {
                    seq: proof.row.seq,
                    pts_ms: proof.row.pts.as_millis() as u64,
                    duration_ms: weight,
                };
                weight = proof.row.duration.as_millis() as u64;
                entry
            })
            .collect();
        let result = delay.observe(walk_back_to_delay(&entries, distance));
        match result.state {
            DelayLockState::WarmingUp => Ok(None),
            DelayLockState::Resyncing => Err(Gap),
            DelayLockState::Locked => self
                .rows
                .iter()
                .find(|r| r.row.seq == result.target_seq)
                .map(|r| Some(r.as_ref()))
                .ok_or(Gap),
        }
    }
}
impl LiveHistory<'_> {
    pub fn plan(&self, id: u64, row: &RowEvidence) -> Result<ScopedReadPlan, ReadError> {
        let init = self.view.init().ok_or(MissingInit)?.clone();
        let start = row.row.pts.as_millis() as u64;
        let seq = row.row.seq;
        let expires = self
            .view
            .now
            .checked_add(1000)
            .filter(|v| *v < (1 << 53))
            .ok_or(Limit)?;
        let dto = Plan {
            plan_id: id,
            range: StreamRange {
                axis: self.axis(),
                start_ms: start,
                end_ms: row.next_video_ms,
            },
            first_seq: seq,
            target_seq: seq,
            last_seq: seq,
            planned_target_ms: start,
            expires_node_ms: expires,
            avc_sha256: init.avc_sha256.clone().ok_or(MissingInit)?,
            aac_sha256: init.aac_sha256.clone().ok_or(MissingInit)?,
            pair_sha256: init.pair_sha256.clone(),
            stage: None,
        };
        let plan = ScopedReadPlan {
            target: self.target.clone(),
            dto,
            init,
            evidence: vec![row.clone()],
        };
        self.confirm(&plan, seq)?;
        Ok(plan)
    }
}

/// A decoder epoch outlives both individual grants and ring eviction of its first row.
#[derive(Clone, Copy)]
pub(super) struct Decoder {
    pub first_seq: u64,
    pub origin_ms: u64,
}

impl Coverage {
    // Only narrow an already verified ring. The byte witness covers the entire view.
    pub fn since(mut self, seq: u64) -> Result<Self, ReadError> {
        let first = self
            .rows
            .iter()
            .position(|r| r.row.seq == seq)
            .ok_or(Evicted)?;
        if first == 0 {
            return Ok(self);
        }
        Self::measure(&self.axis, self.rows.split_off(first), self.edge)
    }
    /// Only the video after the newest interval that Live Delay cannot play. Without this, one bad
    /// moment would stop Live Delay until it left the whole buffer. `None` means that the newest
    /// interval is bad and the delay is not full yet, so there is time to wait for better video.
    pub fn after_fault(self, required: u64) -> Result<Option<Self>, ReadError> {
        let fault = |row: &RowEvidence| {
            if stage::even_ms(row) > MAX_STAGE_GOP_MS {
                return Some(Limit);
            }
            stage::playable(row).err()
        };
        let Some(bad) = self.rows.iter().rposition(|r| fault(r).is_some()) else {
            return Ok(Some(self));
        };
        if let Some(next) = self.rows.get(bad + 1) {
            let seq = next.row.seq;
            return self.since(seq).map(Some);
        }
        // Limit tells the viewer that the source settings do not fit. One interval cannot prove that.
        let before = bad.checked_sub(1).and_then(|i| fault(&self.rows[i]));
        if (fault(&self.rows[bad]), before) == (Some(Limit), Some(Limit)) {
            return Err(Limit);
        }
        if self.duration_ms < required {
            return Ok(None);
        }
        Err(InvalidMedia)
    }
    pub fn stage_fits(&self, required: u64) -> Result<(), ReadError> {
        self.fits(required, self.limits.1)
    }
    /// Whether the buffer can hold this delay and what a player needs beside it, at the bitrate so far.
    pub fn delay_fits(&self, delay_ms: u64) -> bool {
        self.stage_fits(Self::required(delay_ms)).is_ok()
    }
    fn required(delay_ms: u64) -> u64 {
        (super::required_buffer_seconds_for_delay(delay_ms) + 1) * 1000
    }
    fn fits(&self, required: u64, max_bytes: usize) -> Result<(), ReadError> {
        // The completed suffix must fit at the measured peak, not just at the
        // configured bitrate. Reserve a boundary even for a full rolling ring.
        if required > self.limits.0
            || self.boundary_ms > MAX_STAGE_GOP_MS
            || self.peak_bps * required > max_bytes as u64 * 8000
            || self.rows.len() as u64 * required > self.limits.2 as u64 * self.duration_ms
        {
            return Err(Limit);
        }
        // A fractional final GOP cannot survive eviction. Project each measured
        // size with its own span, not the largest size with an unrelated span.
        let max_rows = self.limits.2;
        for gop in &self.rows {
            let span = gop.row.duration.as_millis() as u64; // Validated nonzero by measure.
            let max_whole_gops = max_rows.min(max_bytes / gop.size);
            if required.div_ceil(span) > max_whole_gops as u64 {
                return Err(Limit);
            }
        }
        Ok(())
    }
    /// The longest delay up to `most` that the buffer holds at the bitrate so far. A fifth of its bytes stays free,
    /// because the bitrate can still rise. `None` if it is less than the shortest delay.
    pub fn longest_delay(&self, most: u64) -> Option<u64> {
        let bytes = self.limits.1 / 5 * 4;
        (super::MIN_PLAY_MS..=most)
            .rev()
            .step_by(100)
            .find(|&ms| self.fits(Self::required(ms), bytes).is_ok())
    }
    pub fn stage_timing(&self) -> Result<(), ReadError> {
        for row in self.rows.iter().rev() {
            stage::playable(row)?;
        }
        Ok(())
    }
    pub fn stage_admitted(&self, required: u64) -> Result<bool, ReadError> {
        self.stage_fits(required)?;
        if self.duration_ms < required {
            return Ok(false);
        }
        self.stage_timing()?;
        Ok(true)
    }
}
impl LiveHistory<'_> {
    pub fn stage_plan(
        &self,
        id: u64,
        coverage: &Coverage,
        delay: &mut DelaySession,
        decoder: &mut Option<Decoder>,
    ) -> Result<ScopedReadPlan, ReadError> {
        let t = self
            .fresh_edge()?
            .checked_sub(delay.configured_delay_ms())
            .ok_or(Gap)?;
        let distance = coverage
            .completed_start_ms
            .ok_or(Gap)?
            .checked_sub(t)
            .ok_or(Gap)?;
        let target = coverage.select_at(delay, distance)?.ok_or(Gap)?;
        let index = coverage
            .rows
            .iter()
            .position(|r| r.row.seq == target.row.seq)
            .ok_or(Gap)?;
        let first = index.checked_sub(1).ok_or(Gap)?;
        let mut plan = self.plan(id, target)?;
        let evidence: Vec<_> = coverage.rows[first..]
            .iter()
            .take_while(|r| r.next_video_ms <= t + 4000 && r.next_audio_ms <= t + 4000)
            .map(|r| r.as_ref().clone())
            .collect();
        let start = evidence.first().ok_or(Gap)?;
        let end = evidence.last().ok_or(Gap)?;
        if end.next_video_ms.min(end.next_audio_ms) < t + 2000 || evidence.len() > 12 {
            return Err(Gap);
        }
        let first_ms = start.video_ms[0].min(start.audio_ms[0]);
        let base = decoder.unwrap_or(Decoder {
            first_seq: start.row.seq,
            origin_ms: first_ms,
        });
        let mut rows = Vec::with_capacity(evidence.len());
        for r in &evidence {
            let seq = r.row.seq;
            let n = seq
                .checked_sub(base.first_seq)
                .and_then(|v| v.checked_add(1))
                .and_then(|v| u32::try_from(v).ok())
                .ok_or(Limit)?;
            rows.push(StageRow {
                seq,
                n,
                v_start_ms: r.video_ms[0],
                v_end_ms: r.next_video_ms,
                a_start_ms: r.audio_ms[0],
                a_end_ms: r.next_audio_ms,
                video_pts_ms: r.video_ms.clone(),
            });
        }
        // The feed already validated the exact pair. Read just the prefix for
        // the MIME announcement; full header verification happens off-lock.
        let prefix = |header: &Option<String>, len| {
            base64::engine::general_purpose::STANDARD
                .decode(
                    header
                        .as_ref()
                        .and_then(|s| s.get(..len))
                        .ok_or(MissingInit)?,
                )
                .map_err(|_| InvalidMedia)
        };
        let avc = prefix(&plan.init.avc_b64, 12)?;
        if avc.len() != 9 || !prefix(&plan.init.aac_b64, 8)?.starts_with(&[0xaf, 0, 0x11, 0x90]) {
            return Err(InvalidMedia);
        }
        let dto = &mut plan.dto;
        dto.range.start_ms = first_ms;
        dto.range.end_ms = end.next_video_ms.max(end.next_audio_ms);
        dto.first_seq = start.row.seq;
        dto.last_seq = end.row.seq;
        dto.planned_target_ms = t;
        dto.stage = Some(StagePlan {
            origin_ms: base.origin_ms,
            video_codec: format!("avc1.{:02X}{:02X}{:02X}", avc[6], avc[7], avc[8]),
            audio_codec: "mp4a.40.2".into(),
            rows,
        });
        plan.evidence = evidence;
        for r in &plan.evidence {
            self.confirm(&plan, r.row.seq)?;
        }
        *decoder = Some(base);
        Ok(plan)
    }
}

pub(super) struct ScopedIdr {
    pub scope: StreamAxis,
    pub seq: u64,
}
pub(super) trait PreviewSink {
    fn try_offer(&self, idr: &ScopedIdr);
    fn invalidate(&self, scope: &StreamAxis, epoch: u64);
}
pub(super) struct NoPreview;
impl PreviewSink for NoPreview {
    fn try_offer(&self, idr: &ScopedIdr) {
        let _ = (&idr.scope, idr.seq);
    }
    fn invalidate(&self, _: &StreamAxis, _: u64) {}
}
