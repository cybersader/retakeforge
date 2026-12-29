use super::fenced::{Clock, Coverage, LiveHistory};
use super::playhead::{trusted_document, Pilot, Target, VerifiedBinding};
use super::wire::*;
use crate::buffer::{GopBuffer, SourceId};
use crate::rtmp::dvr::DvrPublisher;
use crate::transcription::extraction::CaptureHoldRegistry;
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicU64, Ordering::SeqCst},
    Arc,
};
use tokio::sync::Semaphore;

/// Time, and time asleep.
#[derive(Default)]
struct FakeClock(AtomicU64, AtomicU64);
impl Clock for FakeClock {
    fn now(&self) -> u64 {
        self.0.load(SeqCst)
    }
    fn slept(&self) -> u64 {
        self.1.load(SeqCst)
    }
}
fn id(digit: &str) -> SourceId {
    SourceId::parse_hex(&digit.repeat(32)).unwrap()
}
fn app_state() -> crate::AppState {
    let mut ids = [id("1"), id("2"), id("3"), id("4")].into_iter();
    crate::AppState::new_pilot_with(|| Ok(ids.next().unwrap()), Arc::new(FakeClock::default()))
        .unwrap()
}
fn caller() -> Option<VerifiedBinding> {
    Some(VerifiedBinding::main())
}

// Real encoded AVC + AAC from the checked-in synthetic FLV, with a controllable DTS axis.
fn sample(prefix: &[u8]) -> &'static [u8] {
    let mut rest = &include_bytes!("../../tests/fixtures/media-backend.flv")[13..];
    while rest.len() >= 15 {
        let len = u32::from_be_bytes([0, rest[1], rest[2], rest[3]]) as usize;
        let packet = &rest[11..11 + len];
        if packet.starts_with(prefix) {
            return packet;
        }
        rest = &rest[15 + len..];
    }
    panic!("fixture missing {prefix:?}")
}
struct Source {
    tx: DvrPublisher,
    end: Option<u32>,
}
impl Source {
    fn publish(pilot: &Pilot) -> Self {
        let mut tx = pilot.feed.publish().unwrap();
        tx.packet(true, 0, sample(&[0x17, 0])).unwrap();
        tx.packet(false, 0, sample(&[0xaf, 0])).unwrap();
        Self { tx, end: None }
    }
    fn pair(&mut self, t: u32, key: bool) {
        self.tx
            .packet(true, t, sample(&[if key { 0x17 } else { 0x27 }, 1]))
            .unwrap();
        self.tx.packet(false, t, sample(&[0xaf, 1])).unwrap();
    }
    fn seal(&mut self, span: u32) {
        let start = self.end.unwrap_or(0);
        if self.end.is_none() {
            self.pair(0, true);
        }
        for t in (start + 200..start + span).step_by(200) {
            self.pair(t, false);
        }
        self.pair(start + span, true);
        self.end = Some(start + span);
    }
    fn evict(&mut self) {
        for _ in 0..60 {
            self.seal(1000);
        }
    }
}
struct Rig {
    pilot: Pilot,
    clock: Arc<FakeClock>,
    hold: CaptureHoldRegistry,
}
impl Rig {
    fn new() -> Self {
        let clock = Arc::new(FakeClock::default());
        Self {
            pilot: Pilot::new(id("1"), id("2"), id("3"), clock.clone()).unwrap(),
            clock,
            hold: CaptureHoldRegistry::new(),
        }
    }
    fn step(&self, request: Request) -> Reply {
        self.pilot.step(request, caller, &self.hold, || {})
    }
    fn target(&self) -> Target {
        let Reply::Described { target } = self.step(Request::Describe {}) else {
            panic!()
        };
        target
    }
    fn start(&self, delay_ms: u64) -> Reply {
        self.step(Request::Start {
            from: None,
            anchor: Default::default(),
            target: self.target(),
            mode: Mode::Probe,
            delay_ms,
        })
    }
    fn query(&self) -> Reply {
        self.step(Request::Query {
            target: self.target(),
        })
    }
    fn ready(&self) -> (Source, Request) {
        let mut src = Source::publish(&self.pilot);
        src.seal(1000);
        src.seal(1000);
        let Reply::Snapshot {
            target,
            state: State::Ready { plan },
            ..
        } = self.start(1000)
        else {
            panic!()
        };
        (
            src,
            Request::Read {
                target,
                plan_id: plan.plan_id,
            },
        )
    }
    fn during(&self, request: Request, hook: impl FnOnce()) -> Reply {
        self.pilot
            .execute(request, caller, &self.hold, || {}, hook)
            .unwrap_or_else(|reason| Reply::Rejected { reason })
    }
}
#[test]
fn waiting_then_zero() {
    let r = Rig::new();
    assert!(matches!(
        r.start(1000),
        Reply::Snapshot {
            state: State::WaitingForSource {},
            completed_start_ms: None,
            edge_pts_ms: None,
            ..
        }
    ));
    let mut src = Source::publish(&r.pilot);
    src.seal(1000);
    assert!(matches!(
        r.query(),
        Reply::Snapshot {
            state: State::Warming { buffered_ms: 0, .. },
            completed_start_ms: Some(0),
            edge_arrival_ms: Some(0),
            ..
        }
    ));
    src.seal(1000);
    assert!(matches!(
        r.query(),
        Reply::Snapshot {
            state: State::Ready {
                plan: Plan {
                    target_seq: 0,
                    planned_target_ms: 0,
                    ..
                }
            },
            ..
        }
    ));
}
#[test]
fn archive_is_not_a_neighbor() {
    let r = Rig::new();
    let mut src = Source::publish(&r.pilot);
    for _ in 0..42 {
        src.seal(1000);
    }
    let archived = r
        .pilot
        .feed
        .view()
        .unwrap()
        .snapshot()
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(archived.row.seq, 41);
    r.pilot.feed.reset().unwrap();
    src.pair(42000, true);
    src.seal(1000);
    assert_eq!(
        r.pilot.feed.view().unwrap().snapshot().unwrap()[0].row.seq,
        42
    );
    assert!(matches!(
        r.start(1),
        Reply::Snapshot {
            state: State::Warming { buffered_ms: 0, .. },
            ..
        }
    ));
}
#[test]
fn irregular_spans() {
    let r = Rig::new();
    let mut src = Source::publish(&r.pilot);
    for span in [800, 1200, 600] {
        src.seal(span);
    }
    for (delay, seq) in [(1200, 1), (1201, 0)] {
        let Reply::Snapshot {
            state: State::Ready { plan },
            ..
        } = r.start(delay)
        else {
            panic!()
        };
        assert_eq!(plan.target_seq, seq);
    }
    assert!(matches!(
        r.start(2001),
        Reply::Snapshot {
            state: State::Warming {
                buffered_ms: 2000,
                ..
            },
            ..
        }
    ));
}
#[test]
fn malformed_media_is_rejected_at_ingest_and_again_at_acquisition() {
    use super::fenced::{History, ReadBudget};
    use crate::buffer::CodecEpoch;
    use crate::rtmp::dvr::MAX_PENDING;

    // Intact avcC and PPS lengths, but the SPS advertises a VUI that never arrives.
    let mut truncated = sample(&[0x17, 0]).to_vec();
    truncated[12] = 8;
    truncated.drain(21..26);
    assert_eq!(
        &truncated[13..21],
        &[0x67, 0x42, 0xd0, 0x0b, 0x8c, 0x68, 0x62, 0x4c]
    );
    let idr = [0x17, 1, 0, 0, 0, 0, 0, 0, 2, 0x65, 0x00];
    let aac = [0xaf, 1, 0x00];
    for (video, bad) in [
        (true, truncated.as_slice()),
        (true, &idr[..]),
        (true, &[0x17, 1, 0, 0, 0, 0, 0, 0, 3, 0x65, 0xb8, 0]),
        (true, &[0x17, 1, 0, 0, 0, 0, 0, 0, 3, 0x65, 0xb8, 0x01]),
        (
            true,
            &[0x17, 1, 0, 0, 0, 0, 0, 0, 4, 0x65, 0xb4, 0x10, 0xff],
        ),
        (false, &aac[..]),
        (false, &[0xaf, 1, 0, 0, 0x1f, 0x87]),
    ] {
        let r = Rig::new();
        let (mut src, _) = r.ready();
        let target = r.target();
        let media = Arc::new(Semaphore::new(1));
        let (mut plan, mut batch) = {
            let h = LiveHistory {
                view: r.pilot.feed.view().unwrap(),
                target: &target,
                media: &media,
            };
            let row = h.view.snapshot().unwrap()[0].clone();
            let plan = h.plan(1, &row).unwrap();
            let batch = h
                .try_acquire(
                    &plan,
                    ReadBudget {
                        seq: row.row.seq,
                        max_bytes: MAX_PENDING,
                    },
                )
                .unwrap();
            (plan, batch)
        };
        batch.validate(&plan).unwrap();
        if bad[1] == 0 {
            // Keep the hashes consistent: syntax must fail even with a matching digest.
            plan.init = CodecEpoch::from_headers(0, Some(bad), Some(sample(&[0xaf, 0])));
            plan.dto.avc_sha256 = plan.init.avc_sha256.clone().unwrap();
            plan.dto.pair_sha256 = plan.init.pair_sha256.clone();
        } else {
            let row = Arc::make_mut(&mut batch.row);
            row.gop
                .frames
                .iter_mut()
                .find(|f| f.is_video == video)
                .unwrap()
                .data = bad.to_vec();
            plan.evidence[0].size = row.gop.total_size();
        }
        assert_eq!(batch.validate(&plan), Err(ReadError::InvalidMedia));
        src.tx.packet(video, 2200, bad).unwrap();
        let view = r.pilot.feed.view().unwrap();
        assert_eq!(view.last_break(), Some(ReadError::InvalidMedia));
        assert!(view.snapshot().unwrap().is_empty());
    }
}
#[test]
fn reject_hole() {
    let r = Rig::new();
    let (mut src, _) = r.ready();
    src.seal(1000);
    let target = r.target();
    let media = Arc::new(Semaphore::new(1));
    let h = LiveHistory {
        view: r.pilot.feed.view().unwrap(),
        target: &target,
        media: &media,
    };
    let mut rows = h.view.snapshot().unwrap();
    rows.remove(1);
    assert!(matches!(
        Coverage::measure(&h.axis(), rows, h.view.edge()),
        Err(ReadError::Gap)
    ));
}
#[test]
fn same_pts_republish() {
    let r = Rig::new();
    let (src, read) = r.ready();
    drop(src);
    let mut next = Source::publish(&r.pilot);
    next.seal(1000);
    next.seal(1000);
    assert!(matches!(
        r.step(read),
        Reply::ReadFailed {
            reason: ReadError::PublisherChanged,
            ..
        }
    ));
    assert!(matches!(
        r.query(),
        Reply::Snapshot {
            state: State::Discontinuity {
                reason: ReadError::PublisherChanged
            },
            ..
        }
    ));
    assert!(matches!(
        r.query(),
        Reply::Snapshot {
            state: State::Ready {
                plan: Plan { target_seq: 2, .. }
            },
            ..
        }
    ));
}
#[test]
fn pre_idr_audio_expires_without_a_query() {
    let r = Rig::new();
    let mut src = Source::publish(&r.pilot);
    src.tx.packet(false, 0, sample(&[0xaf, 1])).unwrap();
    r.clock.0.store(3000, SeqCst);
    src.tx.packet(true, 0, sample(&[0x17, 1])).unwrap();
    src.tx.packet(false, 20, sample(&[0xaf, 1])).unwrap();
    src.pair(200, true);
    let view = r.pilot.feed.view().unwrap();
    assert_eq!(view.generation(), 2);
    assert_eq!(view.last_break(), Some(ReadError::SignalLost));
    assert_eq!(view.snapshot().unwrap()[0].audio_ms, [20]);
}
#[test]
fn video_alone_cannot_keep_granting_stale_history() {
    for wall_timeout in [false, true] {
        let r = Rig::new();
        let (mut src, _) = r.ready();
        for i in 1..=12 {
            if wall_timeout {
                r.clock.0.store(i * 250, SeqCst);
            }
            let t = 2000 + i as u32 * 200;
            src.tx
                .packet(
                    true,
                    t,
                    sample(&[if t % 1000 == 0 { 0x17 } else { 0x27 }, 1]),
                )
                .unwrap();
        }
        let expected = if wall_timeout {
            ReadError::SignalLost
        } else {
            ReadError::Gap
        };
        assert!(matches!(r.query(), Reply::Snapshot {
            state: State::Discontinuity { reason }, completed_start_ms: None, ..
        } if reason == expected));
        assert!(matches!(
            r.query(),
            Reply::Snapshot {
                state: State::WaitingForSource {},
                ..
            }
        ));
    }
}
#[test]
fn loss_without_poll() {
    let r = Rig::new();
    let (mut src, _) = r.ready();
    r.clock.0.store(3000, SeqCst);
    src.pair(2200, false);
    assert!(matches!(
        r.query(),
        Reply::Snapshot {
            state: State::Discontinuity {
                reason: ReadError::SignalLost
            },
            edge_pts_ms: None,
            ..
        }
    ));
    assert!(matches!(
        r.query(),
        Reply::Snapshot {
            state: State::WaitingForSource {},
            ..
        }
    ));
    src.pair(3000, true);
    src.end = Some(3000);
    src.seal(1000);
    assert!(matches!(
        r.query(),
        Reply::Snapshot {
            state: State::Warming { buffered_ms: 0, .. },
            ..
        }
    ));
    r.clock.0.store(6000, SeqCst);
    assert!(matches!(
        r.query(),
        Reply::Snapshot {
            state: State::Discontinuity {
                reason: ReadError::SignalLost
            },
            ..
        }
    ));
}
#[test]
fn evict_before_observe() {
    let r = Rig::new();
    let (mut src, read) = r.ready();
    src.evict();
    assert!(matches!(
        r.step(read),
        Reply::ReadFailed {
            reason: ReadError::Evicted,
            ..
        }
    ));
}
#[test]
fn evict_after_observe() {
    let r = Rig::new();
    let (mut src, read) = r.ready();
    assert!(matches!(
        r.during(read, || src.evict()),
        Reply::ReadFailed {
            reason: ReadError::Evicted,
            ..
        }
    ));
}
#[test]
fn clear_during_read() {
    let r = Rig::new();
    let (_src, read) = r.ready();
    assert!(matches!(
        r.during(read, || r.pilot.feed.reset().unwrap()),
        Reply::ReadFailed {
            reason: ReadError::Cleared,
            ..
        }
    ));
}
#[test]
fn wrong_scope() {
    let r = Rig::new();
    let (_src, read) = r.ready();
    assert_eq!(
        r.pilot.step(
            read.clone(),
            || Some(VerifiedBinding::denied()),
            &r.hold,
            || panic!()
        ),
        Reply::Rejected {
            reason: Reject::Denied
        }
    );
    let mut target = r.target();
    target.session_id = id("4").to_hex();
    assert_eq!(
        r.step(Request::Read { target, plan_id: 1 }),
        Reply::Rejected {
            reason: Reject::StaleView
        }
    );
    assert!(matches!(r.step(read), Reply::ReadOk { .. }));
    for url in [
        "http://localhost:5173/",
        "tauri://localhost/other",
        "tauri://localhost.evil/",
        "tauri://localhost/?ui=legacy",
    ] {
        assert!(!trusted_document(&url.parse().unwrap()));
    }
    #[cfg(not(target_os = "windows"))]
    assert!(trusted_document(&"tauri://localhost".parse().unwrap()));
}
#[test]
fn detach_or_expiry_after_acquisition_never_delivers() {
    let r = Rig::new();
    let (_src, read) = r.ready();
    let mut caller_count = 0;
    let verified = std::cell::Cell::new(true);
    let result = r.pilot.execute(
        read.clone(),
        || verified.get().then(VerifiedBinding::main),
        &r.hold,
        || panic!(),
        || {
            caller_count += 1;
            verified.set(false);
        },
    );
    assert_eq!(caller_count, 1);
    assert_eq!(result, Err(Reject::Denied));
    assert!(matches!(
        r.during(read, || r.clock.0.store(1000, SeqCst)),
        Reply::ReadFailed {
            reason: ReadError::Expired,
            ..
        }
    ));
    let Reply::Snapshot {
        target,
        state: State::Ready { plan },
        ..
    } = r.query()
    else {
        panic!()
    };
    assert_eq!(
        r.during(
            Request::Read {
                target,
                plan_id: plan.plan_id
            },
            || r.pilot.detach()
        ),
        Reply::Rejected {
            reason: Reject::Denied
        }
    );
    assert_eq!(
        r.step(Request::Describe {}),
        Reply::Rejected {
            reason: Reject::Denied
        }
    );
    assert!(!r.pilot.held());
}

#[test]
fn mint_failure_and_aliases_fail_closed() {
    assert!(crate::AppState::new_pilot_with(
        || Err(crate::buffer::SourceIdError::EntropyUnavailable(
            "fixture".into()
        )),
        Arc::new(FakeClock::default())
    )
    .is_err());
    assert!(Pilot::new(id("1"), id("1"), id("2"), Arc::new(FakeClock::default())).is_err());
}

#[test]
fn stale_stop_and_read() {
    let r = Rig::new();
    let (_src, read) = r.ready();
    let a = r.target();
    assert_eq!(
        r.during(read.clone(), || {
            r.start(1000);
        }),
        Reply::Rejected {
            reason: Reject::StaleView
        }
    );
    let b = r.target();
    assert_ne!(a.reader, b.reader);
    assert_eq!(
        r.step(Request::Stop { target: a }),
        Reply::Rejected {
            reason: Reject::StaleView
        }
    );
    assert_eq!(
        r.step(read),
        Reply::Rejected {
            reason: Reject::StaleView
        }
    );
    assert_eq!(r.target(), b);
    assert!(r.pilot.held());
    assert!(matches!(
        r.step(Request::Read {
            target: b,
            plan_id: 1
        }),
        Reply::ReadOk { .. }
    ));
}
#[test]
fn consume_once() {
    let r = Rig::new();
    let (_src, mut read) = r.ready();
    for count in 1..=2 {
        r.clock.0.fetch_add(1000, SeqCst);
        assert!(matches!(
            r.step(read.clone()),
            Reply::ReadFailed {
                reason: ReadError::Expired,
                ..
            }
        ));
        let Reply::Snapshot {
            consecutive_underruns,
            state: State::Ready { plan },
            target,
            ..
        } = r.query()
        else {
            panic!()
        };
        assert_eq!(consecutive_underruns, count);
        read = Request::Read {
            target,
            plan_id: plan.plan_id,
        };
    }
    assert!(matches!(
        r.query(),
        Reply::Snapshot {
            consecutive_underruns: 2,
            ..
        }
    ));
    assert_eq!(
        r.step(read),
        Reply::Rejected {
            reason: Reject::StalePlan
        }
    );
    let Reply::Snapshot {
        consecutive_underruns: 2,
        state: State::Ready { plan },
        target,
        ..
    } = r.query()
    else {
        panic!()
    };
    let read = Request::Read {
        target,
        plan_id: plan.plan_id,
    };
    let ok = r.during(read.clone(), || {
        assert_eq!(
            r.step(read.clone()),
            Reply::Rejected {
                reason: Reject::Busy
            }
        )
    });
    assert!(matches!(ok, Reply::ReadOk { .. }));
    assert_eq!(
        r.step(read),
        Reply::Rejected {
            reason: Reject::StalePlan
        }
    );
    assert!(matches!(
        r.query(),
        Reply::Snapshot {
            consecutive_underruns: 0,
            ..
        }
    ));
}
#[test]
fn pilot_hold() {
    let app = app_state();
    let p = app.pilot.as_ref().unwrap();
    let step = |req| {
        p.step(
            req,
            caller,
            &app.capture_hold,
            || assert!(app.hold_active()),
        )
    };
    let Reply::Described { target } = step(Request::Describe {}) else {
        panic!()
    };
    assert!(!app.hold_active());
    let Reply::Snapshot { target, .. } = step(Request::Start {
        from: None,
        anchor: Default::default(),
        target,
        mode: Mode::Probe,
        delay_ms: 1,
    }) else {
        panic!()
    };
    assert!(app.hold_active());
    assert_eq!(app.capture_hold.hold_epoch(), 1);
    let Reply::Snapshot { target: next, .. } = step(Request::Start {
        from: None,
        anchor: Default::default(),
        target: target.clone(),
        mode: Mode::Probe,
        delay_ms: 1,
    }) else {
        panic!()
    };
    step(Request::Stop { target });
    assert!(app.hold_active());
    step(Request::Stop { target: next });
    assert!(!app.hold_active());
    app.assignment_started.store(true, SeqCst);
    assert!(app.hold_active());
}
#[test]
fn pilot_never_mutates_creator() {
    let app = app_state();
    let p = app.pilot.as_ref().unwrap();
    let path = app.data_dir.clone();
    let project = || serde_json::to_value(&*app.project.read().unwrap()).unwrap();
    let before = project();
    let mut src = Source::publish(p);
    src.seal(1000);
    src.seal(1000);
    drop(src);
    assert_eq!(before, project());
    assert_eq!(app.buffer.next_seq(), 0);
    assert_eq!(app.buffer.len(), 0);
    assert!(app.delay_session.lock().unwrap().is_none());
    assert!(app.spool.lock().unwrap().is_none());
    assert!(app.archived_spools.lock().unwrap().is_empty());
    assert_eq!(app.last_autosave_epoch_ms.load(SeqCst), 0);
    assert!(!app.assignment_started.load(SeqCst));
    assert_eq!(app.stats.video_frames.load(SeqCst), 0);
    drop(app);
    assert!(!path.exists());
}
#[test]
fn pause_is_not_dvr_pause() {
    let app = app_state();
    let p = app.pilot.as_ref().unwrap();
    let mut src = Source::publish(p);
    app.is_paused.store(true, SeqCst);
    src.seal(1000);
    app.buffer.clear();
    app.is_paused.store(false, SeqCst);
    src.seal(1000);
    let rows = p.feed.view().unwrap().snapshot().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].next_audio_ms, rows[1].audio_ms[0]);
    assert_eq!(rows[0].next_video_ms, rows[1].video_ms[0]);
    assert_eq!(app.buffer.next_seq(), 0);
}

#[test]
fn precision() {
    let r = Rig::new();
    let mut value = json!({"op":"read","target":r.target(),"plan_id":"9007199254740993"});
    value["target"]["revision"] = json!(u64::MAX.to_string());
    let req = serde_json::from_value::<Request>(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(req).unwrap(), value);
    for bad in [
        json!(1),
        json!("01"),
        json!("+1"),
        json!("18446744073709551616"),
    ] {
        let mut v = value.clone();
        v["plan_id"] = bad;
        assert!(serde_json::from_value::<Request>(v).is_err());
    }
    for bad in [
        "A".repeat(32) + "-1",
        "0".repeat(32) + "-1",
        "1".repeat(32) + "-01",
        "bad".into(),
    ] {
        let mut v = value.clone();
        v["target"]["reader"] = json!(bad);
        assert!(serde_json::from_value::<Request>(v).is_err());
    }
    value["target"].as_object_mut().unwrap().remove("reader");
    assert!(serde_json::from_value::<Request>(value).is_err());
    assert!(serde_json::from_value::<Request>(json!({"op":"describe","target":null})).is_err());
    assert!(
        serde_json::from_value::<State>(json!({"kind":"waiting_for_source","plan":null})).is_err()
    );
    assert!(serde_json::from_value::<State>(
        json!({"kind":"warming","buffered_ms":0,"required_ms":1,"reason":"gap"})
    )
    .is_err());
}
#[test]
fn positional_wire_arrays_are_not_objects() {
    let target = json!(["local-program", "2".repeat(32), "1", null, "0"]);
    assert!(serde_json::from_value::<Target>(target.clone()).is_err());
    assert!(serde_json::from_value::<Request>(json!({"op":"query","target":target})).is_err());
    assert!(serde_json::from_value::<Request>(json!(["describe"])).is_err());
    assert!(serde_json::from_value::<Reply>(json!(["disabled"])).is_err());
    assert!(serde_json::from_value::<State>(json!(["waiting_for_source"])).is_err());
    let r = Rig::new();
    let (_src, _) = r.ready();
    let reply = serde_json::to_value(r.query()).unwrap();
    for path in [
        "/state/plan",
        "/state/plan/range",
        "/state/plan/range/axis",
        "/state/plan/range/axis/fence",
    ] {
        let mut bad = reply.clone();
        let field = bad.pointer_mut(path).unwrap();
        let fields = match path.rsplit('/').next().unwrap() {
            "plan" => &[
                "plan_id",
                "range",
                "first_seq",
                "target_seq",
                "last_seq",
                "planned_target_ms",
                "expires_node_ms",
                "avc_sha256",
                "aac_sha256",
                "pair_sha256",
                "stage",
            ][..],
            "range" => &["axis", "start_ms", "end_ms"],
            "axis" => &["station_id", "session_id", "fence"],
            _ => &[
                "source_id",
                "ring_generation",
                "publisher_epoch",
                "codec_epoch",
            ],
        };
        *field = Value::Array(fields.iter().map(|&k| field[k].clone()).collect());
        assert!(serde_json::from_value::<Reply>(bad).is_err(), "{path}");
    }
}
#[test]
fn wire() {
    let path = std::env::var_os("RETAKEFORGE_DELAY_FIXTURE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../scripts/fixtures/delay-fenced.json")
        });
    let suites: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let mut steps = 0;
    for suite in [
        "wire",
        "zero",
        "epochs",
        "mount_race",
        "read_failure",
        "precision",
        "presentation",
    ] {
        let r = Rig::new();
        let mut src = None;
        for (i, row) in suites[suite].as_array().unwrap().iter().enumerate() {
            steps += 1;
            for event in row["events"].as_array().unwrap() {
                match event.as_str().unwrap() {
                    "publish" => src = Some(Source::publish(&r.pilot)),
                    "seal" => src.as_mut().unwrap().seal(1000),
                    "disconnect" => src = None,
                    "expire" => {
                        r.clock.0.fetch_add(1000, SeqCst);
                    }
                    "freeze" | "drift" | "resume" => (),
                    other => panic!("unknown fixture event {other}"),
                }
            }
            let request: Request = serde_json::from_value(row["request"].clone()).unwrap();
            assert_eq!(serde_json::to_value(&request).unwrap(), row["request"]);
            let reply = r.step(request);
            assert_eq!(
                serde_json::to_value(&reply).unwrap(),
                row["reply"],
                "{suite} step {i}"
            );
            assert_eq!(
                serde_json::from_value::<Reply>(row["reply"].clone()).unwrap(),
                reply
            );
        }
    }
    assert_eq!(steps, 40);
}

// The checked-in FLV has two 15-frame closed GOPs. Re-clock the first to
// 30fps for decode tests. Longer timing-only fixtures repeat inter frames.
struct Program {
    source: Source,
    video: Vec<&'static [u8]>,
    base: u64,
    frames: u64,
    v: u64,
    a: u64,
    /// Frames the sender never encodes. Like OBS, it counts only encoded frames between keyframes.
    skip: Vec<u64>,
    /// Every picture gets this many bytes more, in a unit that players skip.
    filler: usize,
}
impl Program {
    fn new(r: &Rig, base: u64, frames: u64) -> Self {
        let mut data = &include_bytes!("../../tests/fixtures/media-backend.flv")[13..];
        let mut video = Vec::new();
        while data.len() >= 15 && video.len() < 15 {
            let len = u32::from_be_bytes([0, data[1], data[2], data[3]]) as usize;
            if data[0] == 9 && data[12] == 1 {
                video.push(&data[11..11 + len]);
            }
            data = &data[15 + len..];
        }
        Self {
            source: Source::publish(&r.pilot),
            video,
            base,
            frames,
            v: 0,
            a: 0,
            skip: Vec::new(),
            filler: 0,
        }
    }
    fn heavy(r: &Rig, filler: usize) -> Self {
        Self {
            filler,
            ..Self::new(r, 0, 30)
        }
    }
    fn until(&mut self, end: u64) {
        loop {
            let v = (self.v * 1000 + 15) / 30;
            let a = (self.a * 64 + 1) / 3;
            // Send the boundary AAC witness ahead of the IDR when interleaved.
            if a <= v + 23 && a <= end + 22 {
                self.source
                    .tx
                    .packet(false, (self.base + a) as u32, sample(&[0xaf, 1]))
                    .unwrap();
                self.a += 1;
            } else if self.skip.contains(&self.v) {
                self.v += 1;
            } else if v <= end {
                let skipped = self.skip.iter().filter(|&&s| s < self.v).count() as u64;
                let index = ((self.v - skipped) % self.frames).min(14) as usize;
                let mut picture = self.video[index].to_vec();
                if self.filler > 0 {
                    picture.extend((self.filler as u32).to_be_bytes());
                    picture.push(12);
                    picture.resize(picture.len() + self.filler - 1, 0xff);
                }
                self.source
                    .tx
                    .packet(true, (self.base + v) as u32, &picture)
                    .unwrap();
                self.v += 1;
            } else {
                break;
            }
        }
    }
}
use super::media::Get;
fn mirror() -> Option<VerifiedBinding> {
    Some(VerifiedBinding::stage())
}
impl Rig {
    fn stage_step(&self, request: Request) -> Reply {
        self.pilot.step(request, mirror, &self.hold, || {})
    }
    fn stage_start(&self, delay_ms: u64) -> Reply {
        let Reply::Described { target } = self.stage_step(Request::Describe {}) else {
            panic!()
        };
        self.stage_step(Request::Start {
            from: None,
            anchor: Default::default(),
            target,
            mode: Mode::Stage,
            delay_ms,
        })
    }
    fn get(&self, route: Get) -> Result<Vec<u8>, u16> {
        self.pilot
            .serve(route, self.pilot.reserve()?, mirror, || {})
    }
    fn program(&self, frames: u64) -> (Program, Target, Plan) {
        let mut src = Program::new(self, 0, frames);
        src.until(24000);
        let (target, plan) = stage_ready(self.stage_start(12000));
        (src, target, plan)
    }
}
fn stage_ready(reply: Reply) -> (Target, Plan) {
    let Reply::Snapshot {
        state: State::Ready { plan },
        target,
        mode: Mode::Stage,
        buffer_sufficient: true,
        ..
    } = reply
    else {
        panic!("{reply:?}")
    };
    (target, plan)
}
fn route(t: &Target, p: &Plan, track: Track, seq: Option<u64>) -> Get {
    Get {
        reader: t.reader.unwrap(),
        revision: t.revision,
        plan_id: p.plan_id,
        track,
        seq,
    }
}
#[test]
fn stage_route_scope() {
    use crate::protocol::pilot::{parse, response};
    use tauri::http::{header, Request as Http};
    let r = Rig::new();
    let (_src, t, p) = r.program(30);
    let first = route(&t, &p, Track::V, Some(p.first_seq));
    let path = format!("/delay/v1/{}-1/1/1/frag/v/{}", id("1"), p.first_seq);
    let request = |path: &str| {
        Http::builder()
            .uri(format!("rfcache://localhost{path}"))
            .header("origin", super::playhead::ORIGIN)
    };
    let req = request(&path).body(vec![]).unwrap();
    assert_eq!(parse("main", &req), Ok(Some(first)));
    assert_eq!(parse("other", &req), Err(403));
    for bad in [
        "/frag/v/1",
        "/init/a",
        "/thumb/1",
        "/mirror/frame",
        "/health?",
        &format!("{path}?base=1"),
        &format!("{path}/"),
        &path.replace("/1/1/", "/01/1/"),
    ] {
        assert_eq!(
            parse("main", &request(bad).body(vec![]).unwrap()),
            Err(400),
            "{bad}"
        );
    }
    assert_eq!(
        parse(
            "main",
            &request(&path)
                .header("range", "bytes=1-")
                .body(vec![])
                .unwrap()
        ),
        Err(400)
    );
    assert_eq!(
        parse("main", &request(&path).method("POST").body(vec![]).unwrap()),
        Err(405)
    );
    assert_eq!(
        parse(
            "main",
            &request(&path)
                .header("origin", "https://example.org")
                .body(vec![])
                .unwrap()
        ),
        Err(403)
    );
    let origin = req.headers().get(header::ORIGIN);
    let health = response(
        origin,
        parse("main", &request("/health").body(vec![]).unwrap()).unwrap(),
        Ok(vec![]),
    );
    assert_eq!(health.status(), 204);
    assert_eq!(health.headers()["x-rf-proto"], "1");
    assert_eq!(health.headers()["cache-control"], "no-store");
    assert_eq!(
        health.headers()["access-control-allow-origin"],
        super::playhead::ORIGIN
    );
    assert_eq!(
        r.pilot.serve(
            first,
            r.pilot.reserve().unwrap(),
            || Some(VerifiedBinding::denied()),
            || {}
        ),
        Err(403)
    );
    assert_eq!(
        r.get(Get {
            revision: 2,
            ..first
        }),
        Err(409)
    );
    assert_eq!(
        r.get(Get {
            seq: Some(p.last_seq + 1),
            ..first
        }),
        Err(409)
    );
    assert_eq!(
        r.get(Get {
            seq: Some(p.first_seq + 1),
            ..first
        }),
        Err(409)
    );
    let init = Get { seq: None, ..first };
    let resp = response(origin, Some(init), r.get(init));
    assert_eq!(resp.status(), 200);
    assert!(!resp.headers().contains_key("x-rf-seq"));
    let resp = response(origin, Some(first), r.get(first));
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["content-type"], "video/mp4");
    assert_eq!(resp.headers()["x-rf-plan"], "1");
    assert_eq!(resp.headers()["x-rf-seq"], p.first_seq.to_string());
    assert_eq!(r.get(first).unwrap(), *resp.body());
    let busy = r.pilot.reserve().unwrap();
    assert_eq!(r.get(first), Err(503));
    drop(busy);
    r.clock.0.store(1000, SeqCst);
    assert_eq!(r.get(init), Err(410));
    assert_eq!(r.get(first), Err(410));
    assert!(response(origin, Some(first), Err(409)).body().is_empty());
}
#[test]
fn renewal_keeps_origin() {
    for (delay, required) in [(12000, 23000), (45000, 56000)] {
        let r = Rig::new();
        let mut src = Program::new(&r, 0, 30);
        src.until(required - 1000);
        let Reply::Snapshot {
            target,
            state: State::Warming { required_ms, .. },
            buffer_sufficient: false,
            ..
        } = r.stage_start(delay)
        else {
            panic!()
        };
        assert_eq!(required_ms, required);
        src.until(required);
        let query = || {
            stage_ready(r.stage_step(Request::Query {
                target: target.clone(),
            }))
        };
        let (_, a) = query();
        assert_eq!(a.planned_target_ms, required - delay);
        let origin = a.stage.as_ref().unwrap().origin_ms;
        assert_eq!(origin, required - delay - 1000);
        assert_eq!(a.stage.as_ref().unwrap().rows[0].n, 1);
        let get = route(&target, &a, Track::V, Some(a.first_seq));
        let bytes = r.get(get).unwrap();
        r.get(Get {
            track: Track::A,
            ..get
        })
        .unwrap();
        src.until(required + 1000);
        let (same, b) = query();
        assert_eq!(same, target);
        assert_eq!(r.get(get).unwrap(), bytes);
        assert_eq!(b.first_seq, a.first_seq + 1);
        let stage = b.stage.as_ref().unwrap();
        assert_eq!(stage.origin_ms, origin);
        assert_eq!(stage.rows[0].n, 2);
        let (_, c) = query();
        assert_eq!(r.get(get), Err(409));
        let next = route(&target, &c, Track::V, Some(c.first_seq));
        assert_eq!(
            r.get(next).unwrap(),
            r.get(Get {
                plan_id: b.plan_id,
                ..next
            })
            .unwrap()
        );
        // A real reader consumes both tracks as coverage rolls forward.
        let mut rolled = c;
        for at in ((required + 2000)..=72000).step_by(1000) {
            for track in [Track::V, Track::A] {
                r.get(route(&target, &rolled, track, Some(rolled.first_seq)))
                    .unwrap();
            }
            src.until(at);
            rolled = query().1;
        }
        let stage = rolled.stage.unwrap();
        assert_eq!(stage.origin_ms, origin);
        assert_eq!(stage.rows[0].n as u64, rolled.first_seq - a.first_seq + 1);
    }
}
#[test]
fn stale_mux() {
    for event in 0..5 {
        let r = Rig::new();
        let (mut src, t, p) = r.program(30);
        let get = route(&t, &p, Track::V, Some(p.first_seq));
        let calls = std::cell::Cell::new(0);
        let result = r.pilot.serve(
            get,
            r.pilot.reserve().unwrap(),
            || {
                calls.set(calls.get() + 1);
                if event == 4 && calls.get() == 2 {
                    return caller();
                }
                mirror()
            },
            || match event {
                0 => src.until(73000),
                1 => r.pilot.feed.reset().unwrap(),
                2 => {
                    r.stage_step(Request::Stop { target: t.clone() });
                }
                3 => r.clock.0.store(1000, SeqCst),
                _ => (),
            },
        );
        assert_eq!(result, Err([410, 409, 409, 410, 403][event]));
        assert!(r.pilot.reserve().is_ok());
    }
}
fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_be_bytes(b[i..i + 4].try_into().unwrap())
}
fn mp4_box<'a>(mut bytes: &'a [u8], name: &[u8; 4]) -> &'a [u8] {
    while !bytes.is_empty() {
        let len = u32_at(bytes, 0) as usize;
        assert!(len >= 8 && len <= bytes.len());
        if &bytes[4..8] == name {
            return &bytes[8..len];
        }
        bytes = &bytes[len..];
    }
    panic!("missing {name:?}")
}
fn inspect(bytes: &[u8], track: Track, n: u32, expected: &[u8]) -> (u64, u64) {
    let moof = mp4_box(bytes, b"moof");
    let traf = mp4_box(moof, b"traf");
    assert_eq!(u32_at(mp4_box(moof, b"mfhd"), 4), n);
    let tfhd = mp4_box(traf, b"tfhd");
    assert_eq!(u32_at(tfhd, 0), 0x020000);
    assert_eq!(u32_at(tfhd, 4), if track == Track::V { 1 } else { 2 });
    let tfdt = mp4_box(traf, b"tfdt");
    assert_eq!(tfdt[0], 1);
    let start = u64::from_be_bytes(tfdt[4..12].try_into().unwrap());
    let trun = mp4_box(traf, b"trun");
    assert_eq!(u32_at(trun, 0), 0x701);
    assert_eq!(u32_at(trun, 8), u32_at(bytes, 0) + 8);
    assert_eq!(trun.len(), 12 + 12 * u32_at(trun, 4) as usize);
    let mut end = start;
    let mut size = 0;
    for (i, entry) in trun[12..].chunks_exact(12).enumerate() {
        end += u32_at(entry, 0) as u64;
        size += u32_at(entry, 4) as usize;
        assert_eq!(
            u32_at(entry, 8),
            if i == 0 || track == Track::A {
                0x02000000
            } else {
                0x01010000
            }
        );
    }
    assert_eq!(size, expected.len());
    assert_eq!(mp4_box(bytes, b"mdat"), expected);
    (start, end)
}
#[test]
fn adjacent_av_boxes() {
    use crate::stitcher::fmp4::stage;
    let r = Rig::new();
    let (_src, t, p) = r.program(30);
    let stage = p.stage.as_ref().unwrap();
    let mut ends = [0; 2];
    for (i, row) in stage.rows.iter().take(2).enumerate() {
        let (proof, gop) = {
            let view = r.pilot.feed.view().unwrap();
            let proof = view
                .snapshot()
                .unwrap()
                .into_iter()
                .find(|v| v.row.seq == row.seq)
                .unwrap();
            let gop = view.observe(&proof, view.init().unwrap()).unwrap();
            (proof, gop)
        };
        assert_eq!(row.video_pts_ms.last().unwrap() - row.v_start_ms, 967);
        assert_eq!(row.v_end_ms - row.v_start_ms, 1000);
        for track in [Track::V, Track::A] {
            let v = track == Track::V;
            let expected: Vec<_> = gop
                .gop
                .frames
                .iter()
                .filter(|f| f.is_video == v)
                .flat_map(|f| f.data[if v { 5 } else { 2 }..].iter().copied())
                .collect();
            let bytes = r.get(route(&t, &p, track, Some(row.seq))).unwrap();
            let (start, end) = inspect(&bytes, track, row.n, &expected);
            if i > 0 {
                assert_eq!(start, ends[track as usize]);
            }
            ends[track as usize] = end;
            assert_eq!(
                end,
                if v {
                    (row.v_end_ms - stage.origin_ms) * 90
                } else {
                    (row.a_end_ms - stage.origin_ms) * 48
                }
            );
        }
        // An earlier first audio DTS must not get rounded up to video time.
        let mut leading = (*proof).clone();
        let mut shifted = gop.gop.frames.clone();
        for ms in &mut leading.audio_ms {
            *ms -= 21;
        }
        leading.next_audio_ms -= 21;
        for frame in shifted.iter_mut().filter(|f| !f.is_video) {
            frame.timestamp_ms -= 21;
        }
        let origin = leading.audio_ms[0];
        for track in [stage::Track::Video, stage::Track::Audio] {
            let bytes = stage::fragment(track, row.n, origin, &leading, &shifted).unwrap();
            let tfdt = mp4_box(mp4_box(mp4_box(&bytes, b"moof"), b"traf"), b"tfdt");
            let tick = u64::from_be_bytes(tfdt[4..].try_into().unwrap());
            assert_eq!(
                tick,
                if track == stage::Track::Video {
                    (leading.video_ms[0] - origin) * 90
                } else {
                    0
                }
            );
        }
        let mut missing = (*proof).clone();
        missing.audio_ms.clear();
        assert!(stage::timing(&missing).is_err());
        let mut trap = (*proof).clone();
        trap.next_video_ms -= 33;
        assert!(stage::timing(&trap).is_err());
        let mut bad = gop.gop.frames.clone();
        bad.iter_mut().find(|f| f.is_video).unwrap().data[4] = 1;
        assert!(stage::fragment(stage::Track::Video, 1, stage.origin_ms, &proof, &bad).is_err());
    }
}
#[test]
fn a_skipped_frame_plays_as_a_longer_one() {
    let r = Rig::new();
    let mut src = Program::new(&r, 0, 30);
    src.skip = vec![345];
    src.until(24000);
    let (t, p) = stage_ready(r.stage_start(12000));
    let rows = &p.stage.as_ref().unwrap().rows;
    let row = rows
        .iter()
        .find(|row| row.v_end_ms - row.v_start_ms > 1001)
        .unwrap();
    assert_eq!(row.video_pts_ms.len(), 30);
    // The player fetches in order, so the uneven interval has to be one of the first.
    assert!(rows[..2].iter().any(|first| first.seq == row.seq));
    for first in &rows[..2] {
        for track in [Track::V, Track::A] {
            r.get(route(&t, &p, track, Some(first.seq))).unwrap();
        }
    }
}
#[test]
fn look_back_plays_a_skipped_frame() {
    let r = Rig::new();
    let mut src = Program::new(&r, 0, 30);
    src.skip = vec![250];
    src.until(24000);
    let (target, p) = stage_ready(r.stage_start(12000));
    let reply = r.stage_step(Request::LookBack {
        target,
        axis: p.range.axis.clone(),
        switch_id: id("4"),
        cursor_ms: 8200,
    });
    let Reply::ReplayWindow {
        plan: Some(plan), ..
    } = reply
    else {
        panic!("{reply:?}")
    };
    let rows = &plan.stage.as_ref().unwrap().rows;
    assert!(rows.iter().any(|row| row.v_end_ms - row.v_start_ms > 1001));
}
#[test]
fn a_held_start_moves_past_a_bad_moment() {
    let r = Rig::new();
    let (mut src, target) = r.held_program();
    // Every other frame is missing between 30 and 31 seconds.
    src.skip = (900..930).step_by(2).collect();
    src.until(35000);
    let query = || {
        r.desk(Request::Query {
            target: target.clone(),
        })
    };
    let warming = query();
    let Reply::Snapshot {
        anchor_seq: Some(anchor),
        state: State::Warming { .. },
        ..
    } = warming
    else {
        panic!("{warming:?}")
    };
    assert!(anchor > 27);
    src.until(48000);
    let (same, plan) = stage_ready(query());
    assert_eq!(same, target);
    assert!(plan.first_seq >= anchor);
}
#[test]
fn a_held_start_outlives_its_first_frame_in_the_buffer() {
    let r = Rig::new();
    let (mut src, target) = r.held_program();
    src.until(41000);
    let (target, plan) = stage_ready(r.desk(Request::Query { target }));
    let Reply::ReplayWindow { target: back, .. } = r.desk(Request::LookBack {
        target,
        axis: plan.range.axis.clone(),
        switch_id: id("4"),
        cursor_ms: 28000,
    }) else {
        panic!()
    };
    src.until(95000);
    stage_ready(r.desk(Request::ReturnLive {
        target: back,
        switch_id: id("5"),
    }));
}
#[test]
fn a_bad_moment_costs_one_refill_instead_of_the_whole_buffer() {
    let r = Rig::new();
    let mut src = Program::new(&r, 0, 30);
    // Every other frame is missing for a second, which is no longer 30 fps video.
    src.skip = (60..90).step_by(2).collect();
    src.until(5000);
    assert!(matches!(
        r.stage_start(12000),
        Reply::Snapshot {
            state: State::Warming { .. },
            ..
        }
    ));
    src.until(32000);
    stage_ready(r.stage_start(12000));
}
#[test]
fn only_steady_thirty_fps_with_rare_gaps_is_playable() {
    use crate::stitcher::fmp4::stage;
    let r = Rig::new();
    let (_src, _, _) = r.program(30);
    let row = r.pilot.feed.view().unwrap().snapshot().unwrap()[1].clone();
    assert!(stage::timing(&row).is_ok());
    let with = |spans: &[u64]| {
        let mut row = (*row).clone();
        let mut at = row.video_ms[0];
        row.video_ms = spans
            .iter()
            .map(|ms| {
                let start = at;
                at += ms;
                start
            })
            .collect();
        row.next_video_ms = at;
        row.audio_ms = (0..)
            .map(|i| row.audio_ms[0] + (i * 64 + 1) / 3)
            .take_while(|ms| *ms < at)
            .collect();
        row.next_audio_ms = row.audio_ms.last().unwrap() + 21;
        row
    };
    let mut one_skipped = vec![33; 30];
    one_skipped[12] = 67;
    assert!(stage::timing(&with(&one_skipped)).is_err());
    assert!(stage::playable(&with(&one_skipped)).is_ok());
    assert!(stage::even_ms(&with(&one_skipped)) <= 1001);
    // 25 fps, 60 fps, 15 fps, and a break longer than a quarter of a second.
    assert!(stage::playable(&with(&[40; 25])).is_err());
    assert!(stage::playable(&with(&[17; 60])).is_err());
    assert!(stage::playable(&with(&[67; 15])).is_err());
    one_skipped[12] = 201;
    assert!(stage::playable(&with(&one_skipped)).is_err());
    // Each gap is short enough, but together they make the interval too long to read ahead.
    let mut many_skipped = vec![33; 30];
    many_skipped[..5].fill(167);
    assert!(stage::playable(&with(&many_skipped)).is_err());
}
#[test]
fn wrap_or_republish() {
    let r = Rig::new();
    let mut src = Program::new(&r, u32::MAX as u64 - 5000, 30);
    src.until(24000);
    let (t, p) = stage_ready(r.stage_start(12000));
    assert!(p.range.start_ms > u32::MAX as u64);
    let get = route(&t, &p, Track::V, Some(p.first_seq));
    assert!(r.get(get).is_ok());
    drop(src);
    let mut other = Program::new(&r, 0, 30);
    other.until(24000);
    assert_eq!(r.get(Get { seq: None, ..get }), Err(409));
    assert_eq!(r.get(get), Err(409));
    for _ in 0..2 {
        assert!(matches!(
            r.stage_step(Request::Query { target: t.clone() }),
            Reply::Snapshot {
                state: State::Discontinuity { .. },
                ..
            }
        ));
    }
    let (new, _) = stage_ready(r.stage_start(12000));
    assert_ne!(new.reader, t.reader);
}
#[test]
fn stage_decode() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let r = Rig::new();
    let (_src, t, p) = r.program(15);
    let mut streams = [Vec::new(), Vec::new()];
    for track in [Track::V, Track::A] {
        let init = r.get(route(&t, &p, track, None)).unwrap();
        let moov = mp4_box(&init, b"moov");
        assert!(!mp4_box(&init, b"ftyp").is_empty());
        assert_eq!(
            u32_at(mp4_box(mp4_box(moov, b"mvex"), b"trex"), 4),
            track as u32 + 1
        );
        let header = if track == Track::V {
            &sample(&[0x17, 0])[5..]
        } else {
            &sample(&[0xaf, 0])[2..]
        };
        assert!(moov.windows(header.len()).any(|b| b == header));
        streams[track as usize] = init;
    }
    for seq in p.first_seq..=p.first_seq + 1 {
        for track in [Track::V, Track::A] {
            streams[track as usize].extend(r.get(route(&t, &p, track, Some(seq))).unwrap());
        }
    }
    for (i, bytes) in streams.iter().enumerate() {
        for (tool, args) in [
            (
                "ffprobe",
                vec![
                    "-v",
                    "error",
                    "-count_frames",
                    "-show_entries",
                    "stream=codec_name,nb_read_frames,width,height,channels,sample_rate",
                    "-of",
                    "json",
                    "pipe:0",
                ],
            ),
            (
                "ffmpeg",
                vec!["-v", "error", "-xerror", "-i", "pipe:0", "-f", "null", "-"],
            ),
        ] {
            let mut child = Command::new(tool)
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap_or_else(|e| panic!("Gate 1 requires {tool}: {e}"));
            child.stdin.take().unwrap().write_all(bytes).unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success() && output.stderr.is_empty(),
                "{tool}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            if tool == "ffprobe" {
                let info: Value = serde_json::from_slice(&output.stdout).unwrap();
                let stream = &info["streams"][0];
                assert_eq!(stream["codec_name"], ["h264", "aac"][i]);
                if i == 0 {
                    assert_eq!(stream["width"], 96);
                    assert_eq!(stream["height"], 64);
                    assert_eq!(stream["nb_read_frames"], "30");
                } else {
                    assert_eq!(stream["sample_rate"], "48000");
                    assert_eq!(stream["channels"], 2);
                    assert!(
                        stream["nb_read_frames"]
                            .as_str()
                            .unwrap()
                            .parse::<usize>()
                            .unwrap()
                            >= 46
                    );
                }
            }
        }
    }
}

#[test]
fn stage_feedback_wire_and_pair_accounting() {
    let r = Rig::new();
    let (mut src, t, p) = r.program(30);
    let stage = p.stage.as_ref().unwrap();
    assert_eq!(
        r.stage_step(Request::Clock {}),
        Reply::Clocked { node_ms: 0 }
    );
    assert_eq!(
        r.stage_step(Request::Read {
            target: t.clone(),
            plan_id: p.plan_id
        }),
        Reply::Rejected {
            reason: Reject::InvalidMode
        }
    );
    assert_eq!(
        serde_json::from_value::<Plan>(serde_json::to_value(&p).unwrap()).unwrap(),
        p
    );
    let mut invalid = serde_json::to_value(&p).unwrap();
    invalid["stage"]["rows"][0] = json!([]);
    assert!(serde_json::from_value::<Plan>(invalid).is_err());
    let first = p.first_seq;
    let event = |seq, track, kind| TraceEvent {
        plan_id: p.plan_id,
        seq,
        track,
        kind,
        at_node_ms: 0,
        bytes: 0,
        duration_ms: 0,
    };
    let report = |presented, events| Request::Feedback {
        target: t.clone(),
        presented,
        events,
    };
    let failed = event(first, Track::V, EventKind::Failed);
    let wire = serde_json::to_value(report(None, vec![failed.clone(); 64])).unwrap();
    assert!(serde_json::from_value::<Request>(wire.clone()).is_ok());
    for (path, bad) in [
        ("/presented", json!([])),
        ("/events/0", json!([])),
        ("/events/0/track", json!("video")),
        ("/events/0/kind", json!("presented")),
        ("/events/0/seq", json!(1)),
        ("/events", json!(vec![failed.clone(); 65])),
    ] {
        let mut invalid = wire.clone();
        *invalid.pointer_mut(path).unwrap() = bad;
        assert!(
            serde_json::from_value::<Request>(invalid).is_err(),
            "{path}"
        );
    }
    let mut missing = wire.clone();
    missing.as_object_mut().unwrap().remove("presented");
    assert!(serde_json::from_value::<Request>(missing).is_err());
    let rejected = Reply::Rejected {
        reason: Reject::StalePlan,
    };
    assert_eq!(r.stage_step(report(None, vec![failed.clone()])), rejected);
    for seq in first..=first + 1 {
        for track in [Track::V, Track::A] {
            r.get(route(&t, &p, track, Some(seq))).unwrap();
        }
    }
    let poll = || {
        let Reply::Snapshot {
            consecutive_underruns,
            ..
        } = r.stage_step(Request::Query { target: t.clone() })
        else {
            panic!()
        };
        consecutive_underruns
    };
    let callback = |sample_ms, ordinal, submitted_node_ms| {
        Some(Presented {
            plan_id: p.plan_id,
            seq: first + 1,
            sample_ms,
            ordinal,
            submitted_node_ms,
        })
    };
    let accepted = |node_ms, drift_ms| Reply::Accepted {
        target: t.clone(),
        node_ms,
        drift_ms,
    };
    for _ in 0..2 {
        assert_eq!(
            r.stage_step(report(None, vec![failed.clone()])),
            accepted(0, None)
        );
        assert_eq!(poll(), 1);
    }
    let append = |track| event(first + 1, track, EventKind::Appended);
    assert_eq!(
        r.stage_step(report(None, vec![append(Track::V)])),
        accepted(0, None)
    );
    assert_eq!(poll(), 1);
    assert_eq!(
        r.stage_step(report(callback(12003, 1, 0), vec![append(Track::A)])),
        rejected
    );
    assert_eq!(poll(), 1);
    assert_eq!(
        r.stage_step(report(callback(12000, 1, 0), vec![append(Track::A)])),
        accepted(0, Some(0.0))
    );
    assert_eq!(poll(), 0);
    // The callback precedes the newer edge. Joining to the newest edge would
    // incorrectly yield zero, and a repeated ordinal must not contribute twice.
    r.clock.0.store(35, SeqCst);
    src.until(24033);
    r.pilot.sample_edge();
    let pts = stage.rows[1].video_pts_ms[1];
    assert_eq!(pts, 12033);
    let feedback = report(callback(pts, 2, 33), vec![]);
    assert_eq!(r.stage_step(feedback.clone()), accepted(35, Some(-16.5)));
    assert_eq!(r.stage_step(feedback), rejected);
    assert_eq!(
        r.stage_step(report(callback(pts + 2, 3, 35), vec![])),
        rejected
    );
    // A delayed callback has metadata rights, not a renewed byte lease.
    r.clock.0.store(1100, SeqCst);
    src.until(25100);
    r.pilot.sample_edge();
    assert_eq!(
        r.stage_step(report(callback(12067, 3, 70), vec![])),
        accepted(1100, None)
    );
    let removed = [Track::V, Track::A].map(|track| event(first + 1, track, EventKind::Removed));
    assert_eq!(
        r.stage_step(report(None, removed.to_vec())),
        accepted(1100, None)
    );
    assert_eq!(
        r.stage_step(report(callback(12100, 4, 100), vec![])),
        rejected
    );
    let _ = r.stage_start(12000);
    assert_eq!(
        r.stage_step(report(None, vec![])),
        Reply::Rejected {
            reason: Reject::StaleView
        }
    );
}
#[test]
fn stage_limit_rounds_up_to_the_last_whole_gop() {
    use super::fenced::History;
    let r = Rig::new();
    let mut src = Source::publish(&r.pilot);
    src.seal(900);
    let target = r.target();
    let h = LiveHistory {
        view: r.pilot.feed.view().unwrap(),
        target: &target,
        media: &Arc::new(Semaphore::new(1)),
    };
    let mut measured = h.coverage(&h.axis()).unwrap();
    Arc::make_mut(&mut measured.rows[0]).size = 2_140_000;
    let mut c = Coverage::measure(&h.axis(), measured.rows, measured.edge).unwrap();
    assert_eq!(c.duration_ms, 900);
    assert_eq!(c.limits.1 / c.bytes, 62);
    assert_eq!(c.stage_admitted(55_800), Ok(false));
    assert_eq!(c.stage_admitted(56_000), Err(ReadError::Limit));
    c.limits.1 = 63 * c.bytes;
    assert_eq!(c.stage_admitted(56_000), Ok(false));
}

#[test]
fn stage_limits_and_expired_failure_are_bounded() {
    use super::fenced::History;
    let r = Rig::new();
    let (mut src, t, p) = r.program(30);
    let media = Arc::new(Semaphore::new(1));
    let mut coverage = {
        let h = LiveHistory {
            view: r.pilot.feed.view().unwrap(),
            target: &t,
            media: &media,
        };
        h.coverage(&h.axis()).unwrap()
    };
    assert_eq!(coverage.stage_admitted(56000), Ok(false));
    coverage.limits.1 = coverage.bytes;
    assert_eq!(coverage.stage_admitted(56000), Err(ReadError::Limit));
    coverage.limits.1 = 128 * 1024 * 1024;
    coverage.limits.2 = 22;
    assert_eq!(coverage.stage_admitted(23000), Err(ReadError::Limit));
    coverage.limits.2 = 90;
    coverage.peak_bps = 100_000_000;
    assert_eq!(coverage.stage_admitted(23000), Err(ReadError::Limit));
    r.clock.0.store(1000, SeqCst);
    // Expire the GET without rolling past the cursor before the signal loss.
    src.until(24967);
    for track in [Track::V, Track::A] {
        assert_eq!(r.get(route(&t, &p, track, Some(p.first_seq))), Err(410));
    }
    assert!(matches!(
        r.stage_step(Request::Query { target: t.clone() }),
        Reply::Snapshot {
            consecutive_underruns: 1,
            ..
        }
    ));
    r.clock.0.store(1251, SeqCst);
    r.pilot.sample_edge();
    assert!(matches!(
        r.stage_step(Request::Query { target: t }),
        Reply::Snapshot {
            state: State::Discontinuity {
                reason: ReadError::SignalLost
            },
            ..
        }
    ));
}

#[test]
fn issued_ledger_never_restores_read_rights() {
    let r = Rig::new();
    let (mut src, t, p) = r.program(30);
    for i in 0..14 {
        let (_, renewed) = stage_ready(r.stage_step(Request::Query { target: t.clone() }));
        assert_eq!(renewed.first_seq, p.first_seq + i);
        for track in [Track::V, Track::A] {
            r.get(route(&t, &renewed, track, Some(renewed.first_seq)))
                .unwrap();
        }
        src.until(25000 + i * 1000);
    }
    let evicted = TraceEvent {
        plan_id: 2,
        seq: p.first_seq,
        track: Track::V,
        kind: EventKind::Appended,
        at_node_ms: 0,
        bytes: 0,
        duration_ms: 0,
    };
    let reply = r.stage_step(Request::Feedback {
        target: t.clone(),
        presented: None,
        events: vec![evicted],
    });
    assert_eq!(
        reply,
        Reply::Rejected {
            reason: Reject::StalePlan
        }
    );
    assert_eq!(r.get(route(&t, &p, Track::V, Some(p.first_seq))), Err(409));
}

#[test]
fn delayed_get_cannot_revoke_replacement_before_acquisition() {
    let r = Rig::new();
    let (_src, a, plan) = r.program(30);
    let get = route(&a, &plan, Track::V, Some(plan.first_seq));
    let barrier = std::sync::Barrier::new(2);
    let replacement = || Some(VerifiedBinding::replacement());
    let step = |req| r.pilot.step(req, replacement, &r.hold, || {});
    std::thread::scope(|scope| {
        let delayed = scope.spawn(|| {
            r.pilot.serve(
                get,
                r.pilot.reserve()?,
                || {
                    let binding = mirror();
                    barrier.wait();
                    barrier.wait();
                    binding
                },
                || panic!("stale request reached mux"),
            )
        });
        barrier.wait();
        let stopped = r.stage_step(Request::Stop { target: a.clone() });
        let mut idle = a.clone();
        idle.reader = None;
        idle.revision += 1;
        let started = step(Request::Start {
            from: None,
            anchor: Default::default(),
            target: idle.clone(),
            mode: Mode::Stage,
            delay_ms: 12000,
        });
        barrier.wait();
        assert_eq!(stopped, Reply::Stopped { target: idle });
        let (b, _) = stage_ready(started);
        assert_eq!(delayed.join().unwrap(), Err(409));
        assert_eq!(stage_ready(step(Request::Query { target: b.clone() })).0, b);
    });
}

#[test]
fn renewal_loses_cursor_when_last_bridge_retires_or_expires() {
    for expired in [false, true] {
        let r = Rig::new();
        let (mut src, t, p) = r.program(30);
        r.get(route(&t, &p, Track::V, Some(p.first_seq))).unwrap();
        if expired {
            r.clock.0.store(1000, SeqCst);
        }
        src.until(25000);
        let query = || r.stage_step(Request::Query { target: t.clone() });
        if !expired {
            stage_ready(query());
        }
        assert!(matches!(
            query(),
            Reply::Snapshot {
                state: State::Discontinuity {
                    reason: ReadError::Gap
                },
                ..
            }
        ));
        assert_eq!(r.get(route(&t, &p, Track::A, Some(p.first_seq))), Err(409));
    }
}

#[test]
fn exhausted_half_second_ring_is_not_warming() {
    let r = Rig::new();
    let mut src = Program::new(&r, 0, 15);
    src.until(46000);
    assert!(matches!(
        r.stage_start(45000),
        Reply::Snapshot {
            state: State::Discontinuity {
                reason: ReadError::Limit
            },
            ..
        }
    ));
}

#[test]
fn feedback_before_query_reports_stale_plan_on_source_break() {
    let r = Rig::new();
    let (src, t, _) = r.program(30);
    drop(src);
    let reply = r.stage_step(Request::Feedback {
        target: t.clone(),
        presented: None,
        events: vec![],
    });
    assert_eq!(
        serde_json::to_value(reply).unwrap(),
        json!({"kind":"rejected", "reason":"stale_plan"})
    );
    let mut fresh = Program::new(&r, 0, 30);
    fresh.until(24000);
    let (replacement, _) = stage_ready(r.stage_step(Request::Start {
        from: None,
        anchor: Default::default(),
        target: t.clone(),
        mode: Mode::Stage,
        delay_ms: 12000,
    }));
    assert_ne!(replacement.reader, t.reader);
}

fn pair_report(t: &Target, p: &Plan, at: u64, submitted: u64) -> Request {
    Request::Feedback {
        target: t.clone(),
        presented: Some(Presented {
            plan_id: p.plan_id,
            seq: p.first_seq,
            sample_ms: p.stage.as_ref().unwrap().rows[0].v_start_ms,
            ordinal: 1,
            submitted_node_ms: submitted,
        }),
        events: [Track::V, Track::A]
            .map(|track| TraceEvent {
                plan_id: p.plan_id,
                seq: p.first_seq,
                track,
                kind: EventKind::Appended,
                at_node_ms: at,
                bytes: 0,
                duration_ms: 0,
            })
            .to_vec(),
    }
}

#[test]
fn only_delayed_video_on_screen_counts_as_a_picture() {
    let r = Rig::new();
    let (mut src, t, plan) = r.program(30);
    assert_eq!(r.pilot.awake.last_picture(), 0);
    r.clock.0.store(90, SeqCst);
    let nothing = Request::Feedback {
        target: t.clone(),
        presented: None,
        events: vec![],
    };
    assert!(matches!(r.stage_step(nothing), Reply::Accepted { .. }));
    assert_eq!(r.pilot.awake.last_picture(), 0, "still covered");
    for track in [Track::V, Track::A] {
        r.get(route(&t, &plan, track, Some(plan.first_seq)))
            .unwrap();
    }
    assert!(matches!(
        r.stage_step(pair_report(&t, &plan, 90, 90)),
        Reply::Accepted { .. }
    ));
    assert_eq!(r.pilot.awake.last_picture(), 90, "Live Delay");
    r.clock.0.store(120, SeqCst);
    src.until(24120);
    let (back, _) = r.enter(&t, 11000);
    r.window(&back, 11000, None, false);
    assert_eq!(r.pilot.awake.last_picture(), 90, "Look-Back is opening");
    assert!(matches!(
        r.window(&back, 11000, Some(11000), false),
        Reply::ReplayWindow { .. }
    ));
    assert_eq!(r.pilot.awake.last_picture(), 120, "Look-Back");
}

#[test]
fn expired_pair_recovers_on_overlapping_grant() {
    for partial in [false, true] {
        let r = Rig::new();
        let (mut src, t, old) = r.program(30);
        if partial {
            r.get(route(&t, &old, Track::V, Some(old.first_seq)))
                .unwrap();
        }
        let query = || r.stage_step(Request::Query { target: t.clone() });
        r.clock.0.store(850, SeqCst);
        src.until(24833);
        let (_, renewed) = stage_ready(query());
        assert_eq!(renewed.first_seq, old.first_seq);
        r.clock.0.store(1000, SeqCst);
        for track in [Track::A, Track::V] {
            assert_eq!(r.get(route(&t, &old, track, Some(old.first_seq))), Err(410));
        }
        assert!(matches!(
            query(),
            Reply::Snapshot {
                consecutive_underruns: 1,
                ..
            }
        ));
        for track in [Track::V, Track::A] {
            r.get(route(&t, &renewed, track, Some(old.first_seq)))
                .unwrap();
        }
        assert!(matches!(
            r.stage_step(pair_report(&t, &renewed, 1000, 1000)),
            Reply::Accepted { .. }
        ));
        assert!(matches!(
            query(),
            Reply::Snapshot {
                consecutive_underruns: 0,
                ..
            }
        ));
    }
}

#[test]
fn feedback_chronology_uses_each_track_and_grant_without_double_tolerance() {
    let r = Rig::new();
    let (_src, t, p) = r.program(30);
    r.get(route(&t, &p, Track::V, Some(p.first_seq))).unwrap();
    r.clock.0.store(100, SeqCst);
    r.get(route(&t, &p, Track::A, Some(p.first_seq))).unwrap();
    let rejected = Reply::Rejected {
        reason: Reject::StalePlan,
    };
    assert_eq!(r.stage_step(pair_report(&t, &p, 89, 100)), rejected);
    assert_eq!(r.stage_step(pair_report(&t, &p, 90, 89)), rejected);
    let (_, next) = stage_ready(r.stage_step(Request::Query { target: t.clone() }));
    r.clock.0.store(200, SeqCst);
    for track in [Track::V, Track::A] {
        r.get(route(&t, &next, track, Some(p.first_seq))).unwrap();
    }
    assert_eq!(r.stage_step(pair_report(&t, &next, 100, 100)), rejected);
    assert!(matches!(
        r.stage_step(pair_report(&t, &p, 90, 90)),
        Reply::Accepted { .. }
    ));
}

// Hybrid replay uses the same encoded source and deterministic clock as Stage.
use super::thumb::ThumbGet;
impl Rig {
    fn bounds(&self, t: &Target) -> Bounds {
        let Reply::ReplayBounds { bounds, .. } =
            self.stage_step(Request::ReplayBounds { target: t.clone() })
        else {
            panic!("no replay bounds")
        };
        bounds
    }
    fn enter(&self, t: &Target, cursor_ms: u64) -> (Target, Option<Plan>) {
        let reply = self.stage_step(Request::LookBack {
            target: t.clone(),
            switch_id: id("a"),
            axis: self.bounds(t).axis,
            cursor_ms,
        });
        let Reply::ReplayWindow {
            target,
            plan,
            configured_delay_ms: 12000,
            ..
        } = reply
        else {
            panic!("{reply:?}")
        };
        (target, plan)
    }
    fn window(&self, t: &Target, cursor_ms: u64, visible_ms: Option<u64>, seek: bool) -> Reply {
        self.stage_step(Request::ReplayWindow {
            target: t.clone(),
            cursor_ms,
            visible_ms,
            seek,
        })
    }
    fn frames(
        &self,
        t: &Target,
        basis_plan_id: Option<u64>,
        generation: u64,
        seqs: &[u64],
    ) -> Reply {
        self.stage_step(Request::Frames {
            target: t.clone(),
            basis_plan_id,
            generation,
            visible: seqs.iter().map(|&seq| SeqRef { seq }).collect(),
        })
    }
    fn thumb(&self, get: ThumbGet) -> Result<(u64, Vec<u8>), u16> {
        self.pilot
            .serve_thumb(get, self.pilot.reserve_thumb()?, || true, || {})
    }
    fn demand(&self, t: &Target, p: &Plan, generation: u64) -> ThumbGet {
        let seq = p.target_seq.min(self.bounds(t).keys.last().unwrap().seq);
        assert_eq!(
            self.frames(t, Some(p.plan_id), generation, &[seq]),
            Reply::FramesSet {
                target: t.clone(),
                generation
            }
        );
        ThumbGet {
            reader: t.reader.unwrap(),
            revision: t.revision,
            plan_id: p.plan_id,
            generation,
            seq,
        }
    }
}

#[test]
fn optional_bounds_cannot_take_stage_query_permit() {
    let r = Rig::new();
    let (_src, t, _) = r.program(30);
    let peek = r.pilot.execute(
        Request::ReplayBounds { target: t.clone() },
        mirror,
        &r.hold,
        || {},
        || {
            stage_ready(r.stage_step(Request::Query { target: t.clone() }));
        },
    );
    assert!(matches!(peek, Ok(Reply::ReplayBounds { .. })));
}

#[test]
fn hybrid_golden_round_trip() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../scripts/fixtures/delay-lookback.json"
    ))
    .unwrap();
    for entry in fixture["requests"].as_array().unwrap() {
        let request: Request = serde_json::from_value(entry.clone()).unwrap();
        assert_eq!(&serde_json::to_value(request).unwrap(), entry);
    }
    for entry in fixture["replies"].as_array().unwrap() {
        let reply: Reply = serde_json::from_value(entry.clone()).unwrap();
        if let Reply::ReplayWindow {
            plan: Some(plan),
            bounds,
            ..
        } = &reply
        {
            assert_eq!(plan.target_seq, plan.first_seq + 1);
            assert_eq!(plan.stage.as_ref().unwrap().rows[0].seq, plan.first_seq);
            assert_eq!(bounds.keys.last().unwrap().end_ms, bounds.safe_end_ms);
        }
        assert_eq!(&serde_json::to_value(reply).unwrap(), entry);
    }
}

#[test]
fn hybrid_strict_wire() {
    let r = Rig::new();
    let (_src, t, p) = r.program(30);
    let bounds = r.bounds(&t);
    let switch_id = id("f");
    let request = Request::Frames {
        target: t.clone(),
        basis_plan_id: None,
        generation: u64::MAX,
        visible: vec![],
    };
    let wire = serde_json::to_value(&request).unwrap();
    assert_eq!(wire["basis_plan_id"], Value::Null);
    assert_eq!(wire["generation"], u64::MAX.to_string());
    for req in [
        request,
        Request::ReplayBounds { target: t.clone() },
        Request::LookBack {
            target: t.clone(),
            axis: bounds.axis.clone(),
            cursor_ms: 12000,
            switch_id,
        },
        Request::ReplayWindow {
            target: t.clone(),
            cursor_ms: 11000,
            visible_ms: None,
            seek: false,
        },
        Request::ReturnLive {
            target: t.clone(),
            switch_id,
        },
        Request::CancelSwitch {
            target: t.clone(),
            switch_id,
        },
        Request::Frames {
            target: t.clone(),
            basis_plan_id: Some(u64::MAX),
            generation: 1,
            visible: vec![SeqRef { seq: u64::MAX }],
        },
    ] {
        let mut value = serde_json::to_value(&req).unwrap();
        assert_eq!(
            serde_json::from_value::<Request>(value.clone()).unwrap(),
            req
        );
        value["extra"] = json!(1);
        assert!(serde_json::from_value::<Request>(value).is_err());
    }
    for reply in [
        Reply::FramesSet {
            target: t.clone(),
            generation: u64::MAX,
        },
        Reply::ReplayBounds {
            target: t.clone(),
            node_ms: 1,
            bounds: bounds.clone(),
        },
        Reply::ReplayLost {
            target: t.clone(),
            reason: ReadError::Evicted,
        },
        Reply::ReplayWindow {
            target: t.clone(),
            node_ms: 0,
            configured_delay_ms: 12000,
            cursor_ms: 12000,
            bounds: bounds.clone(),
            plan: None,
        },
        Reply::ReplayWindow {
            target: t.clone(),
            node_ms: 0,
            configured_delay_ms: 12000,
            cursor_ms: 11000,
            bounds: bounds.clone(),
            plan: Some(p),
        },
    ] {
        let mut value = serde_json::to_value(&reply).unwrap();
        assert_eq!(
            serde_json::from_value::<Reply>(value.clone()).unwrap(),
            reply
        );
        if matches!(reply, Reply::ReplayWindow { plan: None, .. }) {
            assert_eq!(
                value.as_object_mut().unwrap().remove("plan"),
                Some(Value::Null)
            );
            assert!(serde_json::from_value::<Reply>(value).is_err());
        }
    }
    for field in ["basis_plan_id", "generation"] {
        let mut missing = wire.clone();
        missing.as_object_mut().unwrap().remove(field);
        assert!(serde_json::from_value::<Request>(missing).is_err());
        for bad in [
            json!(1),
            json!("01"),
            json!("+1"),
            json!("18446744073709551616"),
        ] {
            let mut v = wire.clone();
            v[field] = bad;
            assert!(serde_json::from_value::<Request>(v).is_err());
        }
    }
    for bad in [
        json!([["1"]]),
        json!([{"seq":1}]),
        json!([{"seq":"1","x":2}]),
        json!(vec![json!({"seq":"1"}); 13]),
    ] {
        let mut v = wire.clone();
        v["visible"] = bad;
        assert!(serde_json::from_value::<Request>(v).is_err());
    }
    let mut v = serde_json::to_value(bounds).unwrap();
    for bad in [
        json!(vec![v["keys"][0].clone(); 91]),
        json!([["1", 0, 1]]),
        json!([{"seq":"2","start_ms":0,"end_ms":9007199254740992u64}]),
    ] {
        v["keys"] = bad;
        assert!(serde_json::from_value::<Bounds>(v.clone()).is_err());
    }
    let mut req = json!({"op":"replay_window","target":t,"cursor_ms":0,"seek":true});
    assert!(serde_json::from_value::<Request>(req.clone()).is_err());
    req["visible_ms"] = json!(9007199254740992u64);
    assert!(serde_json::from_value::<Request>(req).is_err());
}

#[test]
fn replay_wall_excludes_aac_overhang_and_keeps_decoder_origin() {
    let r = Rig::new();
    let (mut src, t, p) = r.program(30);
    let b = r.bounds(&t);
    assert_eq!(
        (b.oldest_ms, b.safe_end_ms, b.wall_ms),
        (1000, 11000, 12000)
    );
    let overhang = p
        .stage
        .as_ref()
        .unwrap()
        .rows
        .iter()
        .find(|row| row.v_end_ms == b.wall_ms)
        .unwrap();
    assert!(overhang.a_end_ms > b.wall_ms && !b.keys.iter().any(|k| k.seq == overhang.seq));
    assert!(b.keys.iter().all(|k| k.end_ms <= b.wall_ms));
    let (back, first) = r.enter(&t, 10500);
    let first = first.unwrap();
    assert_eq!(
        first.stage.as_ref().unwrap().rows.last().unwrap().v_end_ms,
        b.keys.last().unwrap().end_ms
    );
    assert_eq!(first.target_seq, first.first_seq + 1);
    assert_eq!(first.stage.as_ref().unwrap().origin_ms, 0);
    assert_eq!(
        r.get(route(&back, &first, Track::A, Some(overhang.seq))),
        Err(409)
    );
    // Replay has no Stage issuance cursor. The two tracks can arrive out of order.
    assert!(r
        .get(route(&back, &first, Track::A, Some(first.target_seq)))
        .is_ok());
    assert!(r
        .get(route(&back, &first, Track::V, Some(first.first_seq)))
        .is_ok());
    src.until(24034);
    let b = r.bounds(&back);
    assert_eq!(b.safe_end_ms, 12000);
    assert_eq!(b.keys.last().unwrap().end_ms, overhang.v_end_ms);
    let Reply::ReplayWindow {
        plan: Some(next), ..
    } = r.window(&back, 11500, None, false)
    else {
        panic!()
    };
    assert_eq!(next.range.end_ms, overhang.a_end_ms);
    assert!(r.get(route(&back, &first, Track::V, None)).is_ok());
    let Reply::ReplayWindow {
        plan: Some(last), ..
    } = r.window(&back, 11600, None, false)
    else {
        panic!()
    };
    assert!(r.get(route(&back, &first, Track::V, None)).is_ok());
    assert!(r.get(route(&back, &next, Track::V, None)).is_ok());
    let Reply::ReplayWindow {
        plan: Some(seek), ..
    } = r.window(&back, 1000, None, true)
    else {
        panic!()
    };
    for old in [&first, &next, &last] {
        assert_eq!(r.get(route(&back, old, Track::V, None)), Err(409));
    }
    let stage = seek.stage.as_ref().unwrap();
    assert_eq!((stage.origin_ms, stage.rows[0].n), (0, 1));
    assert!(stage
        .rows
        .iter()
        .all(|r| r.v_end_ms.max(r.a_end_ms) <= 5000));
    assert!(r
        .get(route(&back, &seek, Track::V, Some(seek.first_seq)))
        .is_ok());
    r.clock.0.store(1000, SeqCst);
    src.until(24100);
    assert_eq!(r.get(route(&back, &seek, Track::V, None)), Err(410));
}

#[test]
fn replay_switch_is_atomic_and_cancel_only_follows_one_successor() {
    let r = Rig::new();
    let (_src, t, p) = r.program(30);
    let b = r.bounds(&t);
    let epoch = r.hold.hold_epoch();
    let enter = |cursor_ms| Request::LookBack {
        target: t.clone(),
        axis: b.axis.clone(),
        cursor_ms,
        switch_id: id("a"),
    };
    for ms in [b.oldest_ms - 1, b.wall_ms + 1] {
        assert_eq!(
            r.stage_step(enter(ms)),
            Reply::Rejected {
                reason: Reject::StalePlan
            }
        );
    }
    let mut wrong = enter(4000);
    if let Request::LookBack { axis, .. } = &mut wrong {
        axis.fence.publisher_epoch += 1;
    }
    assert_eq!(
        r.stage_step(wrong),
        Reply::Rejected {
            reason: Reject::StalePlan
        }
    );
    assert!(r.get(route(&t, &p, Track::V, None)).is_ok());
    let (back, plan) = r.enter(&t, 4000);
    assert!(r.pilot.held());
    assert_eq!(r.hold.hold_epoch(), epoch);
    assert_eq!(back.revision, t.revision + 1);
    assert_eq!(back.reader.unwrap().serial, t.reader.unwrap().serial + 1);
    assert_eq!(r.get(route(&t, &p, Track::V, None)), Err(409));
    assert_eq!(
        r.stage_step(enter(5000)),
        Reply::Rejected {
            reason: Reject::StaleView
        }
    );
    assert_eq!(
        r.stage_step(Request::CancelSwitch {
            target: t.clone(),
            switch_id: id("b")
        }),
        Reply::Rejected {
            reason: Reject::StaleView
        }
    );
    let old = plan.unwrap();
    let (live, _) = stage_ready(r.stage_step(Request::ReturnLive {
        target: back.clone(),
        switch_id: id("b"),
    }));
    assert!(r.pilot.held());
    assert_eq!(r.hold.hold_epoch(), epoch);
    assert_eq!(live.revision, back.revision + 1);
    assert_eq!(live.reader.unwrap().serial, back.reader.unwrap().serial + 1);
    assert_eq!(r.get(route(&back, &old, Track::V, None)), Err(409));
    assert_eq!(
        r.stage_step(Request::CancelSwitch {
            target: t,
            switch_id: id("a")
        }),
        Reply::Rejected {
            reason: Reject::StaleView
        }
    );
    let Reply::Stopped { target } = r.stage_step(Request::CancelSwitch {
        target: back,
        switch_id: id("b"),
    }) else {
        panic!()
    };
    assert_eq!((target.reader, target.revision), (None, live.revision + 1));
    assert!(!r.pilot.held());
}

#[test]
fn cancel_switch_before_or_after_commit_revokes_only_that_reader() {
    for after in [false, true] {
        let r = Rig::new();
        let (_src, t, _) = r.program(30);
        let entry = Request::LookBack {
            target: t.clone(),
            axis: r.bounds(&t).axis,
            switch_id: id("a"),
            cursor_ms: 4000,
        };
        if after {
            assert!(matches!(
                r.stage_step(entry.clone()),
                Reply::ReplayWindow { .. }
            ));
        }
        let cancel = Request::CancelSwitch {
            target: t,
            switch_id: id("a"),
        };
        assert!(matches!(
            r.stage_step(cancel.clone()),
            Reply::Stopped { .. }
        ));
        assert_eq!(
            r.stage_step(entry),
            Reply::Rejected {
                reason: Reject::StaleView
            }
        );
        let (fresh, p) = stage_ready(r.stage_start(12000));
        assert_eq!(
            r.stage_step(cancel),
            Reply::Rejected {
                reason: Reject::StaleView
            }
        );
        assert!(r.get(route(&fresh, &p, Track::V, None)).is_ok());
    }
}

#[test]
fn pending_timeout_belongs_to_the_seek_destination() {
    let r = Rig::new();
    let (mut src, t, _) = r.program(30);
    let (back, plan) = r.enter(&t, 11500);
    assert!(plan.is_none());
    r.clock.0.store(1400, SeqCst);
    src.until(24034);
    assert!(matches!(
        r.window(&back, 12000, None, true),
        Reply::ReplayWindow { plan: None, .. }
    ));
    r.clock.0.store(1501, SeqCst);
    src.until(24100);
    assert!(matches!(
        r.window(&back, 12000, None, false),
        Reply::ReplayWindow { plan: None, .. }
    ));
}

#[test]
fn replay_grant_survives_three_renewals_before_expiring() {
    let r = Rig::new();
    let (mut src, t, _) = r.program(30);
    let (back, plan) = r.enter(&t, 5000);
    let first = plan.unwrap();
    let get = route(&back, &first, Track::V, None);
    let bytes = r.pilot.serve(get, r.pilot.reserve().unwrap(), mirror, || {
        for now in [250, 500, 750] {
            r.clock.0.store(now, SeqCst);
            src.until(24000 + now);
            assert!(matches!(
                r.window(&back, 5000, None, false),
                Reply::ReplayWindow { plan: Some(_), .. }
            ));
        }
    });
    assert!(bytes.is_ok());
    r.clock.0.store(1000, SeqCst);
    src.until(25000);
    assert_eq!(r.get(get), Err(410));
}

#[test]
fn pending_clears_grants_then_seals_or_times_out() {
    let r = Rig::new();
    let (mut src, t, _) = r.program(30);
    let (back, p) = r.enter(&t, 6000);
    assert!(matches!(
        r.window(&back, 11500, None, false),
        Reply::ReplayWindow { plan: None, .. }
    ));
    assert_eq!(r.get(route(&back, &p.unwrap(), Track::V, None)), Err(409));
    src.until(24034);
    assert!(matches!(
        r.window(&back, 11500, None, false),
        Reply::ReplayWindow { plan: Some(_), .. }
    ));
    assert_eq!(
        r.window(&back, 13000, None, true),
        Reply::Rejected {
            reason: Reject::StalePlan
        }
    );
    assert!(matches!(
        r.window(&back, 12000, None, true),
        Reply::ReplayWindow { plan: None, .. }
    ));
    r.clock.0.store(1500, SeqCst);
    src.until(24100);
    assert!(matches!(
        r.window(&back, 12000, None, true),
        Reply::ReplayWindow { plan: None, .. }
    ));
    r.clock.0.store(1501, SeqCst);
    assert_eq!(
        r.window(&back, 12000, None, false),
        Reply::ReplayLost {
            target: back.clone(),
            reason: ReadError::Expired
        }
    );
    stage_ready(r.stage_step(Request::ReturnLive {
        target: back,
        switch_id: id("b"),
    }));
}

#[test]
fn replay_eviction_and_fence_break_still_allow_return_live() {
    for visible in [None, Some(1000)] {
        let r = Rig::new();
        let (mut src, t, _) = r.program(30);
        let (back, p) = r.enter(&t, 1000);
        src.until(65000);
        let cursor = if visible.is_some() { 20000 } else { 1000 };
        assert_eq!(
            r.window(&back, cursor, visible, false),
            Reply::ReplayLost {
                target: back.clone(),
                reason: ReadError::Evicted
            }
        );
        assert_eq!(r.get(route(&back, &p.unwrap(), Track::A, None)), Err(409));
        let (live, p) = stage_ready(r.stage_step(Request::ReturnLive {
            target: back,
            switch_id: id("b"),
        }));
        assert_eq!(p.planned_target_ms, 53000);
        let (back, _) = r.enter(&live, 20000);
        r.pilot.feed.reset().unwrap();
        r.pilot.sample_edge();
        assert_eq!(
            r.window(&back, 20000, None, false),
            Reply::ReplayLost {
                target: back.clone(),
                reason: ReadError::Cleared
            }
        );
        assert!(matches!(
            r.stage_step(Request::ReturnLive {
                target: back,
                switch_id: id("c")
            }),
            Reply::Snapshot {
                mode: Mode::Stage,
                ..
            }
        ));
    }
}

#[test]
fn frames_are_pull_only_monotonic_bounded_and_tuck_drains_all_state() {
    let r = Rig::new();
    let (_src, t, p) = r.program(30);
    let idle = || r.pilot.thumb.lock().unwrap().is_none();
    assert!(idle());
    let seq = p.target_seq;
    let stale = Reply::Rejected {
        reason: Reject::StalePlan,
    };
    assert_eq!(r.frames(&t, None, 1, &[seq]), stale);
    assert_eq!(r.frames(&t, Some(p.plan_id), 1, &[]), stale);
    assert_eq!(r.frames(&t, Some(p.plan_id), 1, &[seq, seq]), stale);
    assert_eq!(r.frames(&t, Some(p.plan_id), 1, &[seq + 1]), stale);
    assert_eq!(r.frames(&t, Some(p.plan_id + 1), 1, &[seq]), stale);
    assert_eq!(r.frames(&t, Some(p.plan_id), 0, &[seq]), stale);
    let bounds = r.bounds(&t);
    let rows = &p.stage.as_ref().unwrap().rows;
    let wall_row = rows.iter().find(|row| row.seq == seq).unwrap();
    assert_eq!(wall_row.v_start_ms, bounds.wall_ms);
    assert_eq!(r.frames(&t, Some(p.plan_id), 1, &[seq]), stale);
    let overhang = rows
        .iter()
        .find(|row| row.v_end_ms == bounds.wall_ms)
        .unwrap();
    assert!(overhang.a_end_ms > bounds.wall_ms);
    assert_eq!(r.frames(&t, Some(p.plan_id), 1, &[overhang.seq]), stale);
    assert!(idle());
    let get = r.demand(&t, &p, 1);
    assert_eq!(get.seq, bounds.keys.last().unwrap().seq);
    assert_eq!(r.frames(&t, Some(p.plan_id), 1, &[seq]), stale);
    assert_eq!(
        r.pilot.thumb.lock().unwrap().as_ref().unwrap().usage(),
        (0, 0)
    );
    #[cfg(feature = "media-craft")]
    {
        let (pts, bytes) = r.thumb(get).unwrap();
        assert_eq!(pts, 10000);
        assert_eq!(
            r.pilot.thumb.lock().unwrap().as_ref().unwrap().usage(),
            (1, bytes.len())
        );
        let renewed = r.demand(&t, &p, 2);
        assert_eq!(
            r.pilot.serve_thumb(
                renewed,
                r.pilot.reserve_thumb().unwrap(),
                || true,
                || panic!("cache miss")
            ),
            Ok((pts, bytes))
        );
    }
    let cancel = r.pilot.thumb_cancel.load(SeqCst);
    assert_eq!(
        r.frames(&t, None, 3, &[]),
        Reply::FramesSet {
            target: t.clone(),
            generation: 3
        }
    );
    assert!(idle());
    assert!(r.pilot.thumb_cancel.load(SeqCst) > cancel);
    assert_eq!(r.thumb(get), Err(409));
    assert_eq!(r.frames(&t, Some(p.plan_id), 2, &[seq]), stale);
    r.demand(&t, &p, 4);
    let (back, plan) = r.enter(&t, 4500);
    assert!(idle());
    r.demand(&back, &plan.unwrap(), 1);
    let (live, plan) = stage_ready(r.stage_step(Request::ReturnLive {
        target: back,
        switch_id: id("a"),
    }));
    assert!(idle());
    r.demand(&live, &plan, 1);
    assert!(matches!(
        r.stage_step(Request::Stop { target: live }),
        Reply::Stopped { .. }
    ));
    assert!(idle());
}

#[test]
fn thumbnail_scope_and_priority() {
    let r = Rig::new();
    let (mut src, t, p) = r.program(30);
    let get = r.demand(&t, &p, 1);
    let ticket = r.pilot.reserve_thumb().unwrap();
    assert!(matches!(r.pilot.reserve_thumb(), Err(503)));
    assert_eq!(r.pilot.serve_thumb(get, ticket, || false, || {}), Err(403));
    for wrong in [
        ThumbGet {
            generation: 2,
            ..get
        },
        ThumbGet { plan_id: 2, ..get },
        ThumbGet {
            seq: get.seq - 1,
            ..get
        },
        ThumbGet { revision: 2, ..get },
        ThumbGet {
            reader: super::playhead::PlayheadId {
                boot: id("b"),
                serial: 1,
            },
            ..get
        },
    ] {
        assert_eq!(r.thumb(wrong), Err(409));
    }
    let ticket = r.pilot.reserve_thumb().unwrap();
    let media = r.pilot.reserve().unwrap();
    assert!(matches!(r.pilot.reserve_thumb(), Err(503)));
    drop(media);
    assert_eq!(r.pilot.serve_thumb(get, ticket, || true, || {}), Err(503));
    #[cfg(feature = "media-craft")]
    {
        let serve = |hook: &dyn Fn()| {
            r.pilot
                .serve_thumb(get, r.pilot.reserve_thumb().unwrap(), || true, hook)
        };
        assert_eq!(serve(&|| drop(r.pilot.reserve().unwrap())), Err(503));
        assert_eq!(
            r.pilot.thumb.lock().unwrap().as_ref().unwrap().usage(),
            (0, 0)
        );
        assert_eq!(
            serve(&|| {
                r.demand(&t, &p, 2);
            }),
            Err(409)
        );
        assert_eq!(
            r.pilot.thumb.lock().unwrap().as_ref().unwrap().usage(),
            (0, 0)
        );
    }
    let get = r.demand(&t, &p, 3);
    r.clock.0.store(1000, SeqCst);
    src.until(24100);
    assert_eq!(r.thumb(get), Err(410));
    r.pilot.sample_edge();
    assert!(r.pilot.thumb.lock().unwrap().is_none());
    assert_eq!(
        r.frames(&t, Some(p.plan_id), 4, &[get.seq]),
        Reply::Rejected {
            reason: Reject::StalePlan
        }
    );
}

#[test]
fn thumbnail_revalidates_on_hit_eviction_fence_and_teardown() {
    for event in ["eviction", "reset", "detach", "replacement", "cancel"] {
        let r = Rig::new();
        let (mut src, t, p) = r.program(30);
        let seq = r.bounds(&t).keys[0].seq;
        assert!(seq < p.first_seq);
        assert!(matches!(
            r.frames(&t, Some(p.plan_id), 1, &[seq]),
            Reply::FramesSet { .. }
        ));
        let get = ThumbGet {
            reader: t.reader.unwrap(),
            revision: t.revision,
            plan_id: p.plan_id,
            generation: 1,
            seq,
        };
        #[cfg(feature = "media-craft")]
        assert!(r.thumb(get).is_ok());
        match event {
            "eviction" => {
                src.until(65000);
                assert_eq!(r.thumb(get), Err(410));
                continue;
            }
            "reset" => {
                r.pilot.feed.reset().unwrap();
                assert_eq!(r.thumb(get), Err(409));
            }
            "detach" => r.pilot.detach(),
            "replacement" => assert_eq!(
                r.pilot.step(
                    Request::Describe {},
                    || Some(VerifiedBinding::replacement()),
                    &r.hold,
                    || {}
                ),
                Reply::Rejected {
                    reason: Reject::Denied
                }
            ),
            _ => assert!(matches!(
                r.stage_step(Request::CancelSwitch {
                    target: t,
                    switch_id: id("f")
                }),
                Reply::Stopped { .. }
            )),
        }
        assert!(r.pilot.thumb.lock().unwrap().is_none());
        assert!(r.thumb(get).is_err());
    }
}

#[test]
fn thumbnail_route_and_headers_are_exact() {
    use super::playhead::ORIGIN;
    use crate::protocol::pilot::{parse_route, thumb_response, PilotRoute};
    use tauri::http::{header, HeaderValue, Request as Http};
    let r = Rig::new();
    let (_src, t, p) = r.program(30);
    let get = r.demand(&t, &p, 1);
    let uri = format!(
        "rfcache://localhost/stage/v1/{}-1/1/1/1/thumb/{}",
        id("1"),
        get.seq
    );
    let req = |uri: &str| Http::builder().uri(uri).header(header::ORIGIN, ORIGIN);
    let request = req(&uri).body(vec![]).unwrap();
    assert_eq!(parse_route("main", &request), Ok(PilotRoute::Thumb(get)));
    assert_eq!(parse_route("other", &request), Err(403));
    assert_eq!(
        parse_route("main", &Http::builder().uri(&uri).body(vec![]).unwrap()),
        Err(403)
    );
    for origin in ["null", "https://example.org", "tauri://localhost/"] {
        assert_eq!(
            parse_route(
                "main",
                &Http::builder()
                    .uri(&uri)
                    .header(header::ORIGIN, origin)
                    .body(vec![])
                    .unwrap()
            ),
            Err(403)
        );
    }
    assert_eq!(
        parse_route(
            "main",
            &req(&uri)
                .header(header::ORIGIN, ORIGIN)
                .body(vec![])
                .unwrap()
        ),
        Err(403)
    );
    assert_eq!(
        parse_route("main", &req(&uri).method("POST").body(vec![]).unwrap()),
        Err(405)
    );
    for bad in [
        uri.replace("/1/thumb/", "/01/thumb/"),
        uri.replace("/1/thumb/", "/18446744073709551616/thumb/"),
        format!("{uri}/"),
        format!("{uri}?x"),
        uri.replace("/thumb/", "/frag/"),
        uri.replace("/stage/", "/delay/"),
    ] {
        assert_eq!(
            parse_route("main", &req(&bad).body(vec![]).unwrap()),
            Err(400)
        );
    }
    let origin = HeaderValue::from_static(ORIGIN);
    for code in [400, 403, 405, 409, 410, 422, 503] {
        let res = thumb_response(Some(&origin), get, Err(code));
        assert_eq!(res.status().as_u16(), code);
        assert!(res.body().is_empty());
        assert_eq!(res.headers()["cache-control"], "no-store");
        assert_eq!(res.headers()["x-rf-proto"], "1");
    }
    #[cfg(feature = "media-craft")]
    {
        let res = thumb_response(Some(&origin), get, r.thumb(get));
        assert_eq!(res.status(), 200);
        let h = res.headers();
        assert_eq!(h["content-type"], "image/jpeg");
        assert_eq!(h["content-length"], res.body().len().to_string());
        assert_eq!(h["cache-control"], "no-store");
        assert_eq!(h["x-rf-proto"], "1");
        assert_eq!(h["x-rf-plan"], "1");
        assert_eq!(h["x-rf-generation"], "1");
        assert_eq!(h["x-rf-seq"], get.seq.to_string());
        assert_eq!(h["x-rf-pts-ms"], "10000");
        assert_eq!(h["access-control-allow-origin"], ORIGIN);
        assert_eq!(
            h["access-control-expose-headers"],
            "x-rf-proto, x-rf-plan, x-rf-seq, x-rf-generation, x-rf-pts-ms"
        );
        assert!(super::thumb::valid_jpeg(res.body()));
    }
}

#[cfg(feature = "media-craft")]
#[test]
fn thumbnail_craft_decodes_real_1080p_idr_in_process() {
    use super::thumb::{decode, valid_jpeg};
    let mut bytes = &include_bytes!("../../tests/fixtures/media-backend-1080p-grid.flv")[13..];
    let mut avc = None;
    while bytes.len() >= 15 {
        let n = u32::from_be_bytes([0, bytes[1], bytes[2], bytes[3]]) as usize;
        let tag = &bytes[11..11 + n];
        if bytes[0] == 9 && tag.starts_with(&[0x17, 0]) {
            avc = Some(tag);
        }
        if bytes[0] == 9 && tag.starts_with(&[0x17, 1]) {
            let header = avc.unwrap();
            let jpeg = decode(header, tag, || Ok(())).unwrap();
            assert!(valid_jpeg(&jpeg));
            assert!(jpeg
                .windows(10)
                .any(|w| w == [0xff, 0xc0, 0, 17, 8, 0, 108, 0, 192, 3]));
            assert!(
                jpeg.len() <= 65536
                    && jpeg.starts_with(&[0xff, 0xd8])
                    && jpeg.ends_with(&[0xff, 0xd9])
            );
            assert!(!valid_jpeg(&jpeg[..jpeg.len() - 1]));
            assert_eq!(decode(header, &tag[..40], || Ok(())), Err(422));
            assert_eq!(decode(header, &vec![0; (1 << 20) + 1], || Ok(())), Err(422));
            assert_eq!(decode(&vec![0; 65537], tag, || Ok(())), Err(422));
            return;
        }
        bytes = &bytes[15 + n..];
    }
    panic!("missing grid fixture IDR");
}

#[test]
fn replay_crossing_the_mux_boundary_cannot_publish_retired_bytes() {
    let r = Rig::new();
    let (mut src, t, _) = r.program(30);
    let (back, pending) = r.enter(&t, 12000);
    assert!(pending.is_none());
    src.until(25100);
    let Reply::ReplayWindow {
        plan: Some(plan), ..
    } = r.window(&back, 12000, None, false)
    else {
        panic!()
    };
    let request = route(&back, &plan, Track::V, Some(plan.target_seq));
    let bytes = r
        .pilot
        .serve(request, r.pilot.reserve().unwrap(), mirror, || {
            stage_ready(r.stage_step(Request::ReturnLive {
                target: back,
                switch_id: id("b"),
            }));
        });
    assert_eq!(bytes, Err(409));
    assert!(r.pilot.held());
}

#[cfg(feature = "media-craft")]
#[test]
fn thumbnail_evicted_during_decode_is_neither_cached_nor_served() {
    let r = Rig::new();
    let (mut src, t, _) = r.program(30);
    let (back, p) = r.enter(&t, 1500);
    let get = r.demand(&back, &p.unwrap(), 1);
    let bytes = r.pilot.serve_thumb(
        get,
        r.pilot.reserve_thumb().unwrap(),
        || true,
        || src.until(65000),
    );
    assert_eq!(bytes, Err(410));
    assert_eq!(
        r.pilot.thumb.lock().unwrap().as_ref().unwrap().usage(),
        (0, 0)
    );
}

#[test]
fn live_still_route_and_headers_are_exact() {
    use super::playhead::ORIGIN;
    use super::thumb::{LiveStill, LIVE_STILL_MAX_BYTES};
    use crate::protocol::pilot::{live_still_response, parse_route, PilotRoute};
    use tauri::http::{header, HeaderValue, Request as Http};

    let uri = "rfcache://localhost/live/v1/still";
    let req = |uri: &str| Http::builder().uri(uri).header(header::ORIGIN, ORIGIN);
    let request = req(uri).body(vec![]).unwrap();
    assert_eq!(parse_route("main", &request), Ok(PilotRoute::LiveStill));
    assert_eq!(parse_route("other", &request), Err(403));
    assert_eq!(
        parse_route("main", &Http::builder().uri(uri).body(vec![]).unwrap()),
        Err(403)
    );
    for origin in ["null", "https://example.org", "tauri://localhost/"] {
        assert_eq!(
            parse_route(
                "main",
                &Http::builder()
                    .uri(uri)
                    .header(header::ORIGIN, origin)
                    .body(vec![])
                    .unwrap()
            ),
            Err(403)
        );
    }
    assert_eq!(
        parse_route(
            "main",
            &req(uri)
                .header(header::ORIGIN, ORIGIN)
                .body(vec![])
                .unwrap()
        ),
        Err(403)
    );
    assert_eq!(
        parse_route("main", &req(uri).method("POST").body(vec![]).unwrap()),
        Err(405)
    );
    for bad in [
        format!("{uri}/"),
        format!("{uri}/extra"),
        format!("{uri}?x=1"),
    ] {
        assert_eq!(
            parse_route("main", &req(&bad).body(vec![]).unwrap()),
            Err(400)
        );
    }
    assert_eq!(
        parse_route(
            "main",
            &req(uri)
                .header(header::RANGE, "bytes=0-10")
                .body(vec![])
                .unwrap()
        ),
        Err(400)
    );

    let origin = HeaderValue::from_static(ORIGIN);
    for code in [403, 404, 409, 422, 429, 503] {
        let res = live_still_response(Some(&origin), Err(code));
        assert_eq!(res.status().as_u16(), code);
        assert!(res.body().is_empty());
        assert_eq!(res.headers()["cache-control"], "no-store");
        assert_eq!(res.headers()["x-rf-proto"], "1");
    }
    let empty = live_still_response(
        Some(&origin),
        Ok(LiveStill {
            seq: 1,
            pts_ms: 1000,
            jpeg: vec![],
        }),
    );
    assert_eq!(empty.status(), 422);
    let oversized = live_still_response(
        Some(&origin),
        Ok(LiveStill {
            seq: 1,
            pts_ms: 1000,
            jpeg: vec![0u8; LIVE_STILL_MAX_BYTES + 1],
        }),
    );
    assert_eq!(oversized.status(), 422);
}

#[test]
fn live_still_refuses_mirror_unproven_privacy_busy_and_short_interval_without_plan() {
    use super::playhead::ORIGIN;
    use super::thumb::LIVE_STILL_MIN_INTERVAL_MS;
    use crate::protocol::pilot::live_still_response;
    use tauri::http::HeaderValue;

    let r = Rig::new();
    let mut src = Source::publish(&r.pilot);

    // No sealed GOP yet -> 404 even on private desk.
    assert_eq!(
        r.pilot.serve_live_still(
            r.pilot.reserve_live_still().unwrap(),
            || Some(VerifiedBinding::desk_private()),
            || {}
        ),
        Err(404)
    );

    // Seal a single GOP: no reader and no Stage plan exist yet.
    src.seal(1000);

    // Unproven privacy (main, denied, None) and HDMI mirror (stage) are refused fail-closed.
    for refused in [
        None,
        Some(VerifiedBinding::main()),
        Some(VerifiedBinding::stage()),
        Some(VerifiedBinding::denied()),
    ] {
        assert_eq!(
            r.pilot.serve_live_still(
                r.pilot.reserve_live_still().unwrap(),
                || refused.clone(),
                || {}
            ),
            Err(403)
        );
    }

    // Permit busy -> 503 immediately without queueing.
    let held_still = r.pilot.reserve_live_still().unwrap();
    assert!(matches!(r.pilot.reserve_live_still(), Err(503)));
    drop(held_still);

    // Media or Save in flight -> preview yields with 503.
    let held_media = r.pilot.reserve().unwrap();
    assert!(matches!(r.pilot.reserve_live_still(), Err(503)));
    drop(held_media);

    let held_save = r.pilot.saves.dispatch.clone().try_acquire_owned().unwrap();
    assert!(matches!(r.pilot.reserve_live_still(), Err(503)));
    drop(held_save);

    // Start a Stage reader on an HDMI mirror binding -> even a private caller is refused.
    let Reply::Snapshot {
        target: mirror_target,
        state: State::Warming { .. },
        ..
    } = r.stage_start(12000)
    else {
        panic!("expected warming Stage reader");
    };
    assert_eq!(
        r.pilot.serve_live_still(
            r.pilot.reserve_live_still().unwrap(),
            || Some(VerifiedBinding::desk_private()),
            || {}
        ),
        Err(403)
    );
    assert!(matches!(
        r.stage_step(Request::Stop {
            target: mirror_target
        }),
        Reply::Stopped { .. }
    ));

    // Start a warming Stage reader on a private desk binding (no Stage plan yet!).
    let desk_binding = || Some(VerifiedBinding::desk_stage());
    let Reply::Described { target } =
        r.pilot
            .step(Request::Describe {}, desk_binding, &r.hold, || {})
    else {
        panic!();
    };
    let Reply::Snapshot {
        state: State::Warming { .. },
        ..
    } = r.pilot.step(
        Request::Start {
            from: None,
            anchor: Default::default(),
            target,
            mode: Mode::Stage,
            delay_ms: 12000,
        },
        desk_binding,
        &r.hold,
        || {},
    )
    else {
        panic!("expected warming desk Stage reader");
    };

    #[cfg(not(feature = "media-craft"))]
    {
        assert_eq!(
            r.pilot
                .serve_live_still(r.pilot.reserve_live_still().unwrap(), desk_binding, || {}),
            Err(422)
        );
    }

    #[cfg(feature = "media-craft")]
    {
        let origin = HeaderValue::from_static(ORIGIN);
        let first = r
            .pilot
            .serve_live_still(r.pilot.reserve_live_still().unwrap(), desk_binding, || {})
            .unwrap();
        assert_eq!((first.seq, first.pts_ms), (0, 0));
        assert!(super::thumb::valid_jpeg_sized(
            &first.jpeg,
            super::thumb::POSTER.0,
            super::thumb::POSTER.1
        ));
        let res = live_still_response(Some(&origin), Ok(first.clone()));
        assert_eq!(res.status(), 200);
        let h = res.headers();
        assert_eq!(h["content-type"], "image/jpeg");
        assert_eq!(h["content-length"], res.body().len().to_string());
        assert_eq!(h["cache-control"], "no-store");
        assert_eq!(h["x-rf-proto"], "1");
        assert_eq!(h["x-rf-seq"], "0");
        assert_eq!(h["x-rf-pts-ms"], "0");
        assert_eq!(h["access-control-allow-origin"], ORIGIN);
        assert_eq!(
            h["access-control-expose-headers"],
            "x-rf-proto, x-rf-seq, x-rf-pts-ms"
        );

        // Interval not elapsed -> 429 cheap refusal.
        r.clock.0.store(LIVE_STILL_MIN_INTERVAL_MS - 1, SeqCst);
        assert_eq!(
            r.pilot
                .serve_live_still(r.pilot.reserve_live_still().unwrap(), desk_binding, || {}),
            Err(429)
        );

        // Once the interval elapses and a newer GOP seals, the newer keyframe is served.
        src.seal(1000);
        r.clock.0.store(LIVE_STILL_MIN_INTERVAL_MS, SeqCst);
        let second = r
            .pilot
            .serve_live_still(r.pilot.reserve_live_still().unwrap(), desk_binding, || {})
            .unwrap();
        assert_eq!((second.seq, second.pts_ms), (1, 1000));

        // Privacy loss mid-decode refuses without caching.
        src.seal(1000);
        r.clock.0.store(LIVE_STILL_MIN_INTERVAL_MS * 2, SeqCst);
        let private_ok = std::cell::Cell::new(true);
        assert_eq!(
            r.pilot.serve_live_still(
                r.pilot.reserve_live_still().unwrap(),
                || private_ok.get().then(VerifiedBinding::desk_private),
                || private_ok.set(false),
            ),
            Err(403)
        );

        // Media preemption mid-decode yields with 503.
        r.clock.0.store(LIVE_STILL_MIN_INTERVAL_MS * 3, SeqCst);
        assert_eq!(
            r.pilot.serve_live_still(
                r.pilot.reserve_live_still().unwrap(),
                desk_binding,
                || drop(r.pilot.reserve().unwrap()),
            ),
            Err(503)
        );

        // Feed reset mid-decode cancels with 409; detach clears cache and refuses with 403.
        assert_eq!(
            r.pilot
                .serve_live_still(r.pilot.reserve_live_still().unwrap(), desk_binding, || r
                    .pilot
                    .feed
                    .reset()
                    .unwrap(),),
            Err(409)
        );
        r.pilot.detach();
        assert!(!r.pilot.live_still.lock().unwrap().has_cached());
        assert_eq!(
            r.pilot
                .serve_live_still(r.pilot.reserve_live_still().unwrap(), desk_binding, || {}),
            Err(403)
        );
    }
}

impl Rig {
    fn desk(&self, request: Request) -> Reply {
        self.pilot.step(
            request,
            || Some(VerifiedBinding::desk_stage()),
            &self.hold,
            || {},
        )
    }
    fn held_start(&self, delay_ms: u64) -> Reply {
        self.desk(Request::Start {
            from: None,
            target: self.desk_target(),
            mode: Mode::Stage,
            delay_ms,
            anchor: Anchor::Held,
        })
    }
    fn held_program(&self) -> (Program, Target) {
        let mut src = Program::new(self, 0, 30);
        src.until(28000);
        let Reply::Snapshot {
            target,
            anchor_seq: Some(27),
            ..
        } = self.held_start(12000)
        else {
            panic!()
        };
        (src, target)
    }
}

#[test]
fn held_start_ignores_prestart_footage() {
    let r = Rig::new();
    let mut src = Program::new(&r, 0, 30);
    src.until(28000);
    let reply = r.held_start(12000);
    assert_eq!(serde_json::to_value(&reply).unwrap()["anchor_seq"], "27");
    assert!(matches!(
        reply,
        Reply::Snapshot {
            state: State::Warming {
                buffered_ms: 0,
                required_ms: 12000
            },
            ..
        }
    ));
}
#[test]
fn held_autolocks_at_ceiling_from_anchor() {
    for ceiling in [12000, 45000] {
        let r = Rig::new();
        let mut src = Program::new(&r, 0, 30);
        let Reply::Snapshot {
            target,
            anchor_seq: None,
            ..
        } = r.held_start(ceiling)
        else {
            panic!()
        };
        src.until(ceiling + 1000);
        let (same, plan) = stage_ready(r.desk(Request::Query {
            target: target.clone(),
        }));
        assert_eq!(same, target);
        assert_eq!(plan.first_seq, 0);
        assert_eq!(plan.planned_target_ms, 1000);
    }
}
#[test]
fn play_locks_elapsed() {
    for elapsed in [4000, 7300] {
        let r = Rig::new();
        let (mut src, target) = r.held_program();
        src.until(28000 + elapsed);
        let reply = r.desk(Request::Play {
            target: target.clone(),
        });
        assert!(
            matches!(reply, Reply::Snapshot { configured_delay_ms, .. } if configured_delay_ms == elapsed)
        );
        let (same, plan) = stage_ready(reply);
        assert_eq!(same, target);
        assert_eq!(plan.first_seq, 27);
    }
}
#[test]
fn play_before_min_is_invalid_delay() {
    let r = Rig::new();
    let (mut src, target) = r.held_program();
    src.until(31900);
    assert!(matches!(
        r.desk(Request::Play {
            target: target.clone()
        }),
        Reply::Rejected {
            reason: Reject::InvalidDelay
        }
    ));
    src.until(32000);
    assert_eq!(
        stage_ready(r.desk(Request::Play {
            target: target.clone()
        }))
        .0,
        target
    );
}
#[test]
fn play_invalid_mode_when_ready_buffered_or_probe() {
    for (mode, anchor) in [
        (Mode::Stage, Anchor::Held),
        (Mode::Stage, Anchor::Buffered),
        (Mode::Probe, Anchor::Buffered),
    ] {
        let r = Rig::new();
        let mut src = Program::new(&r, 0, 30);
        src.until(1000);
        let Reply::Snapshot { target, .. } = r.desk(Request::Start {
            from: None,
            mode,
            anchor,
            target: r.target(),
            delay_ms: 12000,
        }) else {
            panic!()
        };
        if anchor == Anchor::Held {
            src.until(13000);
            stage_ready(r.desk(Request::Query {
                target: target.clone(),
            }));
        }
        assert!(matches!(
            r.desk(Request::Play { target }),
            Reply::Rejected {
                reason: Reject::InvalidMode
            }
        ));
    }
}
#[test]
fn play_after_the_screen_became_a_mirror_is_denied() {
    let r = Rig::new();
    let (_src, target) = r.held_program();
    assert!(matches!(
        r.stage_step(Request::Play { target }),
        Reply::Rejected {
            reason: Reject::Denied
        }
    ));
}
impl Rig {
    /// The same window again. Any other one would end what runs in this one.
    fn desk_target(&self) -> Target {
        let Reply::Described { target } = self.desk(Request::Describe {}) else {
            panic!()
        };
        target
    }
    fn go_on(
        &self,
        seq: u64,
        play: bool,
        delay_ms: u64,
        axis: &super::fenced::StreamAxis,
    ) -> Reply {
        self.desk(Request::Start {
            target: self.desk_target(),
            mode: Mode::Stage,
            delay_ms,
            anchor: Anchor::Held,
            from: Some(super::wire::Moment {
                axis: axis.clone(),
                seq,
                play,
            }),
        })
    }
}
/// The delay, the held moment, and how much of the wait is over.
fn held_state(reply: &Reply) -> (u64, Option<u64>, Option<u64>) {
    let Reply::Snapshot {
        configured_delay_ms,
        anchor_seq,
        state,
        ..
    } = reply
    else {
        panic!("{reply:?}")
    };
    let waited = match state {
        State::Warming { buffered_ms, .. } => Some(*buffered_ms),
        _ => None,
    };
    (*configured_delay_ms, *anchor_seq, waited)
}
#[test]
fn a_new_player_goes_on_at_once_from_the_same_moment() {
    let r = Rig::new();
    let (mut src, target) = r.held_program();
    src.until(35000);
    let played = r.desk(Request::Play { target });
    let (_, plan) = stage_ready(played);
    let axis = plan.range.axis;
    src.until(37000);
    let again = r.go_on(27, true, 7000, &axis);
    assert_eq!(held_state(&again), (7000, Some(27), None));
    assert_eq!(stage_ready(again).1.planned_target_ms, 30000);
    // Long after its start has left the buffer.
    src.until(120000);
    let later = r.go_on(27, true, 7000, &axis);
    assert_eq!(stage_ready(later).1.planned_target_ms, 113000);
    // Without the moment, it would wait for the whole delay again.
    let (delay, _, waited) = held_state(&r.held_start(7000));
    assert!(delay == 7000 && waited.is_some_and(|ms| ms < 1000));
}
#[test]
fn a_played_moment_can_be_held_again_until_its_time_is_over() {
    let r = Rig::new();
    let (mut src, target) = r.held_program();
    src.until(35000);
    let (_, plan) = stage_ready(r.desk(Request::Play { target }));
    let axis = plan.range.axis;
    src.until(38000);
    let held = r.go_on(27, false, 45000, &axis);
    assert_eq!(held_state(&held), (45000, Some(27), Some(10000)));
    let Reply::Snapshot {
        target,
        anchor_axis,
        ..
    } = held
    else {
        panic!()
    };
    assert_eq!(anchor_axis.as_ref(), Some(&axis));
    src.until(40000);
    let played = r.desk(Request::Play { target });
    assert_eq!(held_state(&played), (12000, Some(27), None));
    // It would start by itself at 45 seconds, so after that nothing can be held any more.
    let stale = Reply::Rejected {
        reason: Reject::StalePlan,
    };
    src.until(73000);
    assert_eq!(r.go_on(27, false, 45000, &axis), stale);
    // Another run of the camera has other pictures under the same numbers.
    let mut other = axis.clone();
    other.fence.publisher_epoch += 1;
    assert_eq!(r.go_on(60, false, 45000, &other), stale);
    assert_eq!(r.go_on(900, false, 45000, &axis), stale);
    r.pilot.feed.reset().unwrap();
    assert_eq!(r.go_on(60, true, 7000, &axis), stale);
}
#[test]
fn a_mirrored_screen_plays_from_the_held_moment_and_gets_no_live_picture() {
    use super::live::LiveGet;
    let r = Rig::new();
    let mut src = Program::new(&r, 0, 30);
    src.until(1000);
    let Reply::Described { target } = r.stage_step(Request::Describe {}) else {
        panic!()
    };
    let Reply::Snapshot { target, .. } = r.stage_step(Request::Start {
        from: None,
        target,
        mode: Mode::Stage,
        delay_ms: 45000,
        anchor: Anchor::Held,
    }) else {
        panic!()
    };
    // Even for a window that claims to be private.
    let no_live = || {
        let private = || Some(VerifiedBinding::desk_private());
        let live = r.pilot.reserve_live().unwrap();
        let still = r.pilot.reserve_live_still().unwrap();
        assert_eq!(r.pilot.serve_live(LiveGet::Init, live, private), Err(403));
        assert_eq!(r.pilot.serve_live_still(still, private, || {}), Err(403));
    };
    no_live();
    src.until(8000);
    let played = r.stage_step(Request::Play { target });
    let Reply::Snapshot {
        configured_delay_ms,
        ..
    } = played
    else {
        panic!("{played:?}")
    };
    // The interval that was complete at the press ended at 1,000 ms, or began there.
    assert!((6000..=7000).contains(&configured_delay_ms));
    let (_, plan) = stage_ready(played);
    assert_eq!(plan.planned_target_ms, 8000 - configured_delay_ms);
    no_live();
}
#[test]
fn any_delay_that_fits_the_buffer_starts() {
    for delay in [3999, 45001] {
        assert!(matches!(
            Rig::new().held_start(delay),
            Reply::Rejected {
                reason: Reject::InvalidDelay
            }
        ));
    }
    for delay in [4000, 7321, 20000, 45000] {
        let r = Rig::new();
        let mut src = Program::new(&r, 0, 30);
        let Reply::Snapshot { target, .. } = r.held_start(delay) else {
            panic!()
        };
        // The first interval ends at 1,000 ms, and the wait counts from there.
        src.until(delay + 1100);
        let reply = r.desk(Request::Query { target });
        assert!(
            matches!(reply, Reply::Snapshot { configured_delay_ms, .. } if configured_delay_ms == delay)
        );
        stage_ready(reply);
    }
    // The countdown on a mirrored screen takes any delay as well, with its reserve of 10 seconds and one more.
    let r = Rig::new();
    let mut src = Program::new(&r, 0, 30);
    src.until(17000);
    let Reply::Snapshot {
        target,
        state: State::Warming { required_ms, .. },
        ..
    } = r.stage_start(7000)
    else {
        panic!()
    };
    assert_eq!(required_ms, 18000);
    src.until(18100);
    let (_, plan) = stage_ready(r.stage_step(Request::Query { target }));
    assert_eq!(plan.planned_target_ms, 11100);
}

/// The size of every picture, in the order of the video.
fn live_samples(bytes: &[u8]) -> Vec<(u32, u32)> {
    let at = bytes.windows(4).position(|w| w == b"trun").unwrap() + 8;
    let word = |i: usize| u32::from_be_bytes(bytes[i..i + 4].try_into().unwrap());
    (0..word(at) as usize)
        .map(|i| (word(at + 8 + i * 12), word(at + 12 + i * 12)))
        .collect()
}
#[test]
fn live_video_has_the_pictures_of_the_unfinished_second() {
    use super::live::LiveGet::{Frames, Init};
    let r = Rig::new();
    let mut src = Program::new(&r, 0, 30);
    let desk = || Some(VerifiedBinding::desk_private());
    let get = |what| r.pilot.serve_live(what, r.pilot.reserve_live()?, desk);
    assert_eq!(get(Init), Err(404)); // No video yet.
    src.until(500);
    // Nobody asked before, so these pictures were not kept. The next keyframe comes at 1,000 ms.
    let init = get(Init).unwrap();
    assert!(init.codec.as_deref().unwrap().starts_with("avc1."));
    assert_eq!(&init.bytes[4..8], b"ftyp");
    let run = init.run;
    src.until(900);
    assert!(get(Frames { run, after: 0 }).unwrap().bytes.is_empty());
    src.until(1200);
    // 1,000 to 1,200 ms are seven pictures. The newest one waits for the next.
    let first = get(Frames { run, after: 0 }).unwrap();
    let samples = live_samples(&first.bytes);
    assert_eq!(samples.len(), 6);
    assert_eq!(samples.iter().map(|s| s.0).sum::<u32>(), 200 * 90);
    assert_eq!(first.last, 6);
    let run_again = Frames {
        run,
        after: first.last,
    };
    assert!(get(run_again).unwrap().bytes.is_empty());
    src.until(1300);
    let second = get(run_again).unwrap();
    assert_eq!(live_samples(&second.bytes).len(), 3);
    assert_eq!(second.last, 9);
    // Nothing was lost across a keyframe.
    src.until(2100);
    assert_eq!(
        live_samples(&get(Frames { run, after: 9 }).unwrap().bytes).len(),
        24
    );
    // A place that is long gone, and another run of the source.
    src.until(6000);
    assert_eq!(get(Frames { run, after: 9 }), Err(410));
    let other = super::live::Run {
        generation: run.generation + 1,
        ..run
    };
    assert_eq!(
        get(Frames {
            run: other,
            after: 0
        }),
        Err(409)
    );
}
#[test]
fn live_shared_address_delivers_pictures_in_order_and_checks_boundaries() {
    use super::live::{
        LiveGet::{Frames, Init},
        NEXT_AFTER,
    };
    let r = Rig::new();
    let mut src = Program::new(&r, 0, 30);
    let desk = || Some(VerifiedBinding::desk_private());
    let get = |what| r.pilot.serve_live(what, r.pilot.reserve_live()?, desk);
    src.until(500);
    let probe = r.pilot.feed.try_save_view().unwrap();
    let pre_run = super::live::Run {
        generation: probe.generation(),
        publisher: probe.publisher_epoch(),
        codec: probe.codec_epoch(),
    };
    drop(probe);
    // Asking the shared address before any header is refused with 410.
    assert_eq!(
        get(Frames {
            run: pre_run,
            after: NEXT_AFTER,
        }),
        Err(410)
    );
    let init = get(Init).unwrap();
    assert_eq!((init.after, init.last), (0, NEXT_AFTER));
    let run = init.run;
    let shared = Frames {
        run,
        after: NEXT_AFTER,
    };
    src.until(900);
    let before_key = get(shared).unwrap();
    assert!(before_key.bytes.is_empty());
    assert_eq!((before_key.after, before_key.last), (0, 0));
    src.until(1200);
    let first = get(shared).unwrap();
    assert_eq!((first.after, first.last), (0, 6));
    assert_eq!(live_samples(&first.bytes).len(), 6);
    // Calling again before any new frame keeps the same boundary and returns empty.
    let idle = get(shared).unwrap();
    assert!(idle.bytes.is_empty());
    assert_eq!((idle.after, idle.last), (6, 6));
    src.until(1300);
    let second = get(shared).unwrap();
    assert_eq!((second.after, second.last), (6, 9));
    assert_eq!(live_samples(&second.bytes).len(), 3);
    src.until(2100);
    let third = get(shared).unwrap();
    assert_eq!((third.after, third.last), (9, 33));
    assert_eq!(live_samples(&third.bytes).len(), 24);
    // A new header resets the cursor to the newest keyframe.
    src.until(3200);
    let init2 = get(Init).unwrap();
    assert_eq!((init2.after, init2.last), (0, NEXT_AFTER));
    let restarted = get(shared).unwrap();
    assert_eq!(restarted.after, 0);
    assert_eq!(live_samples(&restarted.bytes).len(), 6);
    assert_eq!(restarted.last, 66);
    // Another run returns 409.
    let other = super::live::Run {
        generation: run.generation + 1,
        ..run
    };
    assert_eq!(
        get(Frames {
            run: other,
            after: NEXT_AFTER,
        }),
        Err(409)
    );
    // The old address with an explicit frame number still works and reports the boundary.
    src.until(3300);
    let explicit = get(Frames { run, after: 66 }).unwrap();
    assert_eq!((explicit.after, explicit.last), (66, 69));
    assert_eq!(live_samples(&explicit.bytes).len(), 3);
}
#[test]
fn live_retries_brief_lock_contention_and_respects_screen_changes() {
    use super::live::{
        LiveGet::{Frames, Init},
        NEXT_AFTER,
    };
    use std::time::{Duration, Instant};
    let r = Rig::new();
    let mut src = Program::new(&r, 0, 30);
    let desk = || Some(VerifiedBinding::desk_private());
    let get = |what| r.pilot.serve_live(what, r.pilot.reserve_live()?, desk);
    src.until(500);
    let run = get(Init).unwrap().run;
    src.until(1200);
    let pilot = &r.pilot;
    // Brief lock (~5 ms) on registry succeeds with 200 instead of 503.
    let first = std::thread::scope(|s| {
        let (tx, rx) = std::sync::mpsc::channel();
        s.spawn(move || {
            let _guard = pilot.registry.lock().unwrap();
            tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(5));
        });
        rx.recv().unwrap();
        pilot.serve_live(
            Frames {
                run,
                after: NEXT_AFTER,
            },
            pilot.reserve_live().unwrap(),
            desk,
        )
    });
    let first = first.expect("brief registry contention must not return 503");
    assert_eq!((first.after, first.last), (0, 6));
    assert_eq!(live_samples(&first.bytes).len(), 6);

    // Brief lock (~5 ms) on feed succeeds with 200 instead of 503.
    src.until(1300);
    let second = std::thread::scope(|s| {
        let (tx, rx) = std::sync::mpsc::channel();
        s.spawn(move || {
            let _view = pilot.feed.view().unwrap();
            tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(5));
        });
        rx.recv().unwrap();
        pilot.serve_live(
            Frames {
                run,
                after: NEXT_AFTER,
            },
            pilot.reserve_live().unwrap(),
            desk,
        )
    });
    let second = second.expect("brief feed contention must not return 503");
    assert_eq!((second.after, second.last), (6, 9));
    assert_eq!(live_samples(&second.bytes).len(), 3);

    // Long lock on registry or feed fails with 503 well under 250 ms.
    src.until(1400);
    for lock_feed in [false, true] {
        let (res, elapsed) = std::thread::scope(|s| {
            let (tx, rx) = std::sync::mpsc::channel();
            s.spawn(move || {
                if lock_feed {
                    let _view = pilot.feed.view().unwrap();
                    tx.send(()).unwrap();
                    std::thread::sleep(Duration::from_millis(120));
                } else {
                    let _guard = pilot.registry.lock().unwrap();
                    tx.send(()).unwrap();
                    std::thread::sleep(Duration::from_millis(120));
                }
            });
            rx.recv().unwrap();
            let started = Instant::now();
            let res = pilot.serve_live(
                Frames {
                    run,
                    after: NEXT_AFTER,
                },
                pilot.reserve_live().unwrap(),
                desk,
            );
            (res, started.elapsed())
        });
        assert_eq!(res, Err(503));
        assert!(
            elapsed < Duration::from_millis(200),
            "503 took {elapsed:?} (must stay well under 250 ms)"
        );
    }

    // Screens changing while waiting on a lock returns 503, no picture, and does not advance the cursor.
    let changed = std::thread::scope(|s| {
        let (tx, rx) = std::sync::mpsc::channel();
        s.spawn(move || {
            let _guard = pilot.registry.lock().unwrap();
            tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(5));
            pilot.screens_changed();
        });
        rx.recv().unwrap();
        pilot.serve_live(
            Frames {
                run,
                after: NEXT_AFTER,
            },
            pilot.reserve_live().unwrap(),
            desk,
        )
    });
    assert_eq!(changed, Err(503));
    // Cursor remained at 9 so the next allowed request continues cleanly from 9.
    let after_change = get(Frames {
        run,
        after: NEXT_AFTER,
    })
    .unwrap();
    assert_eq!(after_change.after, 9);
    assert_eq!(after_change.last, 12);
}
#[test]
fn live_video_keeps_nothing_while_nobody_asks_and_never_blocks_the_delayed_video() {
    use super::live::LiveGet::{Frames, Init};
    let r = Rig::new();
    let mut src = Program::new(&r, 0, 30);
    let desk = || Some(VerifiedBinding::desk_private());
    let get = |what| r.pilot.serve_live(what, r.pilot.reserve_live()?, desk);
    src.until(100);
    let run = get(Init).unwrap().run;
    // The delayed video has the media permit, and the live video still answers. It takes no permit of the others.
    let media = r.pilot.reserve().unwrap();
    src.until(1100);
    assert!(!get(Frames { run, after: 0 }).unwrap().bytes.is_empty());
    drop(media);
    let one = r.pilot.reserve_live().unwrap();
    assert!(matches!(r.pilot.reserve_live(), Err(503)));
    assert!(r.pilot.reserve().is_ok());
    drop(one);
    // Nobody asks for two seconds, so nothing is kept until the next question.
    r.clock.0.store(2000, SeqCst);
    src.until(3500);
    assert!(get(Frames { run, after: 0 }).unwrap().bytes.is_empty());
}
#[test]
fn live_video_is_only_for_a_private_screen() {
    use super::live::LiveGet::{Frames, Init};
    let r = Rig::new();
    let mut src = Program::new(&r, 0, 30);
    let private = std::cell::Cell::new(true);
    let screen = || {
        Some(if private.get() {
            VerifiedBinding::desk_private()
        } else {
            VerifiedBinding::main()
        })
    };
    let get = |what| r.pilot.serve_live(what, r.pilot.reserve_live()?, screen);
    src.until(100);
    for refused in [
        None,
        Some(VerifiedBinding::main()),
        Some(VerifiedBinding::stage()),
        Some(VerifiedBinding::denied()),
    ] {
        assert_eq!(
            r.pilot
                .serve_live(Init, r.pilot.reserve_live().unwrap(), || refused.clone()),
            Err(403)
        );
    }
    let run = get(Init).unwrap().run;
    // The screen changes while it runs. One good answer counts for less than 250 ms.
    private.set(false);
    if cfg!(target_os = "linux") {
        r.clock.0.store(249, SeqCst);
        assert!(get(Frames { run, after: 0 }).is_ok());
        r.clock.0.store(250, SeqCst);
    }
    // Other systems do not tell about a change, so there not even the next request gets a picture.
    assert_eq!(get(Frames { run, after: 0 }), Err(403));
    private.set(true);
    assert!(get(Frames { run, after: 0 }).is_ok());
    // The delayed video starts on a mirrored screen, and the answer from before no longer counts.
    let Reply::Snapshot { target, .. } = r.stage_start(12000) else {
        panic!()
    };
    assert_eq!(get(Frames { run, after: 0 }), Err(403));
    r.stage_step(Request::Stop { target });
    assert!(get(Frames { run, after: 0 }).is_ok());
    r.pilot.detach();
    assert_eq!(get(Init), Err(403));
}
/// Asking the system about its screens can take 250 ms. Nothing else may wait for it.
#[test]
fn a_slow_look_at_the_screens_holds_up_nothing() {
    use super::live::LiveGet::Init;
    use super::save_wire;
    let folder = tempfile::tempdir().unwrap();
    let r = save_tests::rig(folder.path());
    let mut src = Program::new(&r, 0, 30);
    src.until(24000);
    let pilot = &r.pilot;
    std::thread::scope(|s| {
        let (looking, looks) = std::sync::mpsc::channel();
        let (done, finished) = std::sync::mpsc::channel();
        let answer = s.spawn(move || {
            pilot.serve_live(Init, pilot.reserve_live().unwrap(), || {
                looking.send(()).unwrap();
                // A look that ends only when everything else is through, or after two seconds.
                let free = finished.recv_timeout(std::time::Duration::from_secs(2));
                assert!(free.is_ok(), "something waited for the look at the screens");
                Some(VerifiedBinding::desk_private())
            })
        });
        looks.recv().unwrap();
        let hold = CaptureHoldRegistry::new();
        let desk = |request| {
            pilot.step(
                request,
                || Some(VerifiedBinding::desk_stage()),
                &hold,
                || {},
            )
        };
        let Reply::Described { target } = desk(Request::Describe {}) else {
            panic!()
        };
        // A start, the delayed video, a Save, a stop and the end of the window.
        let (target, plan) = stage_ready(desk(Request::Start {
            target,
            mode: Mode::Stage,
            delay_ms: 12000,
            anchor: Anchor::Buffered,
            from: None,
        }));
        let first = route(&target, &plan, Track::V, None);
        let window = || Some(VerifiedBinding::desk_stage());
        let video = pilot.serve(first, pilot.reserve().unwrap(), window, || {});
        assert!(video.is_ok(), "{video:?}");
        let clip = save_tests::intent(&target, plan.plan_id, 5000, 8000);
        let saved = pilot.save_step(save_wire::Request::Save(clip), &window().unwrap());
        assert!(matches!(saved, save_wire::Reply::Saved { .. }), "{saved:?}");
        desk(Request::Stop { target });
        pilot.sample_edge();
        pilot.screens_changed();
        pilot.detach();
        done.send(()).unwrap();
        // And the look from before all that counts for nothing.
        assert!(answer.join().unwrap().is_err());
    });
}
#[test]
fn a_change_of_the_screens_ends_the_live_picture_before_the_next_look() {
    use super::live::LiveGet::{Frames, Init};
    let r = Rig::new();
    let mut src = Program::new(&r, 0, 30);
    src.until(100);
    let looks = std::cell::Cell::new(0);
    let private = std::cell::Cell::new(true);
    let screen = || {
        looks.set(looks.get() + 1);
        private.get().then(VerifiedBinding::desk_private)
    };
    let get = |what| r.pilot.serve_live(what, r.pilot.reserve_live()?, screen);
    let run = get(Init).unwrap().run;
    assert!(get(Frames { run, after: 0 }).is_ok());
    // The second answer still counted on the first look, except where every request looks again.
    assert_eq!(looks.get(), if cfg!(target_os = "linux") { 1 } else { 2 });
    private.set(false);
    r.pilot.screens_changed();
    assert_eq!(get(Frames { run, after: 0 }), Err(403));
    // The screens change while somebody looks. What was seen may be from before.
    let during = || {
        r.pilot.screens_changed();
        Some(VerifiedBinding::desk_private())
    };
    let permit = r.pilot.reserve_live().unwrap();
    assert_eq!(r.pilot.serve_live(Init, permit, during), Err(503));
    assert_eq!(get(Init), Err(403));
}
#[test]
fn a_high_bitrate_only_limits_how_long_a_moment_can_be_held() {
    // 30 pictures of 110 KB are 26 Mbit in a second: too much for 45 seconds, enough for a shorter delay.
    const PICTURE: usize = 110_000;
    let r = Rig::new();
    let mut src = Program::heavy(&r, PICTURE);
    src.until(1000);
    let Reply::Snapshot { target, .. } = r.held_start(45000) else {
        panic!()
    };
    src.until(8000);
    // The text on the screen names the time that is really left.
    let Reply::Snapshot {
        state: State::Warming { required_ms, .. },
        ..
    } = r.desk(Request::Query {
        target: target.clone(),
    })
    else {
        panic!()
    };
    assert!((10_000..40_000).contains(&required_ms), "{required_ms}");
    // Nobody presses, so it starts by itself then, and it keeps that delay.
    let mut at = 8000;
    let delay = loop {
        at += 250;
        src.until(at);
        match r.desk(Request::Query {
            target: target.clone(),
        }) {
            Reply::Snapshot {
                state: State::Warming { .. },
                ..
            } => assert!(at < 60_000),
            Reply::Snapshot {
                state: State::Ready { .. },
                configured_delay_ms,
                ..
            } => break configured_delay_ms,
            other => panic!("{other:?}"),
        }
    };
    assert!(delay.abs_diff(required_ms) < 1000);
    // A person who presses earlier is not refused either.
    let r = Rig::new();
    let mut src = Program::heavy(&r, PICTURE);
    src.until(1000);
    let Reply::Snapshot { target, .. } = r.held_start(45000) else {
        panic!()
    };
    src.until(8000);
    stage_ready(r.desk(Request::Play { target }));
}
/// The bitrate can rise while a moment is held. Playback still begins with that moment, never seconds after it.
#[test]
fn a_rising_bitrate_never_skips_the_held_moment() {
    for (calm, press) in [(12_000, false), (12_000, true), (24_000, false)] {
        let r = Rig::new();
        let mut src = Program::new(&r, 0, 30);
        src.until(1000);
        let Reply::Snapshot { target, .. } = r.held_start(45000) else {
            panic!()
        };
        let query = || {
            r.desk(Request::Query {
                target: target.clone(),
            })
        };
        src.until(calm);
        assert!(matches!(
            query(),
            Reply::Snapshot {
                state: State::Warming { .. },
                ..
            }
        ));
        src.filler = 110_000;
        let mut at = calm;
        let reply = loop {
            at += 250;
            src.until(at);
            if press && at == calm + 1500 {
                break r.desk(Request::Play {
                    target: target.clone(),
                });
            }
            match query() {
                reply @ Reply::Snapshot {
                    state: State::Ready { .. },
                    ..
                } => break reply,
                Reply::Snapshot {
                    state: State::Warming { .. },
                    ..
                } => assert!(at < 45_000),
                other => panic!("{other:?}"),
            }
        };
        let Reply::Snapshot {
            configured_delay_ms,
            edge_pts_ms: Some(edge),
            ..
        } = &reply
        else {
            panic!()
        };
        // The held second ended at 1,000 ms. The first picture that plays is the one right after it.
        assert_eq!(edge - configured_delay_ms, 1000, "{calm} {press}");
        assert_eq!(stage_ready(reply).1.planned_target_ms, 1000);
    }
}
#[test]
fn live_routes_are_exact() {
    use super::live::{LiveGet, Run};
    use crate::protocol::pilot::{live_response, parse_route, PilotRoute};
    use tauri::http::{HeaderValue, Request as Http};
    let ask = |path: &str, origin: &str| {
        parse_route(
            "main",
            &Http::builder()
                .uri(format!("rfcache://localhost{path}"))
                .header("origin", origin)
                .body(vec![])
                .unwrap(),
        )
    };
    let ours = super::playhead::ORIGIN;
    let run = Run {
        generation: 1,
        publisher: 2,
        codec: 0,
    };
    assert_eq!(
        ask("/live/v1/init", ours),
        Ok(PilotRoute::Live(LiveGet::Init))
    );
    assert_eq!(
        ask("/live/v1/frames/1/2/0/7", ours),
        Ok(PilotRoute::Live(LiveGet::Frames { run, after: 7 }))
    );
    for path in [
        "/live/v1/",
        "/live/v1/init/",
        "/live/v1/frames/1/2/0",
        "/live/v1/frames/1/2/0/07",
        "/live/v1/frames/1/2/0/7/1",
        "/live/v1/init?x=1",
    ] {
        assert_eq!(ask(path, ours), Err(400), "{path}");
    }
    assert_eq!(ask("/live/v1/init", "null"), Err(403));
    let origin = HeaderValue::from_static(ours);
    let part = super::live::LivePart {
        run,
        after: 5,
        last: 7,
        codec: None,
        bytes: vec![],
    };
    let empty = live_response(Some(&origin), Ok(part.clone()));
    assert_eq!(
        (
            empty.status().as_u16(),
            &empty.headers()["x-rf-after"],
            &empty.headers()["x-rf-last"]
        ),
        (204, &HeaderValue::from(5), &HeaderValue::from(7))
    );
    let full = live_response(
        Some(&origin),
        Ok(super::live::LivePart {
            bytes: vec![1],
            ..part
        }),
    );
    assert_eq!(full.status(), 200);
    assert_eq!(full.headers()["x-rf-run"], "1/2/0");
    assert_eq!(full.headers()["x-rf-after"], "5");
    // The page refuses an answer without a length, and it can only read the headers that are named here.
    assert_eq!(full.headers()["content-length"], "1");
    let named = full.headers()["access-control-expose-headers"]
        .to_str()
        .unwrap();
    for header in [
        "content-length",
        "x-rf-proto",
        "x-rf-run",
        "x-rf-after",
        "x-rf-last",
        "x-rf-codec",
    ] {
        assert!(named.split(", ").any(|h| h == header), "{header}");
    }
    assert_eq!(full.headers()["cache-control"], "no-store");
}
#[test]
fn missing_anchor_defaults_to_buffered_and_keeps_23s() {
    let r = Rig::new();
    let mut src = Program::new(&r, 0, 30);
    src.until(12000);
    let raw = json!({"op":"start", "mode":"stage", "target":r.target(), "delay_ms":12000});
    let request: Request = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(serde_json::to_value(&request).unwrap(), raw);
    assert!(matches!(
        r.desk(request),
        Reply::Snapshot {
            anchor_seq: None,
            state: State::Warming {
                required_ms: 23000,
                ..
            },
            ..
        }
    ));
}
#[test]
fn lookback_and_return_live_respect_anchor_floor() {
    let r = Rig::new();
    let (mut src, target) = r.held_program();
    src.until(35000);
    let (_, plan) = stage_ready(r.desk(Request::Play {
        target: target.clone(),
    }));
    let Reply::ReplayBounds { bounds, .. } = r.desk(Request::ReplayBounds {
        target: target.clone(),
    }) else {
        panic!()
    };
    assert!(bounds.oldest_ms >= 27000 && bounds.keys.iter().all(|k| k.start_ms >= 27000));
    let seek = |cursor_ms| {
        r.desk(Request::LookBack {
            target: target.clone(),
            axis: plan.range.axis.clone(),
            switch_id: id("4"),
            cursor_ms,
        })
    };
    assert!(matches!(
        seek(26999),
        Reply::Rejected {
            reason: Reject::StalePlan
        }
    ));
    let Reply::ReplayWindow { target: back, .. } = seek(28000) else {
        panic!()
    };
    let reply = r.desk(Request::ReturnLive {
        target: back,
        switch_id: id("5"),
    });
    assert!(matches!(
        reply,
        Reply::Snapshot {
            anchor_seq: Some(27),
            configured_delay_ms: 7000,
            ..
        }
    ));
    stage_ready(reply);
}
#[test]
fn anchor_evicted_is_discontinuity() {
    let r = Rig::new();
    let (mut src, target) = r.held_program();
    src.until(90000);
    assert!(matches!(
        r.desk(Request::Query { target }),
        Reply::Snapshot {
            state: State::Discontinuity {
                reason: ReadError::Evicted
            },
            ..
        }
    ));
}
#[test]
fn held_high_bitrate_rejected_by_ceiling_projection() {
    use super::fenced::History;
    let r = Rig::new();
    let (_src, target) = r.held_program();
    let h = r.pilot.history(&target).unwrap();
    let mut c = h.coverage(&h.axis()).unwrap();
    Arc::make_mut(c.rows.last_mut().unwrap()).size = 3_000_000;
    let suffix = c.since(27).unwrap();
    assert_eq!(suffix.stage_fits(23000), Ok(()));
    assert_eq!(suffix.stage_fits(56000), Err(ReadError::Limit));
}
#[test]
fn play_wire_roundtrip_and_deny_unknown_fields() {
    let mut raw = json!({"op":"play","target":Rig::new().target()});
    let request: Request = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(serde_json::to_value(request).unwrap(), raw);
    raw["delay_ms"] = json!(5000);
    assert!(serde_json::from_value::<Request>(raw).is_err());
}
#[cfg(feature = "media-craft")]
#[test]
fn live_still_without_reader_desk_200_and_non_private_403() {
    let r = Rig::new();
    let mut src = Source::publish(&r.pilot);
    src.seal(1000);
    let origin = tauri::http::HeaderValue::from_static(super::playhead::ORIGIN);
    for (binding, status) in [
        (VerifiedBinding::desk_private(), 200),
        (VerifiedBinding::main(), 403),
        (VerifiedBinding::stage(), 403),
    ] {
        let result = r.pilot.serve_live_still(
            r.pilot.reserve_live_still().unwrap(),
            || Some(binding.clone()),
            || {},
        );
        assert_eq!(
            crate::protocol::pilot::live_still_response(Some(&origin), result).status(),
            status
        );
    }
    assert!(r.target().reader.is_none());
}
#[test]
fn stage_admits_1001ms_ntsc_gops_and_rejects_1002ms_gops() {
    use super::fenced::History;
    let r = Rig::new();
    let mut src = Source::publish(&r.pilot);
    let mut t = 0u32;
    let mut audio_k = 0u64;
    let push_audio_through = |src: &mut Source, audio_k: &mut u64, limit: u32| loop {
        let apts = ((*audio_k * 1024 * 1000) / 48_000) as u32;
        if apts > limit {
            break;
        }
        src.tx.packet(false, apts, sample(&[0xaf, 1])).unwrap();
        *audio_k += 1;
    };
    let push_ntsc_gop =
        |src: &mut Source, t: &mut u32, audio_k: &mut u64, span: u32, skip_idr: bool| {
            let start = *t;
            let end = start + span;
            let first_f = u32::from(skip_idr);
            for f in first_f..30u32 {
                let pts = start + ((u64::from(f) * u64::from(span)) / 30) as u32;
                src.tx
                    .packet(true, pts, sample(&[if f == 0 { 0x17 } else { 0x27 }, 1]))
                    .unwrap();
                push_audio_through(src, audio_k, pts);
            }
            *t = end;
        };
    for _ in 0..57 {
        push_ntsc_gop(&mut src, &mut t, &mut audio_k, 1001, false);
    }
    src.tx.packet(true, t, sample(&[0x17, 1])).unwrap();
    push_audio_through(&mut src, &mut audio_k, t + 22);
    let media = Arc::new(Semaphore::new(1));
    let target = r.target();
    let coverage = {
        let h = LiveHistory {
            view: r.pilot.feed.view().unwrap(),
            target: &target,
            media: &media,
        };
        h.coverage(&h.axis()).unwrap()
    };
    assert_eq!(coverage.boundary_ms, 1001);
    assert_eq!(coverage.stage_admitted(56_000), Ok(true));

    push_ntsc_gop(&mut src, &mut t, &mut audio_k, 1002, true);
    src.tx.packet(true, t, sample(&[0x17, 1])).unwrap();
    push_audio_through(&mut src, &mut audio_k, t + 22);
    let over = {
        let h = LiveHistory {
            view: r.pilot.feed.view().unwrap(),
            target: &target,
            media: &media,
        };
        h.coverage(&h.axis()).unwrap()
    };
    assert_eq!(over.boundary_ms, 1002);
    assert_eq!(over.stage_admitted(56_000), Err(ReadError::Limit));
}

/// On Linux and macOS the buffer's own clock stops during sleep, and a sender on the same computer
/// goes on with continuous timestamps. Without the sleep clock the two sides look like one video.
#[test]
fn sleep_ends_the_old_video_even_when_every_timestamp_continues() {
    let r = Rig::new();
    let (mut src, read) = r.ready();
    let before = r.pilot.feed.view().unwrap().generation();
    r.clock.1.store(8 * 3_600_000, SeqCst);

    // A Save looks first, before anything else has noticed the sleep.
    assert!(matches!(
        r.pilot.feed.try_save_view().map(|_| ()),
        Err(ReadError::SignalLost)
    ));
    // The plan from before the sleep reads nothing, and the reader is told why.
    assert!(matches!(
        r.step(read),
        Reply::ReadFailed {
            reason: ReadError::SignalLost,
            ..
        }
    ));
    {
        let view = r.pilot.feed.view().unwrap();
        assert_eq!(view.generation(), before + 1);
        assert!(view.snapshot().unwrap().is_empty());
        assert!(view.edge().is_none());
    }

    // Packets that were on their way when the computer slept are dropped with their keyframes.
    src.seal(1000);
    src.seal(1000);
    assert!(r.pilot.feed.view().unwrap().snapshot().unwrap().is_empty());
    let first_after = src.end.unwrap() + 200;
    r.clock.0.store(1500, SeqCst);
    src.pair(first_after, true);
    src.end = Some(first_after);
    src.seal(1000);
    src.seal(1000);
    let rows = r.pilot.feed.view().unwrap().snapshot().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].video_ms[0], u64::from(first_after));
    assert_eq!(r.pilot.feed.view().unwrap().generation(), before + 1);
    // The delay has to fill again before anything can play.
    assert!(matches!(
        r.start(12000),
        Reply::Snapshot {
            state: State::Warming {
                buffered_ms: 1000,
                ..
            },
            ..
        }
    ));
}

#[test]
fn a_pause_that_is_not_sleep_keeps_the_video() {
    let r = Rig::new();
    let (_src, _) = r.ready();
    let before = r.pilot.feed.view().unwrap().generation();
    r.clock.1.store(499, SeqCst);
    r.clock.0.store(2000, SeqCst);
    let view = r.pilot.feed.view().unwrap();
    assert_eq!(view.generation(), before);
    assert_eq!(view.snapshot().unwrap().len(), 2);
}
