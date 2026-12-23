pub mod bundle;
pub mod hmac;
pub mod panic;
pub mod ring;
pub mod schema;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam::queue::ArrayQueue;

use bundle::{
    encode_rust_ndjson, write_rfbug_bundle, BundleWriteError, FrozenSnapshot, WrittenBundle,
};
use hmac::BundleSalt;
use ring::{DiagRings, EVENT_FOOTPRINT_BYTES, WINDOW_US};
use schema::{
    DiagCategory, DiagClockReply, DiagEvent, DiagEventKind, DiagLane, FeBundleInput, LauncherKind,
    CATEGORY_COUNT,
};

pub const STREAM_QUEUE_CAPACITY: usize = 2048;
pub const STICKY_QUEUE_CAPACITY: usize = 512;
const QUEUE_SHED_HIGH_WATER: usize = (STREAM_QUEUE_CAPACITY * 3) / 4;
const PSI_SHED_THRESHOLD_AVG10: f32 = 2.0;
const SNAPSHOT_TTL: Duration = Duration::from_secs(300);
const MAX_SNAPSHOT_STICKY_EVENTS: usize = 2048;
const MAX_SNAPSHOT_STREAM_EVENTS: usize = 2048;

pub trait PressureProbe: Send + Sync {
    fn memory_pressure_high(&self) -> bool;
}

pub struct LinuxPsiProbe;

impl PressureProbe for LinuxPsiProbe {
    fn memory_pressure_high(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            std::fs::read_to_string("/proc/pressure/memory")
                .ok()
                .and_then(|body| parse_psi_full_avg10(&body))
                .is_some_and(|avg10| avg10 >= PSI_SHED_THRESHOLD_AVG10)
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }
}

pub fn parse_psi_full_avg10(contents: &str) -> Option<f32> {
    for line in contents.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("full ") {
            continue;
        }
        for token in trimmed.split_whitespace() {
            if let Some(raw) = token.strip_prefix("avg10=") {
                return raw.parse::<f32>().ok();
            }
        }
    }
    None
}

enum FrozenSlot {
    Empty,
    Active(FrozenSnapshot),
    PendingMirrored(FrozenSnapshot),
}

impl FrozenSlot {
    fn expire_if_stale(&mut self) {
        let stale = match self {
            Self::Empty => false,
            Self::Active(s) | Self::PendingMirrored(s) => s.created_at.elapsed() > SNAPSHOT_TTL,
        };
        if stale {
            *self = Self::Empty;
        }
    }

    fn retained_bytes(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Active(s) | Self::PendingMirrored(s) => s.rust_ndjson.capacity(),
        }
    }
}

struct SharedState {
    epoch: Instant,
    clock_epoch_id: u64,
    launcher: LauncherKind,
    sticky_queue: ArrayQueue<DiagEvent>,
    stream_queue: ArrayQueue<DiagEvent>,
    producer_drops: [AtomicU64; CATEGORY_COUNT],
    rings: Mutex<DiagRings>,
    frozen: Mutex<FrozenSlot>,
    next_freeze_id: AtomicU64,
    shutdown: AtomicBool,
    pressure: Arc<dyn PressureProbe>,
}

impl SharedState {
    fn now_us(&self) -> u64 {
        self.epoch.elapsed().as_micros().min(u64::MAX as u128) as u64
    }

    fn drain_once(&self) -> usize {
        let stream_len = self.stream_queue.len();
        let shed_stream =
            stream_len >= QUEUE_SHED_HIGH_WATER || self.pressure.memory_pressure_high();
        let now_us = self.now_us();

        let mut drained = 0usize;
        if let Ok(mut rings) = self.rings.lock() {
            while let Some(ev) = self.sticky_queue.pop() {
                rings.ingest(ev, now_us, false);
                drained += 1;
            }
            while let Some(ev) = self.stream_queue.pop() {
                rings.ingest(ev, now_us, shed_stream);
                drained += 1;
                if drained >= 1024 {
                    break;
                }
            }
            if drained == 0 {
                rings.stream_shed_active = shed_stream;
                rings.prune(now_us);
            }
        }
        drained
    }

    // Shared by normal producers and the panic hook. Holding this state cannot run the
    // recorder's joining Drop implementation when a panic races application shutdown.
    fn record(&self, mut event: DiagEvent) {
        if event.node_us == 0 {
            event.node_us = self.now_us();
        }
        let cat_idx = event.category.as_index();
        let pushed = match event.lane {
            DiagLane::Sticky => self.sticky_queue.push(event),
            DiagLane::Stream => self.stream_queue.push(event),
        };
        if pushed.is_err() {
            self.producer_drops[cat_idx].fetch_add(1, Ordering::Relaxed);
        }
    }

    fn producer_drop_snapshot(&self) -> [u64; CATEGORY_COUNT] {
        let mut out = [0u64; CATEGORY_COUNT];
        for (i, counter) in self.producer_drops.iter().enumerate() {
            out[i] = counter.load(Ordering::Relaxed);
        }
        out
    }
}

pub struct DiagRecorder {
    shared: Arc<SharedState>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl DiagRecorder {
    pub fn start(launcher: LauncherKind) -> Arc<Self> {
        Self::start_with_probe(launcher, Arc::new(LinuxPsiProbe))
    }

    pub fn start_with_probe(launcher: LauncherKind, pressure: Arc<dyn PressureProbe>) -> Arc<Self> {
        let mut epoch_bytes = [0u8; 8];
        let _ = getrandom::fill(&mut epoch_bytes);
        let clock_epoch_id = u64::from_le_bytes(epoch_bytes);

        let shared = Arc::new(SharedState {
            epoch: Instant::now(),
            clock_epoch_id,
            launcher,
            sticky_queue: ArrayQueue::new(STICKY_QUEUE_CAPACITY),
            stream_queue: ArrayQueue::new(STREAM_QUEUE_CAPACITY),
            producer_drops: std::array::from_fn(|_| AtomicU64::new(0)),
            rings: Mutex::new(DiagRings::new()),
            frozen: Mutex::new(FrozenSlot::Empty),
            next_freeze_id: AtomicU64::new(1),
            shutdown: AtomicBool::new(false),
            pressure,
        });

        let bg = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("rf-diag-drain".to_string())
            .spawn(move || {
                while !bg.shutdown.load(Ordering::Relaxed) {
                    let drained = bg.drain_once();
                    if drained < 512 {
                        thread::sleep(Duration::from_millis(12));
                    }
                }
                while bg.drain_once() > 0 {}
            })
            .ok();

        Arc::new(Self {
            shared,
            worker: Mutex::new(handle),
        })
    }

    pub fn launcher(&self) -> LauncherKind {
        self.shared.launcher
    }

    pub fn clock(&self) -> DiagClockReply {
        DiagClockReply {
            node_us: self.shared.now_us(),
            clock_epoch_id: self.shared.clock_epoch_id,
        }
    }

    pub fn now_us(&self) -> u64 {
        self.shared.now_us()
    }

    pub fn record(&self, event: DiagEvent) {
        self.shared.record(event);
    }

    pub fn flush_now(&self) {
        while self.shared.drain_once() > 0 {}
    }

    fn build_snapshot(&self, salt: &BundleSalt, recovered_mirrored: bool) -> FrozenSnapshot {
        self.record(DiagEvent::new(
            DiagCategory::DiagMeta,
            DiagEventKind::FreezeTaken,
        ));
        self.flush_now();

        let now_us = self.shared.now_us();
        let freeze_id = self.shared.next_freeze_id.fetch_add(1, Ordering::Relaxed);
        let producer_drops = self.shared.producer_drop_snapshot();

        let (mut merged, sticky_count, stream_count, dropped_by_category, shed_active) =
            match self.shared.rings.lock() {
                Ok(mut rings) => {
                    rings.prune(now_us);
                    let sticky_total_in_window = rings.sticky.len();
                    let stream_total_in_window = rings.stream.len();
                    let sticky = rings.sticky.snapshot(now_us, MAX_SNAPSHOT_STICKY_EVENTS);
                    let stream = rings.stream.snapshot(now_us, MAX_SNAPSHOT_STREAM_EVENTS);
                    let sticky_count = sticky.len();
                    let stream_count = stream.len();
                    let mut dropped = rings.dropped_map(&producer_drops);
                    let sticky_truncated =
                        sticky_total_in_window.saturating_sub(sticky_count) as u64;
                    let stream_truncated =
                        stream_total_in_window.saturating_sub(stream_count) as u64;
                    if sticky_truncated > 0 || stream_truncated > 0 {
                        *dropped.entry("diag/meta".to_string()).or_insert(0) +=
                            sticky_truncated + stream_truncated;
                    }
                    let shed = rings.stream_shed_active;
                    let mut all = Vec::with_capacity(sticky_count + stream_count);
                    all.extend(sticky);
                    all.extend(stream);
                    (all, sticky_count, stream_count, dropped, shed)
                }
                Err(_) => (Vec::new(), 0, 0, BTreeMap::new(), false),
            };

        merged.sort_by_key(|ev| (ev.node_us, ev.lane as u8));
        let rust_event_count = merged.len();
        let rust_ndjson = encode_rust_ndjson(&merged, salt).unwrap_or_default();

        FrozenSnapshot {
            freeze_id,
            created_at: Instant::now(),
            captured_day: chrono::Utc::now().format("%Y-%m-%d").to_string(),
            captured_node_us: now_us,
            launcher: self.shared.launcher,
            window_ms: WINDOW_US / 1000,
            sticky_count,
            stream_count,
            rust_event_count,
            rust_ndjson,
            bundle_suffix: salt.bundle_suffix(),
            dropped_by_category,
            stream_shed_active: shed_active,
            recovered_mirrored,
        }
    }

    pub fn freeze(&self) -> Result<FrozenSnapshot, BundleWriteError> {
        if let Ok(mut slot) = self.shared.frozen.lock() {
            slot.expire_if_stale();
            if let FrozenSlot::PendingMirrored(mut pending) =
                std::mem::replace(&mut *slot, FrozenSlot::Empty)
            {
                pending.recovered_mirrored = true;
                let out = pending.clone();
                *slot = FrozenSlot::Active(pending);
                return Ok(out);
            }
        }
        let salt = BundleSalt::random().map_err(|_| BundleWriteError::IoFailed)?;
        let snap = self.build_snapshot(&salt, false);
        if let Ok(mut slot) = self.shared.frozen.lock() {
            *slot = FrozenSlot::Active(snap.clone());
        }
        Ok(snap)
    }

    pub fn freeze_pending_mirrored(&self) {
        if let Ok(salt) = BundleSalt::random() {
            let snap = self.build_snapshot(&salt, false);
            if let Ok(mut slot) = self.shared.frozen.lock() {
                *slot = FrozenSlot::PendingMirrored(snap);
            }
        }
    }

    pub fn discard_frozen(&self, freeze_id: Option<u64>) {
        if let Ok(mut slot) = self.shared.frozen.lock() {
            let should_clear = match (&*slot, freeze_id) {
                (FrozenSlot::Active(s), Some(id)) => s.freeze_id == id,
                (FrozenSlot::Active(_), None) => true,
                _ => false,
            };
            if should_clear {
                *slot = FrozenSlot::Empty;
            }
        }
    }

    pub fn export_frozen(
        &self,
        log_root: &Path,
        freeze_id: u64,
        fe: &FeBundleInput,
    ) -> Result<WrittenBundle, BundleWriteError> {
        let snap = {
            let mut slot = self
                .shared
                .frozen
                .lock()
                .map_err(|_| BundleWriteError::IoFailed)?;
            slot.expire_if_stale();
            match &*slot {
                FrozenSlot::Active(s) if s.freeze_id == freeze_id => s.clone(),
                _ => return Err(BundleWriteError::ValidationFailed),
            }
        };
        let written = write_rfbug_bundle(log_root, &snap, fe)?;
        self.discard_frozen(Some(freeze_id));
        self.record(
            DiagEvent::new(DiagCategory::DiagMeta, DiagEventKind::BundleExported).with_metrics(
                written.total_events as i64,
                written.total_bytes as i64,
                0,
            ),
        );
        Ok(written)
    }

    pub fn allocated_memory_bytes(&self) -> usize {
        let queue_bytes = (STREAM_QUEUE_CAPACITY + STICKY_QUEUE_CAPACITY) * EVENT_FOOTPRINT_BYTES;
        let ring_bytes = self
            .shared
            .rings
            .lock()
            .map(|r| r.allocated_bytes())
            .unwrap_or(0);
        let frozen_bytes = self
            .shared
            .frozen
            .lock()
            .map(|s| s.retained_bytes())
            .unwrap_or(0);
        queue_bytes + ring_bytes + frozen_bytes
    }

    pub fn dropped_by_category(&self) -> BTreeMap<String, u64> {
        self.flush_now();
        let producer_drops = self.shared.producer_drop_snapshot();
        match self.shared.rings.lock() {
            Ok(rings) => rings.dropped_map(&producer_drops),
            Err(_) => BTreeMap::new(),
        }
    }

    pub fn shutdown(&self) {
        self.shared.shutdown.store(true, Ordering::Relaxed);
        if let Ok(mut slot) = self.worker.lock() {
            if let Some(handle) = slot.take() {
                let _ = handle.join();
            }
        }
    }
}

impl Drop for DiagRecorder {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn diag_event_lane_count(events: &[DiagEvent], lane: DiagLane) -> usize {
    events.iter().filter(|e| e.lane == lane).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diag::schema::{
        ClockSyncMode, DiagOutcome, DomRole, DomSkeletonNode, DomSkeletonPayload,
        FeClockSyncSummary, FeDroppedCounts, FeEventKind, FeEventRecord, FeRectRecord, IdDomain,
        SymptomTag, WatchTarget,
    };
    use std::sync::atomic::AtomicBool;
    use tempfile::TempDir;

    struct FakePressure {
        high: AtomicBool,
    }

    impl PressureProbe for FakePressure {
        fn memory_pressure_high(&self) -> bool {
            self.high.load(Ordering::Relaxed)
        }
    }

    fn sample_fe_input() -> FeBundleInput {
        FeBundleInput {
            clock_sync: FeClockSyncSummary {
                mode: ClockSyncMode::TauriMinRtt,
                offset_us: 120,
                min_rtt_us: 450,
                sample_count: 5,
            },
            events: vec![FeEventRecord {
                node_us: 100_000,
                lane: DiagLane::Stream,
                category: DiagCategory::FrameStrip,
                kind: FeEventKind::StripFrame,
                a: 12_000.0,
                b: 11_900.0,
                c: 420.0,
                d: 32.0,
                flags: 0,
            }],
            rects: vec![FeRectRecord {
                node_us: 100_500,
                target: WatchTarget::LbDock,
                x: 400.0,
                y: 820.0,
                w: 520.0,
                h: 48.0,
                dx: 14.0,
                dy: 0.0,
                dpr_x100: 100,
                visible: true,
                inert: false,
                shifted: true,
            }],
            skeleton: DomSkeletonPayload {
                viewport_w: 1440,
                viewport_h: 900,
                dpr_x100: 100,
                captured_node_us: 101_000,
                nodes: vec![DomSkeletonNode {
                    target: WatchTarget::LbDock,
                    role: DomRole::Group,
                    x: 400.0,
                    y: 820.0,
                    w: 520.0,
                    h: 48.0,
                    visible: true,
                    inert: false,
                    clipped: false,
                }],
            },
            symptoms: vec![SymptomTag::DockShift],
            dropped: FeDroppedCounts::default(),
        }
    }

    #[test]
    fn psi_parser_extracts_full_avg10() {
        let body = "some avg10=1.25 avg60=0.40 avg300=0.10 total=1234\nfull avg10=3.75 avg60=1.10 avg300=0.20 total=567\n";
        assert_eq!(parse_psi_full_avg10(body), Some(3.75));
    }

    #[test]
    fn pressure_probe_sheds_stream_events_and_records_drops_honestly() {
        let probe = Arc::new(FakePressure {
            high: AtomicBool::new(true),
        });
        let recorder = DiagRecorder::start_with_probe(LauncherKind::Replay, probe);

        for i in 0..50 {
            recorder.record(
                DiagEvent::new(DiagCategory::RsDelay, DiagEventKind::DelayTick)
                    .with_metrics(i, 0, 0),
            );
        }
        recorder.record(
            DiagEvent::new(DiagCategory::RsSave, DiagEventKind::SaveCommitted)
                .with_entity(IdDomain::Take, 99)
                .with_outcome(DiagOutcome::Ok),
        );

        let snap = recorder.freeze().unwrap();
        assert!(snap.stream_shed_active);
        assert_eq!(snap.stream_count, 0);
        assert!(snap.sticky_count >= 2);
        assert_eq!(snap.dropped_by_category.get("rs/delay").copied(), Some(50));
        recorder.shutdown();
    }

    #[test]
    fn dedicated_sticky_queue_survives_stream_queue_flood() {
        let probe = Arc::new(FakePressure {
            high: AtomicBool::new(false),
        });
        let shared = SharedState {
            epoch: Instant::now(),
            clock_epoch_id: 7,
            launcher: LauncherKind::Studio,
            sticky_queue: ArrayQueue::new(STICKY_QUEUE_CAPACITY),
            stream_queue: ArrayQueue::new(STREAM_QUEUE_CAPACITY),
            producer_drops: std::array::from_fn(|_| AtomicU64::new(0)),
            rings: Mutex::new(DiagRings::new()),
            frozen: Mutex::new(FrozenSlot::Empty),
            next_freeze_id: AtomicU64::new(1),
            shutdown: AtomicBool::new(true),
            pressure: probe,
        };
        for i in 0..(STREAM_QUEUE_CAPACITY + 25) {
            let mut ev = DiagEvent::new(DiagCategory::RsGop, DiagEventKind::GopPushed);
            ev.node_us = 1000 + i as u64;
            if shared.stream_queue.push(ev).is_err() {
                shared.producer_drops[DiagCategory::RsGop.as_index()]
                    .fetch_add(1, Ordering::Relaxed);
            }
        }
        // Stream queue is completely full, yet sticky admission still succeeds!
        let sticky_ev = DiagEvent::new(DiagCategory::RsSave, DiagEventKind::SaveFailed);
        assert!(shared.sticky_queue.push(sticky_ev).is_ok());
        assert_eq!(
            shared.producer_drops[DiagCategory::RsGop.as_index()].load(Ordering::Relaxed),
            25
        );
    }

    #[test]
    fn total_rust_allocated_memory_stays_under_ceiling_and_releases_on_discard() {
        let recorder = DiagRecorder::start_with_probe(
            LauncherKind::Replay,
            Arc::new(FakePressure {
                high: AtomicBool::new(false),
            }),
        );
        for i in 0..3000 {
            recorder.record(
                DiagEvent::new(DiagCategory::RsDelay, DiagEventKind::DelayTick)
                    .with_metrics(i, 0, 0),
            );
        }
        let snap = recorder.freeze().unwrap();
        let with_freeze = recorder.allocated_memory_bytes();
        assert!(
            with_freeze <= 2_600_000,
            "Rust allocated memory exceeded ceiling: {with_freeze}"
        );
        recorder.discard_frozen(Some(snap.freeze_id));
        let after_discard = recorder.allocated_memory_bytes();
        assert!(after_discard < with_freeze);
        recorder.shutdown();
    }

    #[test]
    fn mirrored_freeze_is_recovered_once_on_private_desk() {
        let recorder = DiagRecorder::start_with_probe(
            LauncherKind::Replay,
            Arc::new(FakePressure {
                high: AtomicBool::new(false),
            }),
        );
        recorder.record(
            DiagEvent::new(DiagCategory::RsSave, DiagEventKind::SaveFailed).with_metrics(77, 0, 0),
        );
        recorder.freeze_pending_mirrored();

        let recovered = recorder.freeze().unwrap();
        assert!(recovered.recovered_mirrored);
        assert!(recovered.rust_ndjson.contains("save_failed"));

        let next = recorder.freeze().unwrap();
        assert!(!next.recovered_mirrored);
        recorder.shutdown();
    }

    #[test]
    fn export_writes_six_c0_files_atomically_with_zero_pii_and_consistent_sizes() {
        let tmp = TempDir::new().unwrap();
        let recorder = DiagRecorder::start_with_probe(
            LauncherKind::Replay,
            Arc::new(FakePressure {
                high: AtomicBool::new(false),
            }),
        );

        recorder.record(
            DiagEvent::new(DiagCategory::RsGop, DiagEventKind::GopPushed)
                .with_entity(IdDomain::Source, 123_456_789)
                .with_metrics(1000, 8192, 1),
        );
        recorder.record(
            DiagEvent::new(DiagCategory::RsSave, DiagEventKind::SaveCommitted)
                .with_entity(IdDomain::Take, 987_654_321)
                .with_metrics(6000, 0, 0),
        );

        let snap = recorder.freeze().unwrap();
        let fe = sample_fe_input();
        let written = recorder
            .export_frozen(tmp.path(), snap.freeze_id, &fe)
            .expect("bundle export should succeed");

        assert_eq!(written.file_count, 6);
        let files = [
            written.bundle_dir.join("manifest.json"),
            written.bundle_dir.join("consent.json"),
            written.bundle_dir.join("timeline/rust.ndjson"),
            written.bundle_dir.join("timeline/fe.ndjson"),
            written.bundle_dir.join("timeline/fe_rects.ndjson"),
            written.bundle_dir.join("dom/skeleton.json"),
        ];

        // Exported rust.ndjson matches preview exactly!
        let written_rust = std::fs::read_to_string(&files[2]).unwrap();
        assert_eq!(written_rust, snap.rust_ndjson);

        // No leftover staging dir in issue-reports.
        let report_entries: Vec<_> = std::fs::read_dir(tmp.path().join("issue-reports"))
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(report_entries.len(), 1);

        let canaries = [
            "alice_diver",
            "/home/alice",
            "C:\\Users\\Alice",
            "105B",
            "Elgato Cam Link",
            "SN-994821",
            "192.168.1.42",
            "123456789",
            "987654321",
        ];

        for file in &files {
            assert!(file.is_file(), "missing {}", file.display());
            let body = std::fs::read_to_string(file).unwrap();
            for canary in &canaries {
                assert!(
                    !body.contains(canary),
                    "canary {canary} leaked in {}",
                    file.display()
                );
            }
        }

        let manifest_text = std::fs::read_to_string(&files[0]).unwrap();
        let manifest: serde_json::Value = serde_json::from_str(&manifest_text).unwrap();
        assert_eq!(manifest["personal_files"], 0);
        assert_eq!(manifest["video_frames"], 0);
        assert_eq!(manifest["audio_samples"], 0);
        assert_eq!(manifest["screenshots"], 0);
        let day = manifest["captured_day"].as_str().unwrap();
        assert_eq!(day.len(), 10, "captured_day must be YYYY-MM-DD only");

        // Re-exporting the consumed freeze_id fails cleanly because export released it.
        assert!(recorder
            .export_frozen(tmp.path(), snap.freeze_id, &fe)
            .is_err());

        recorder.shutdown();
    }

    #[test]
    fn two_freezes_of_same_events_rotate_hmac_identifiers() {
        let recorder = DiagRecorder::start_with_probe(
            LauncherKind::Studio,
            Arc::new(FakePressure {
                high: AtomicBool::new(false),
            }),
        );
        recorder.record(
            DiagEvent::new(DiagCategory::RsSave, DiagEventKind::SaveRequested)
                .with_entity(IdDomain::Session, 424_242),
        );
        let s1 = recorder.freeze().unwrap();
        let s2 = recorder.freeze().unwrap();

        assert_ne!(s1.rust_ndjson, s2.rust_ndjson);
        assert!(!s1.rust_ndjson.contains("424242"));
        assert!(!s2.rust_ndjson.contains("424242"));
        recorder.shutdown();
    }

    #[test]
    fn privacy_rejection_blocks_synthetic_pii_in_json_payloads() {
        let poisoned_payloads = [
            serde_json::json!({
                "clock_sync": { "mode": "tauri_min_rtt", "offset_us": 0, "min_rtt_us": 100, "sample_count": 3 },
                "events": [],
                "rects": [],
                "skeleton": {
                    "viewport_w": 1280, "viewport_h": 720, "dpr_x100": 100, "captured_node_us": 10,
                    "nodes": [{
                        "target": "lb-dock", "role": "group", "x": 0, "y": 0, "w": 100, "h": 40,
                        "visible": true, "inert": false, "clipped": false,
                        "text": "Maya 105B /home/alice_diver/Videos/secret.mp4"
                    }]
                },
                "symptoms": []
            }),
            serde_json::json!({
                "clock_sync": { "mode": "tauri_min_rtt", "offset_us": 0, "min_rtt_us": 100, "sample_count": 3 },
                "events": [],
                "rects": [],
                "skeleton": { "viewport_w": 1280, "viewport_h": 720, "dpr_x100": 100, "captured_node_us": 10, "nodes": [] },
                "symptoms": ["Elgato Cam Link SN-994821"]
            }),
            serde_json::json!({
                "clock_sync": { "mode": "tauri_min_rtt", "offset_us": 0, "min_rtt_us": 100, "sample_count": 3 },
                "events": [],
                "rects": [{
                    "node_us": 10, "target": "C:\\Users\\Alice\\dive.mp4",
                    "x": 0, "y": 0, "w": 10, "h": 10, "dx": 0, "dy": 0,
                    "dpr_x100": 100, "visible": true, "inert": false, "shifted": false
                }],
                "skeleton": { "viewport_w": 1280, "viewport_h": 720, "dpr_x100": 100, "captured_node_us": 10, "nodes": [] },
                "symptoms": []
            }),
        ];

        for payload in poisoned_payloads {
            let parsed: Result<FeBundleInput, _> = serde_json::from_value(payload);
            assert!(parsed.is_err(), "poisoned C1/C2 payload must be rejected");
        }
    }
}
