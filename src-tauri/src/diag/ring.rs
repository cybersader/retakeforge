use std::collections::BTreeMap;

use super::schema::{DiagCategory, DiagEvent, DiagLane, CATEGORY_COUNT};

pub const STICKY_BUDGET_BYTES: usize = 256 * 1024;
pub const STREAM_BUDGET_BYTES: usize = 1_280 * 1024;
pub const WINDOW_US: u64 = 60_000_000;
pub const EVENT_FOOTPRINT_BYTES: usize = std::mem::size_of::<DiagEvent>();

pub const STICKY_MAX_EVENTS: usize = STICKY_BUDGET_BYTES / EVENT_FOOTPRINT_BYTES;
pub const STREAM_MAX_EVENTS: usize = STREAM_BUDGET_BYTES / EVENT_FOOTPRINT_BYTES;

#[derive(Debug, Clone)]
pub struct BoundedLane {
    max_events: usize,
    buf: Vec<DiagEvent>,
    head: usize,
    len: usize,
}

impl BoundedLane {
    pub fn new(budget_bytes: usize) -> Self {
        let max_events = (budget_bytes / EVENT_FOOTPRINT_BYTES).max(1);
        let mut buf = Vec::new();
        buf.reserve_exact(max_events);
        Self {
            max_events,
            buf,
            head: 0,
            len: 0,
        }
    }

    pub fn push(&mut self, event: DiagEvent, now_us: u64) -> Option<DiagCategory> {
        self.prune_expired(now_us);
        let cutoff = now_us.saturating_sub(WINDOW_US);

        if self.len < self.max_events {
            let tail = (self.head + self.len) % self.max_events;
            if self.buf.len() < self.max_events && tail == self.buf.len() {
                self.buf.push(event);
            } else {
                if self.buf.len() < self.max_events {
                    self.buf.resize(self.max_events, event);
                }
                self.buf[tail] = event;
            }
            self.len += 1;
            return None;
        }

        let evicted = self.buf[self.head];
        self.buf[self.head] = event;
        self.head = (self.head + 1) % self.max_events;
        if evicted.node_us >= cutoff {
            Some(evicted.category)
        } else {
            None
        }
    }

    pub fn prune_expired(&mut self, now_us: u64) {
        let cutoff = now_us.saturating_sub(WINDOW_US);
        while self.len > 0 && self.buf[self.head].node_us < cutoff {
            self.head = (self.head + 1) % self.max_events;
            self.len -= 1;
        }
        if self.len == 0 {
            self.head = 0;
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn bytes_used(&self) -> usize {
        self.len * EVENT_FOOTPRINT_BYTES
    }

    pub fn allocated_bytes(&self) -> usize {
        self.buf.capacity() * EVENT_FOOTPRINT_BYTES
    }

    pub fn max_bytes(&self) -> usize {
        self.max_events * EVENT_FOOTPRINT_BYTES
    }

    pub fn snapshot(&self, now_us: u64, limit: usize) -> Vec<DiagEvent> {
        let cutoff = now_us.saturating_sub(WINDOW_US);
        let mut out = Vec::with_capacity(self.len.min(limit));
        let skip = self.len.saturating_sub(limit);
        for offset in skip..self.len {
            let idx = (self.head + offset) % self.max_events;
            let ev = self.buf[idx];
            if ev.node_us >= cutoff {
                out.push(ev);
            }
        }
        out
    }
}

#[derive(Debug, Clone)]
pub struct DiagRings {
    pub sticky: BoundedLane,
    pub stream: BoundedLane,
    pub dropped_by_category: [u64; CATEGORY_COUNT],
    pub stream_shed_active: bool,
}

impl DiagRings {
    pub fn new() -> Self {
        Self::with_budgets(STICKY_BUDGET_BYTES, STREAM_BUDGET_BYTES)
    }

    pub fn with_budgets(sticky_bytes: usize, stream_bytes: usize) -> Self {
        Self {
            sticky: BoundedLane::new(sticky_bytes),
            stream: BoundedLane::new(stream_bytes),
            dropped_by_category: [0; CATEGORY_COUNT],
            stream_shed_active: false,
        }
    }

    pub fn ingest(&mut self, event: DiagEvent, now_us: u64, shed_stream: bool) {
        self.stream_shed_active = shed_stream;
        if shed_stream && event.lane == DiagLane::Stream {
            self.record_drop(event.category, 1);
            return;
        }
        let evicted = match event.lane {
            DiagLane::Sticky => self.sticky.push(event, now_us),
            DiagLane::Stream => self.stream.push(event, now_us),
        };
        if let Some(cat) = evicted {
            self.record_drop(cat, 1);
        }
    }

    pub fn record_drop(&mut self, category: DiagCategory, count: u64) {
        let slot = &mut self.dropped_by_category[category.as_index()];
        *slot = slot.saturating_add(count);
    }

    pub fn prune(&mut self, now_us: u64) {
        self.sticky.prune_expired(now_us);
        self.stream.prune_expired(now_us);
    }

    pub fn dropped_map(&self, extra: &[u64; CATEGORY_COUNT]) -> BTreeMap<String, u64> {
        let mut out = BTreeMap::new();
        for cat in DiagCategory::ALL {
            let idx = cat.as_index();
            let total = self.dropped_by_category[idx].saturating_add(extra[idx]);
            if total > 0 {
                out.insert(cat.as_key().to_string(), total);
            }
        }
        out
    }

    pub fn total_bytes(&self) -> usize {
        self.sticky.bytes_used() + self.stream.bytes_used()
    }

    pub fn allocated_bytes(&self) -> usize {
        self.sticky.allocated_bytes() + self.stream.allocated_bytes()
    }
}

impl Default for DiagRings {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diag::schema::DiagEventKind;

    #[test]
    fn sticky_and_stream_lanes_respect_allocated_capacity_budgets() {
        let mut rings = DiagRings::new();
        let total = STREAM_MAX_EVENTS + 500;
        for i in 0..total {
            let mut ev = DiagEvent::new(DiagCategory::RsGop, DiagEventKind::GopPushed);
            ev.node_us = 1_000_000 + i as u64;
            rings.ingest(ev, ev.node_us, false);
        }
        assert!(rings.stream.allocated_bytes() <= STREAM_BUDGET_BYTES);
        assert_eq!(rings.stream.len(), STREAM_MAX_EVENTS);
        assert_eq!(
            rings.dropped_by_category[DiagCategory::RsGop.as_index()],
            500
        );

        let sticky_total = STICKY_MAX_EVENTS + 100;
        for i in 0..sticky_total {
            let mut ev = DiagEvent::new(DiagCategory::RsSave, DiagEventKind::SaveCommitted);
            ev.node_us = 2_000_000 + i as u64;
            rings.ingest(ev, ev.node_us, false);
        }
        assert!(rings.sticky.allocated_bytes() <= STICKY_BUDGET_BYTES);
        assert_eq!(rings.sticky.len(), STICKY_MAX_EVENTS);
        assert_eq!(
            rings.dropped_by_category[DiagCategory::RsSave.as_index()],
            100
        );
    }

    #[test]
    fn normal_aging_beyond_60s_does_not_count_as_drop() {
        let mut rings =
            DiagRings::with_budgets(EVENT_FOOTPRINT_BYTES * 4, EVENT_FOOTPRINT_BYTES * 4);
        for i in 0..10 {
            let mut ev = DiagEvent::new(DiagCategory::RsDelay, DiagEventKind::DelayTick);
            ev.node_us = 1_000_000 + i * 20_000_000;
            rings.ingest(ev, ev.node_us, false);
        }
        assert_eq!(
            rings.dropped_by_category[DiagCategory::RsDelay.as_index()],
            0,
            "normal 60s window expiration must not count as a drop"
        );
    }

    #[test]
    fn pressure_shedding_drops_stream_while_preserving_sticky() {
        let mut rings = DiagRings::new();
        let mut stream_ev = DiagEvent::new(DiagCategory::RsDelay, DiagEventKind::DelayTick);
        stream_ev.node_us = 5_000;
        let mut sticky_ev = DiagEvent::new(DiagCategory::RsSave, DiagEventKind::SaveFailed);
        sticky_ev.node_us = 5_100;

        rings.ingest(stream_ev, 5_100, true);
        rings.ingest(sticky_ev, 5_100, true);

        assert_eq!(rings.stream.len(), 0);
        assert_eq!(rings.sticky.len(), 1);
        assert_eq!(
            rings.dropped_by_category[DiagCategory::RsDelay.as_index()],
            1
        );
        assert_eq!(
            rings.dropped_by_category[DiagCategory::RsSave.as_index()],
            0
        );
        assert!(rings.stream_shed_active);
    }

    #[test]
    fn sixty_second_window_prunes_older_events() {
        let mut rings = DiagRings::new();
        let mut old_ev = DiagEvent::new(DiagCategory::RsSave, DiagEventKind::SaveRequested);
        old_ev.node_us = 1_000_000;
        rings.ingest(old_ev, 1_000_000, false);

        let mut fresh_ev = DiagEvent::new(DiagCategory::RsSave, DiagEventKind::SaveCommitted);
        fresh_ev.node_us = 65_000_000;
        rings.ingest(fresh_ev, 65_000_000, false);

        assert_eq!(rings.sticky.len(), 1);
        let snap = rings.sticky.snapshot(65_000_000, 100);
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].node_us, 65_000_000);
    }
}
