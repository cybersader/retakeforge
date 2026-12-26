//! Temporary replay grants. The wall limits bytes on both tracks, not just the displayed PTS.
use super::fenced::{
    Coverage, Decoder, History, LiveHistory, RowEvidence, ScopedReadPlan, StreamAxis,
};
use super::wire::{Bounds, HistoryKey, ReadError, StagePlan, StageRow};
use crate::stitcher::fmp4::stage;
use base64::Engine;
use ReadError::*;

pub(super) struct ReplayCursor {
    pub axis: StreamAxis,
    base: Decoder,
    pending_since: Option<(u64, u64)>,
}

pub(super) struct Window {
    pub bounds: Bounds,
    coverage: Coverage,
}

fn end(row: &RowEvidence) -> u64 {
    row.next_video_ms.max(row.next_audio_ms)
}

impl LiveHistory<'_> {
    pub(super) fn wall(&self, delay_ms: u64) -> Result<u64, ReadError> {
        self.fresh_edge()?.checked_sub(delay_ms).ok_or(Gap)
    }

    pub(super) fn window(&self, axis: &StreamAxis, delay_ms: u64) -> Result<Window, ReadError> {
        let coverage = self.coverage(axis)?;
        let wall_ms = self.wall(delay_ms)?;
        if wall_ms > coverage.completed_start_ms.ok_or(Gap)? {
            return Err(Gap);
        }
        // Coverage proves consecutive, increasing boundaries on both tracks. Row zero
        // can be decoded as preroll, but it cannot itself be a replay target.
        let safe = &coverage.rows[1..];
        let count = safe.partition_point(|r| end(r) <= wall_ms);
        let safe = &safe[..count];
        let oldest_ms = safe.first().map_or(wall_ms, |r| r.video_ms[0]);
        let safe_end_ms = safe
            .last()
            .map_or(oldest_ms, |r| r.next_video_ms.min(r.next_audio_ms));
        let keys = safe
            .iter()
            .map(|r| HistoryKey {
                seq: r.row.seq,
                start_ms: r.video_ms[0],
                end_ms: r.next_video_ms,
            })
            .collect();
        Ok(Window {
            bounds: Bounds {
                axis: axis.clone(),
                wall_ms,
                oldest_ms,
                safe_end_ms,
                keys,
            },
            coverage,
        })
    }
}

impl Window {
    pub(super) fn clamp(mut self, floor: Option<u64>) -> Result<Self, ReadError> {
        if let Some(start) = floor {
            if start > self.bounds.wall_ms {
                return Err(Gap);
            }
            self.bounds.oldest_ms = self.bounds.oldest_ms.max(start);
            self.bounds.keys.retain(|k| k.start_ms >= start);
            self.bounds.safe_end_ms = self.bounds.safe_end_ms.max(self.bounds.oldest_ms);
        }
        Ok(self)
    }
    pub(super) fn cursor(&self) -> Result<ReplayCursor, ReadError> {
        let first = self.coverage.rows.first().ok_or(Gap)?;
        Ok(ReplayCursor {
            axis: self.bounds.axis.clone(),
            base: Decoder {
                first_seq: first.row.seq,
                origin_ms: first.video_ms[0].min(first.audio_ms[0]),
            },
            pending_since: None,
        })
    }

    pub(super) fn plan(
        &self,
        h: &LiveHistory<'_>,
        cursor: &mut ReplayCursor,
        id: u64,
        at: u64,
        seek: bool,
    ) -> Result<Option<ScopedReadPlan>, ReadError> {
        if at < self.bounds.oldest_ms {
            return Err(Evicted);
        }
        if at >= self.bounds.safe_end_ms {
            if seek && cursor.pending_since.is_some_and(|(dest, _)| dest != at) {
                cursor.pending_since = None;
            }
            let (_, since) = *cursor.pending_since.get_or_insert((at, h.view.now));
            if h.view.now.checked_sub(since).ok_or(Unavailable)? > 1500 {
                return Err(Expired);
            }
            return Ok(None);
        }
        let rows = &self.coverage.rows;
        let index = rows
            .partition_point(|r| r.video_ms[0] <= at)
            .checked_sub(1)
            .ok_or(Evicted)?;
        let first = index.checked_sub(1).ok_or(Evicted)?;
        let mut plan = h.plan(id, &rows[index])?;
        let limit = self.bounds.wall_ms.min(at.saturating_add(4000));
        let mut bytes = 0;
        let mut evidence = Vec::new();
        let mut stage_rows = Vec::new();
        for r in rows[first..].iter().take(12) {
            bytes += r.size;
            if end(r) > limit || bytes > 16 << 20 {
                break;
            }
            stage::playable(r)?;
            let seq = r.row.seq;
            let n = seq
                .checked_sub(cursor.base.first_seq)
                .and_then(|n| n.checked_add(1))
                .and_then(|n| u32::try_from(n).ok())
                .ok_or(Limit)?;
            stage_rows.push(StageRow {
                seq,
                n,
                v_start_ms: r.video_ms[0],
                v_end_ms: r.next_video_ms,
                a_start_ms: r.audio_ms[0],
                a_end_ms: r.next_audio_ms,
                video_pts_ms: r.video_ms.clone(),
            });
            evidence.push(r.as_ref().clone());
        }
        if evidence.len() < 2 {
            return Err(Gap);
        }
        let avc = base64::engine::general_purpose::STANDARD
            .decode(
                plan.init
                    .avc_b64
                    .as_ref()
                    .and_then(|s| s.get(..12))
                    .ok_or(MissingInit)?,
            )
            .map_err(|_| InvalidMedia)?;
        let aac = base64::engine::general_purpose::STANDARD
            .decode(
                plan.init
                    .aac_b64
                    .as_ref()
                    .and_then(|s| s.get(..8))
                    .ok_or(MissingInit)?,
            )
            .map_err(|_| InvalidMedia)?;
        if avc.len() != 9 || !aac.starts_with(&[0xaf, 0, 0x11, 0x90]) {
            return Err(InvalidMedia);
        }
        let last = evidence.last().ok_or(Gap)?;
        let dto = &mut plan.dto;
        dto.range.start_ms = evidence[0].video_ms[0].min(evidence[0].audio_ms[0]);
        dto.range.end_ms = end(last);
        dto.first_seq = evidence[0].row.seq;
        dto.last_seq = last.row.seq;
        dto.planned_target_ms = at;
        dto.stage = Some(StagePlan {
            origin_ms: cursor.base.origin_ms,
            video_codec: format!("avc1.{:02X}{:02X}{:02X}", avc[6], avc[7], avc[8]),
            audio_codec: "mp4a.40.2".into(),
            rows: stage_rows,
        });
        plan.evidence = evidence;
        for r in &plan.evidence {
            h.confirm(&plan, r.row.seq)?;
        }
        cursor.pending_since = None;
        Ok(Some(plan))
    }
}
