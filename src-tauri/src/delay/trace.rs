//! Per-reader metadata only. Nothing in this ledger is a media capability.
use super::wire::{EventKind, Presented, Reject, StageRow, TraceEvent, Track};
use super::DelaySession;
use std::collections::VecDeque;
use Reject::StalePlan;

#[derive(Clone, Default)]
struct Delivery {
    grants: VecDeque<(u64, u64)>, // (plan, first issuance for this track)
    bytes: u32,
    appended: Option<(u64, u64)>, // (append, issuance of the appended grant)
    removed: bool,
}
#[derive(Clone)]
struct Pair {
    row: StageRow,
    issued: u64,
    tracks: [Delivery; 2],
    failure_reported: bool,
}

impl Delivery {
    fn issued(&self, plan: u64) -> Option<u64> {
        self.grants
            .iter()
            .find(|&&(id, _)| id == plan)
            .map(|&(_, at)| at)
    }
}
impl Pair {
    fn complete(&self) -> bool {
        self.tracks.iter().all(|t| t.appended.is_some())
    }
}

#[derive(Clone, Default)]
pub(super) struct Trace {
    issued: VecDeque<Pair>,
    next: Option<u64>,
    failed_next: Option<u64>,
    edges: VecDeque<(u64, u64)>,
    presented: Option<Presented>,
    drift: VecDeque<(u64, i64)>,
}
impl Trace {
    pub fn edge(&mut self, now: u64, edge: (u64, u64)) {
        self.prune(now);
        while self
            .edges
            .front()
            .is_some_and(|&(_, at)| now.saturating_sub(at) > 5000)
        {
            self.edges.pop_front();
        }
        if self.edges.back() != Some(&edge) {
            if self.edges.len() >= 256 {
                self.edges.pop_front();
            }
            self.edges.push_back(edge);
        }
    }
    fn prune(&mut self, now: u64) {
        self.issued.retain(|p| {
            now.saturating_sub(p.issued) < 12_000 && !p.tracks.iter().all(|t| t.removed)
        });
        self.drift.retain(|&(at, _)| now.saturating_sub(at) <= 500);
    }
    /// A failed, authorized fragment GET counts even if it produced no delivery.
    /// Only the next pair or an outstanding partial pair can fail for this reader.
    pub fn failed_get(&mut self, first: u64, seq: u64) -> bool {
        if let Some(pair) = self.issued.iter_mut().find(|p| p.row.seq == seq) {
            if pair.failure_reported || pair.complete() {
                return false;
            }
            pair.failure_reported = true;
        } else if seq == self.next.unwrap_or(first) && self.failed_next != Some(seq) {
            self.failed_next = Some(seq);
        } else {
            return false;
        }
        true
    }
    pub fn cursor(&self, first: u64) -> u64 {
        self.next.unwrap_or(first)
    }
    pub fn permits(&self, first: u64, seq: u64, track: Track) -> bool {
        self.issued
            .iter()
            .find(|p| p.row.seq == seq)
            .map_or(seq == self.next.unwrap_or(first), |p| {
                !p.tracks[track as usize].removed
            })
    }
    pub fn issue(
        &mut self,
        now: u64,
        first: u64,
        row: &StageRow,
        plan: u64,
        track: Track,
        bytes: u32,
    ) -> Result<(), Reject> {
        self.prune(now);
        let index = track as usize;
        if !self.issued.iter().any(|p| p.row.seq == row.seq) {
            if row.seq != self.next.unwrap_or(first) {
                return Err(StalePlan);
            }
            while self.issued.len() >= 12
                || self.issued.front().is_some_and(|p| {
                    row.a_end_ms
                        .max(row.v_end_ms)
                        .saturating_sub(p.row.v_start_ms.min(p.row.a_start_ms))
                        > 12_000
                })
            {
                self.issued.pop_front();
            }
            self.issued.push_back(Pair {
                row: row.clone(),
                issued: now,
                tracks: Default::default(),
                failure_reported: self.failed_next.take() == Some(row.seq),
            });
        }
        let pair = self
            .issued
            .iter_mut()
            .find(|p| p.row.seq == row.seq)
            .ok_or(StalePlan)?;
        let delivery = &mut pair.tracks[index];
        if pair.row != *row || delivery.removed {
            return Err(StalePlan);
        }
        if delivery.issued(plan).is_none() {
            if delivery.grants.len() >= 12 {
                return Err(StalePlan);
            }
            delivery.grants.push_back((plan, now));
        }
        delivery.bytes = bytes;
        if self.next.unwrap_or(first) == row.seq && pair.tracks.iter().all(|t| t.bytes != 0) {
            self.next = Some(row.seq.checked_add(1).ok_or(StalePlan)?);
        }
        Ok(())
    }
    /// Validate the entire report before committing any counters or pruning.
    pub fn feedback(
        &mut self,
        delay: &mut DelaySession,
        now: u64,
        presented: Option<Presented>,
        events: &[TraceEvent],
    ) -> Result<Option<f64>, Reject> {
        if events.len() > 64 {
            return Err(StalePlan);
        }
        let mut update = self.clone();
        update.prune(now);
        let mut outcomes = Vec::new();
        for e in events {
            let pair = update
                .issued
                .iter_mut()
                .find(|p| p.row.seq == e.seq)
                .ok_or(StalePlan)?;
            let complete = pair.complete();
            let track = &mut pair.tracks[e.track as usize];
            let issued = track.issued(e.plan_id).ok_or(StalePlan)?;
            if e.at_node_ms > now + 10 || e.at_node_ms + 10 < issued || track.removed {
                return Err(StalePlan);
            }
            match e.kind {
                EventKind::Fetched if e.bytes != track.bytes => return Err(StalePlan),
                EventKind::Fetched => (),
                EventKind::Removed => {
                    if track.appended.is_none_or(|(at, _)| at > e.at_node_ms) {
                        return Err(StalePlan);
                    }
                    track.removed = true;
                }
                EventKind::Appended => {
                    track.appended.get_or_insert((e.at_node_ms, issued));
                }
                EventKind::Failed => (),
            }
            if !complete && pair.complete() {
                outcomes.push(true);
            } else if !complete && e.kind == EventKind::Failed && !pair.failure_reported {
                pair.failure_reported = true;
                outcomes.push(false);
            }
        }
        update.prune(now);
        if let Some(mut p) = presented {
            let pair = update
                .issued
                .iter()
                .find(|r| r.row.seq == p.seq)
                .ok_or(StalePlan)?;
            // Normalize the callback to one issued sample, so timestamp jitter
            // cannot make a second callback for the same frame look like progress.
            let reported = p.sample_ms;
            let mut matching = pair
                .row
                .video_pts_ms
                .iter()
                .filter(|&&ms| ms.abs_diff(reported) <= 2);
            p.sample_ms = *matching.next().ok_or(StalePlan)?;
            if matching.next().is_some() {
                return Err(StalePlan);
            }
            let submitted = p.submitted_node_ms;
            if submitted > now + 10
                || submitted + 10
                    < pair.tracks[Track::V as usize]
                        .issued(p.plan_id)
                        .ok_or(StalePlan)?
                || update.presented.as_ref().is_some_and(|last| {
                    p.ordinal <= last.ordinal
                        || submitted < last.submitted_node_ms
                        || p.sample_ms <= last.sample_ms
                })
                || !pair.tracks.iter().all(|t| {
                    t.appended
                        .is_some_and(|(at, issued)| at.max(issued) <= submitted + 10)
                        && !t.removed
                })
            {
                return Err(StalePlan);
            }
            // Never substitute a later edge for an earlier compositor submission.
            // An observation gap cannot prove which frame preceded a submission.
            let split = update.edges.partition_point(|&(_, at)| at <= submitted);
            let edge = split
                .checked_sub(1)
                .and_then(|index| update.edges.get(index));
            if let Some(&(e, _)) = edge.filter(|&&(e, at)| {
                // While the newest frame is overdue, the live edge is unknown. Counting it as still
                // would look like drift and change the playback speed for nothing.
                let contiguous = match update.edges.get(split) {
                    Some(&(next, _)) => next.saturating_sub(e) <= 35,
                    None => submitted - at <= 100,
                };
                contiguous && submitted - at <= 250 && now.saturating_sub(submitted) <= 500
            }) {
                if update.drift.len() >= 64 {
                    update.drift.pop_front();
                }
                update.drift.push_back((
                    submitted,
                    e as i64 - p.sample_ms as i64 - delay.configured_delay_ms() as i64,
                ));
            } else {
                update.drift.clear();
            }
            if update.presented.is_none() {
                tracing::info!(name: "rf.first_picture", submitted_ms=submitted);
            }
            update.presented = Some(p);
        }
        let mut values: Vec<_> = update.drift.iter().map(|&(_, d)| d).collect();
        values.sort_unstable();
        let median = (!values.is_empty())
            .then(|| (values[(values.len() - 1) / 2] + values[values.len() / 2]) as f64 / 2.0);
        for ok in outcomes {
            if ok {
                delay.record_fetch_ok();
            } else {
                delay.record_underrun();
            }
        }
        *self = update;
        Ok(median)
    }
}
