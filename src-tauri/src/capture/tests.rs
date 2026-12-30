//! Included from delay so these tests exercise its actual private scoped read plans.
use super::{
    fenced::{History, LiveHistory, ReadBudget},
    playhead::Target,
    DelaySession,
};
use crate::{
    buffer::{GopBuffer, SourceId},
    capture::{
        flv::{fixture, FlvReader, Tag},
        ipc::*,
        linux, recipe,
        silence::{SilenceInjector, ASC, AU},
        supervisor::{Control, Pipe},
        CaptureService, Device,
    },
    rtmp::{
        dvr::{self, Clock, ReadError},
        DvrFeed,
    },
    stitcher::fmp4::stage::{self, Track},
    AppState,
};
use serde_json::{json, Value};
use std::{
    io::Write,
    process::{Command, Stdio},
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant},
};

struct Frozen;
impl Clock for Frozen {
    fn now(&self) -> u64 {
        0
    }
}
fn feed() -> Arc<DvrFeed> {
    Arc::new(DvrFeed::new(SourceId::mint().unwrap(), Arc::new(Frozen)).unwrap())
}
fn app() -> AppState {
    AppState::new_pilot_with(SourceId::mint, Arc::new(Frozen)).unwrap()
}
fn tag(data: &[u8], dts: u32) -> Tag<'_> {
    Tag {
        video: true,
        dts,
        data,
    }
}
fn flv() -> Vec<u8> {
    let mut bytes = b"FLV\x01\x05\0\0\0\x09\0\0\0\0".to_vec();
    for (kind, data) in [(9, &[0x17, 1, 0, 0, 0][..]), (8, AU)] {
        bytes.extend([
            kind,
            0,
            0,
            data.len() as u8,
            0x34,
            0x56,
            0x78,
            0x12,
            0,
            0,
            0,
        ]);
        bytes.extend(data);
        bytes.extend((11 + data.len() as u32).to_be_bytes());
    }
    bytes
}
#[test]
fn every_split_and_bytewise_framing() {
    let bytes = flv();
    for split in 0..=bytes.len() {
        let mut parser = FlvReader::default();
        let mut tags = Vec::new();
        let mut emit = |t: Tag<'_>| {
            tags.push((t.video, t.dts, t.data.to_vec()));
            Ok(())
        };
        for part in [&bytes[..split], &bytes[split..]] {
            parser.push(part, &mut emit).unwrap();
        }
        parser.finish().unwrap();
        assert_eq!(
            tags,
            vec![
                (true, 0x12345678, vec![0x17, 1, 0, 0, 0]),
                (false, 0x12345678, AU.to_vec())
            ]
        );
    }
    let mut parser = FlvReader::default();
    for b in bytes {
        parser.push(&[b], |_| Ok(())).unwrap();
    }
    parser.finish().unwrap();
}
fn parse(bytes: &[u8]) -> Result<(), ReadError> {
    let mut reader = FlvReader::default();
    reader.push(bytes, |_| Ok(()))?;
    reader.finish()
}
#[test]
fn corruption_metadata_truncation_and_limits_are_terminal() {
    let bytes = flv();
    assert!(FlvReader::video_only()
        .push(&bytes[..13], |_| Ok(()))
        .is_err());
    for n in 0..bytes.len() {
        if !matches!(n, 13 | 33) {
            assert!(parse(&bytes[..n]).is_err(), "truncation {n}");
        }
    }
    for (i, v) in [
        (0, 0),
        (3, 2),
        (4, 4),
        (8, 10),
        (12, 1),
        (13, 18),
        (16, 4),
        (21, 1),
        (32, 0),
        (36, 1),
    ] {
        let mut bad = bytes.clone();
        bad[i] = v;
        assert!(parse(&bad).is_err(), "corrupt {i}");
    }
    let mut bad = bytes.clone();
    bad.push(0);
    assert!(parse(&bad).is_err());
    for len in [(4u32 << 20) + 1, (64 << 10) + 1] {
        let mut bad = bytes.clone();
        bad[14..17].copy_from_slice(&len.to_be_bytes()[1..]);
        bad[25] = 0;
        let mut reader = FlvReader::default();
        assert_eq!(reader.push(&bad[..26], |_| Ok(())), Err(ReadError::Limit));
        assert!(reader.push(&bytes, |_| Ok(())).is_err());
    }
}
#[test]
fn hour_of_real_dvr_seals_has_exact_silent_clock_across_dts_wrap() {
    let feed = feed();
    let mut sink = SilenceInjector::new(feed.clone(), AudioMode::SilentSynthetic).unwrap();
    let config = fixture(&[0x17, 0]);
    let key = fixture(&[0x17, 1]);
    let inter = fixture(&[0x27, 1]);
    let anchor = u64::from(u32::MAX) - 501;
    sink.packet(tag(config, 0)).unwrap();
    sink.packet(tag(inter, 0)).unwrap();
    assert!(feed.view().unwrap().edge().is_none());
    let mut k = 0u64;
    for i in 0..=3601u64 * 30 + 1 {
        let dts = (anchor + (100 * i + 1) / 3) as u32;
        sink.packet(tag(if i % 30 == 0 { key } else { inter }, dts))
            .unwrap();
        if i > 30 && i % 30 == 1 {
            let view = feed.view().unwrap();
            let row = view.snapshot().unwrap().pop().unwrap();
            stage::timing(&row).unwrap();
            assert_eq!(row.next_video_ms, anchor + i / 30 * 1000);
            for &ms in &row.audio_ms {
                assert_eq!(ms, anchor + (64 * k + 1) / 3);
                k += 1;
            }
            assert_eq!(row.next_audio_ms, anchor + (64 * k + 1) / 3);
        }
    }
    assert!(k > 168750);
    let view = feed.view().unwrap();
    assert_eq!(
        view.init().unwrap().header_bytes().unwrap().1.as_deref(),
        Some(ASC)
    );
    assert!(view.bytes() <= dvr::MAX_BYTES);
}
#[test]
fn stage_probe_needs_near_one_second_gops() {
    for (frames, span, expected) in [
        (15, 500, Err(ReadError::Gap)),
        (28, 980, Err(ReadError::Gap)),
        (30, 1000, Ok(true)),
        (30, 1001, Ok(true)),
        (30, 1002, Err(ReadError::Gap)),
    ] {
        let feed = feed();
        let mut sink = SilenceInjector::new(feed.clone(), AudioMode::SilentSynthetic).unwrap();
        sink.packet(tag(fixture(&[0x17, 0]), 0)).unwrap();
        let key = fixture(&[0x17, 1]);
        let inter = fixture(&[0x27, 1]);
        let result = (0..=frames + 1).try_for_each(|i| {
            let data = if i % frames == 0 { key } else { inter };
            sink.packet(tag(data, (span * i + frames / 2) / frames))
        });
        assert_eq!(
            result.and_then(|_| recipe::probe(&feed)),
            expected,
            "{frames} frames in {span} ms"
        );
    }
}

#[test]
fn real_audio_is_never_overlaid_and_generation_change_requires_a_new_anchor() {
    let feed = feed();
    assert!(SilenceInjector::new(feed.clone(), AudioMode::RealPaired).is_err());
    let mut sink = SilenceInjector::new(feed.clone(), AudioMode::SilentSynthetic).unwrap();
    assert!(sink
        .packet(Tag {
            video: false,
            dts: 0,
            data: ASC
        })
        .is_err());
    sink.packet(tag(fixture(&[0x17, 0]), 0)).unwrap();
    sink.packet(tag(fixture(&[0x17, 1]), 700)).unwrap();
    feed.reset().unwrap();
    assert!(sink.packet(tag(fixture(&[0x27, 1]), 733)).is_err());
    drop(sink);
    let mut fresh = SilenceInjector::new(feed.clone(), AudioMode::SilentSynthetic).unwrap();
    fresh.packet(tag(fixture(&[0x17, 0]), 0)).unwrap();
    fresh.packet(tag(fixture(&[0x17, 1]), 42)).unwrap();
    assert_eq!(feed.view().unwrap().edge().unwrap().0, 42);
    assert!(fresh.packet(tag(fixture(&[0x27, 1]), 77 + 1)).is_err());
    drop(fresh);
    assert!(feed.view().unwrap().edge().is_none());
}

fn media_tool(tool: &str, args: &[&str], bytes: Vec<u8>) -> Vec<u8> {
    let mut child = Command::new(tool)
        .args(["-v", "error"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || input.write_all(&bytes));
    let result = child.wait_with_output().unwrap();
    assert!(
        result.status.success() && result.stderr.is_empty(),
        "{tool}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    writer.join().unwrap().unwrap();
    result.stdout
}
fn synthetic_camera(num: u32, den: u32) -> Command {
    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-v",
        "error",
        "-nostdin",
        "-nostats",
        "-f",
        "lavfi",
        "-i",
        &format!("testsrc2=size=160x96:rate={num}/{den}:duration=16.2"),
    ]);
    let mode = recipe::mode("mjpeg", 160, 96, num, den);
    // Some CI distributions ship only x264. It is a fixture generator there,
    // never a production encoder candidate. Exercise the actual fallback when installed.
    let available = Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .output()
        .unwrap();
    if String::from_utf8_lossy(&available.stdout).contains("libopenh264") {
        recipe::output(&mut cmd, "libopenh264", &mode, false);
    } else {
        cmd.args([
            "-profile:v",
            "baseline",
            "-sc_threshold",
            "0",
            "-tune",
            "zerolatency",
        ]);
        recipe::output(&mut cmd, "libx264", &mode, false);
    }
    cmd
}

#[test]
fn supervised_probe_is_private_until_identity_is_reconfirmed_and_eof_fences() {
    for verified in [false, true] {
        let feed = feed();
        let before = feed.view().unwrap().generation();
        let mut pipe = Pipe::spawn(&mut synthetic_camera(30, 1), None).unwrap();
        let control = Control::default();
        let mut admitted = false;
        let result = pipe.stream(&control, &feed, "fixture", &mut admitted, || {
            assert_eq!(feed.view().unwrap().generation(), before);
            verified
        });
        assert!(result.is_err());
        assert_eq!(admitted, verified);
        assert_eq!(feed.view().unwrap().generation() != before, verified);
        if verified {
            assert_eq!(
                serde_json::to_value(control.status().unwrap()).unwrap()["state"],
                "streaming"
            );
        }
        // No explicit child cleanup has happened, yet the lease and all rows are gone.
        assert!(feed.view().unwrap().snapshot().unwrap().is_empty());
        assert!(feed.publish().is_ok());
        drop(pipe);
    }
}

/// Sleeps once the first video from the camera has been checked.
#[derive(Default)]
struct Sleeper(std::sync::atomic::AtomicU64);
impl Clock for Sleeper {
    fn now(&self) -> u64 {
        0
    }
    fn slept(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}
#[test]
fn a_camera_stream_from_before_a_sleep_ends_and_adds_nothing() {
    let clock = Arc::new(Sleeper::default());
    let feed = Arc::new(DvrFeed::new(SourceId::mint().unwrap(), clock.clone()).unwrap());
    let mut pipe = Pipe::spawn(&mut synthetic_camera(30, 1), None).unwrap();
    let control = Control::default();
    let mut admitted = false;
    let result = pipe.stream(&control, &feed, "fixture", &mut admitted, || {
        clock.0.store(60_000, Ordering::SeqCst);
        true
    });
    assert!(admitted && result.is_err());
    // The rest of the clip was still waiting in the pipe. None of it went in.
    assert_eq!(
        serde_json::to_value(control.status().unwrap()).unwrap()["state"],
        "warming"
    );
    assert!(feed.view().unwrap().snapshot().unwrap().is_empty());
}

fn generated_video() -> Vec<u8> {
    let out = synthetic_camera(30, 1).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}
#[test]
fn ffmpeg_ntsc_live_capture_seals_1001_ms_gops_with_silent_audio() {
    let out = synthetic_camera(30000, 1001).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let feed = feed();
    let mut sink = SilenceInjector::new(feed.clone(), AudioMode::SilentSynthetic).unwrap();
    let mut reader = FlvReader::video_only();
    reader.push(&out.stdout, |t| sink.packet(t)).unwrap();
    reader.finish().unwrap();
    assert!(recipe::probe(&feed).unwrap());
    let rows = feed.view().unwrap().snapshot().unwrap();
    assert_eq!(rows.len(), 16);
    for row in rows {
        assert_eq!(row.row.duration, Duration::from_millis(1001));
        assert_eq!(row.video_ms.len(), 30);
        stage::timing(&row).unwrap();
    }
}

#[test]
fn ffmpeg_camera_through_scoped_stage_decodes_and_does_not_touch_creator() {
    let state = app();
    let feed = state.pilot.as_ref().unwrap().feed.clone();
    let mut sink = SilenceInjector::new(feed.clone(), AudioMode::SilentSynthetic).unwrap();
    let mut reader = FlvReader::default();
    for bytes in generated_video().chunks(779) {
        reader.push(bytes, |t| sink.packet(t)).unwrap();
    }
    reader.finish().unwrap();
    assert!(recipe::probe(&feed).unwrap());
    let target = Target {
        station_id: "local-program".into(),
        session_id: SourceId::mint().unwrap().to_hex(),
        binding_epoch: 1,
        reader: None,
        revision: 1,
    };
    let media = Arc::new(tokio::sync::Semaphore::new(1));
    let history = || LiveHistory {
        view: feed.view().unwrap(),
        target: &target,
        media: &media,
    };
    let plan = {
        let h = history();
        let c = h.coverage(&h.axis()).unwrap();
        assert!(c.stage_admitted(15000).unwrap());
        h.stage_plan(1, &c, &mut DelaySession::new(12000), &mut None)
            .unwrap()
    };
    let (Some(avc), Some(aac)) = plan.init.header_bytes().unwrap() else {
        panic!()
    };
    assert_eq!(aac, ASC);
    let stage = plan.dto.stage.as_ref().unwrap();
    for track in [Track::Video, Track::Audio] {
        let mut bytes = stage::init(track, &avc, &aac).unwrap();
        let mut count = 0;
        for row in &stage.rows {
            let seq = row.seq;
            let batch = history()
                .try_acquire(
                    &plan,
                    ReadBudget {
                        seq,
                        max_bytes: dvr::MAX_PENDING,
                    },
                )
                .unwrap();
            batch.validate(&plan).unwrap();
            let proof = plan.proof(seq).unwrap();
            let frames = &batch.row.gop.frames;
            assert!(frames.iter().filter(|f| !f.is_video).all(|f| f.data == AU));
            count += if track == Track::Video {
                proof.video_ms.len()
            } else {
                proof.audio_ms.len()
            };
            bytes.extend(stage::fragment(track, row.n, stage.origin_ms, proof, frames).unwrap());
            history().confirm(&plan, seq).unwrap();
        }
        let info: Value = serde_json::from_slice(&media_tool(
            "ffprobe",
            &[
                "-count_frames",
                "-show_entries",
                "stream=codec_name,channels,sample_rate,nb_read_frames",
                "-of",
                "json",
                "pipe:0",
            ],
            bytes.clone(),
        ))
        .unwrap();
        let stream = &info["streams"][0];
        assert_eq!(stream["nb_read_frames"], count.to_string());
        if track == Track::Audio {
            assert_eq!(stream["codec_name"], "aac");
            assert_eq!(stream["channels"], 2);
            assert_eq!(stream["sample_rate"], "48000");
            let pcm = media_tool(
                "ffmpeg",
                &["-xerror", "-i", "pipe:0", "-f", "s16le", "pipe:1"],
                bytes,
            );
            assert_eq!(pcm.len(), count * 1024 * 4);
            assert!(pcm.iter().all(|b| *b == 0));
        } else {
            assert_eq!(stream["codec_name"], "h264");
            media_tool(
                "ffmpeg",
                &["-xerror", "-i", "pipe:0", "-f", "null", "-"],
                bytes,
            );
        }
    }
    drop(sink);
    assert!(history().confirm(&plan, plan.dto.first_seq).is_err());
    assert_eq!(state.buffer.len(), 0);
    assert_eq!(state.stats.video_frames.load(Ordering::Relaxed), 0);
    assert!(!state.is_paused.load(Ordering::Relaxed));
    assert!(!state.assignment_started.load(Ordering::Relaxed));
    assert!(state.spool.lock().unwrap().is_none());
    assert!(!state.data_dir.exists());
}

#[test]
fn capture_wire_matches_the_shared_picker_fixture() {
    let wire: Value =
        serde_json::from_str(include_str!("../../../scripts/fixtures/capture-wire.json")).unwrap();
    let requests = wire["requests"].as_array().unwrap();
    let replies = wire["replies"].as_array().unwrap();
    assert_eq!((requests.len(), replies.len()), (8, 18));
    for state in [
        "idle",
        "running",
        "passed",
        "fallback",
        "failed",
        "cancelled",
    ] {
        assert!(replies
            .iter()
            .any(|r| r["kind"] == "probe" && r["state"] == state));
    }
    for request in requests {
        let decoded: CaptureRequest = serde_json::from_value(request.clone()).unwrap();
        assert_eq!(&serde_json::to_value(decoded).unwrap(), request);
    }
    for reply in replies {
        let decoded: CaptureReply = serde_json::from_value(reply.clone()).unwrap();
        assert_eq!(&serde_json::to_value(decoded).unwrap(), reply);
    }
}

#[test]
fn strict_wire_rejects_arrays_counters_extra_fields_and_null() {
    for invalid in [
        json!(["list"]),
        json!(["stop", "2"]),
        json!({"op":"list","path":"bad"}),
        json!({"op":"status","argv":[]}),
        json!({"op":"stop","run_id":2}),
        json!({"op":"stop","run_id":"02"}),
        json!({"op":"stop","run_id":"18446744073709551616"}),
        json!({"op":"start","catalog_epoch":"1","device_id":"a","mode_id":"b","audio_mode":"silent_synthetic","source_kind":null}),
        json!({"op":"start","catalog_epoch":"1","device_id":"","mode_id":"","audio_mode":"real_paired","source_kind":"obs_backup"}),
        json!({"op":"start","catalog_epoch":"1","device_id":"a","mode_id":"b","audio_mode":"silent_synthetic","source_kind":{"direct":null}}),
        json!({"op":"start","catalog_epoch":"1","device_id":"a","mode_id":"b","audio_mode":{"silent_synthetic":null}}),
    ] {
        assert!(
            serde_json::from_value::<CaptureRequest>(invalid.clone()).is_err(),
            "{invalid}"
        );
    }
    assert!(
        serde_json::from_str::<CaptureRequest>(r#"{"op":"stop","run_id":"1","run_id":"2"}"#)
            .is_err()
    );
    let valid: CaptureRequest = serde_json::from_value(json!({"op":"start","catalog_epoch":"1","device_id":"a","mode_id":"b","audio_mode":"silent_synthetic"})).unwrap();
    assert!(matches!(
        valid,
        CaptureRequest::Start {
            source_kind: SourceKind::Direct,
            ..
        }
    ));
    assert_eq!(
        serde_json::to_value(CaptureReply::Status(Status::default())).unwrap(),
        json!({"kind":"status","state":"idle","audio_provenance":"none", "run_id":null,
            "source_kind":null,"device_name":null,"mode_label":null,"encoder":null,"detail":null})
    );
}

#[test]
fn catalog_revalidation_ambiguity_and_fractional_rate_rejection() {
    assert!(!linux::is_capture(0x80000001, 2));
    assert!(!linux::is_capture(0x00800000, 1));
    assert!(linux::is_capture(0x80000000, 1));
    assert!(recipe::mode("h264", 1280, 720, 60000, 2000).copy_eligible);
    let fractional = recipe::mode("mjpeg", 1280, 720, 2997, 100);
    assert!(!fractional.supported);
    let mut device = Device {
        dto: CaptureDeviceDto {
            device_id: "opaque".into(),
            name: "Camera".into(),
            subtitle: "No camera audio".into(),
            modes: vec![fractional.clone()],
        },
        binding: crate::capture::linux::Binding {
            sys: "/dev/video10000".into(),
            inode: 10,
            slot: "port1".into(),
            usb: None,
        },
    };
    let state = app();
    let service = CaptureService::new(
        state.pilot.as_ref().unwrap().feed.clone(),
        state.rtmp_server.clone(),
    );
    let list = service
        .dispatch(CaptureRequest::List {}, || Ok(vec![device.clone()]))
        .unwrap();
    let wire = serde_json::to_string(&list).unwrap();
    assert!(!wire.contains("/dev/video"));
    assert_eq!(serde_json::to_value(list).unwrap()["catalog_epoch"], "1");
    let start = |catalog_epoch| CaptureRequest::Start {
        catalog_epoch,
        device_id: "opaque".into(),
        mode_id: fractional.mode_id.clone(),
        source_kind: SourceKind::Direct,
        audio_mode: AudioMode::SilentSynthetic,
        deinterlace: false,
    };
    assert_eq!(
        service
            .dispatch(start(1), || Ok(vec![device.clone()]))
            .unwrap_err(),
        Reject::UnsupportedMode
    );
    device.binding.inode += 1;
    assert_eq!(
        service
            .dispatch(start(1), || Ok(vec![device.clone()]))
            .unwrap_err(),
        Reject::StaleCatalog
    );
    let duplicate = || Ok(vec![device.clone(), device.clone()]);
    let CaptureReply::Devices {
        catalog_epoch,
        devices,
        ..
    } = service
        .dispatch(CaptureRequest::List {}, duplicate)
        .unwrap()
    else {
        panic!()
    };
    assert!(devices.is_empty());
    assert_eq!(
        service
            .dispatch(start(catalog_epoch), duplicate)
            .unwrap_err(),
        Reject::DeviceUnavailable
    );
    assert_eq!(
        service
            .step(CaptureRequest::Stop { run_id: 0 })
            .unwrap_err(),
        Reject::StaleRun
    );
    service.close();
    assert_eq!(
        service.step(CaptureRequest::Status {}).unwrap_err(),
        Reject::Denied
    );
}

fn usb_camera(serial: &str) -> Device {
    Device {
        dto: CaptureDeviceDto {
            device_id: "opaque".into(),
            name: "Camera".into(),
            subtitle: String::new(),
            modes: vec![],
        },
        binding: crate::capture::linux::Binding {
            sys: "video0".into(),
            inode: 1,
            slot: "port1".into(),
            usb: Some(linux::UsbIdentity {
                vendor: "abcd".into(),
                product: "9876".into(),
                serial: serial.into(),
            }),
        },
    }
}

#[test]
fn sequential_replacement_with_the_same_factory_serial_requires_a_new_selection() {
    let first = usb_camera("0123456789");
    let mut replacement = usb_camera("0123456789");
    replacement.binding.inode = 2;
    assert!(!linux::can_reconnect(&first, std::slice::from_ref(&first)));
    assert!(linux::retry_device(&first, &[]).unwrap().is_none());
    let now = [replacement];
    assert!(!linux::can_reconnect(&now[0], &now));
    assert!(matches!(
        linux::retry_device(&first, &now),
        Err(Reject::DeviceUnavailable)
    ));
}

#[test]
fn reconnect_requires_unique_non_factory_serial_and_unchanged_identity() {
    let camera = usb_camera("cam42");
    let mut current = camera.clone();
    current.binding.sys = "video3".into();
    current.binding.inode = 2;
    assert!(linux::retry_device(&camera, &[current.clone()])
        .unwrap()
        .is_some());
    assert!(linux::retry_device(&camera, &[]).unwrap().is_none());
    let mut other = current.clone();
    other.binding.slot = "port2".into();
    other.dto.device_id = "other".into();
    other.binding.usb.as_mut().unwrap().serial = "CAM42".into();
    let duplicates = [current.clone(), other];
    assert!(!linux::can_reconnect(&camera, &duplicates));
    assert!(linux::retry_device(&camera, &duplicates).is_err());
    for serial in [
        "",
        "00",
        "c-2-9",
        "00000000",
        "111111",
        "ffffff",
        "ZZZZ",
        "0000abcd",
        "FFFF9123",
        "1234cam",
        "0123xyz",
        "0123456789",
        "0123456789abcdef",
        "1234567890",
        "9876543210",
        "34567",
        "89ABCDEF",
        "fedcba9876543210",
        "Unknown",
        "NONE",
        "n/a",
        "na",
        "default",
        "Serial",
    ] {
        let generic = usb_camera(serial);
        assert!(
            !linux::can_reconnect(&generic, std::slice::from_ref(&generic)),
            "{serial}"
        );
    }
    for field in ["vendor", "product", "serial"] {
        let mut changed = current.clone();
        let usb = changed.binding.usb.as_mut().unwrap();
        match field {
            "vendor" => usb.vendor.push('a'),
            "product" => usb.product.push('b'),
            _ => usb.serial.push('c'),
        }
        assert!(linux::retry_device(&camera, &[changed]).is_err(), "{field}");
    }
}

/// OBS, as far as the server can tell.
fn sender(port: u16) -> std::process::Child {
    Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-re"])
        .args(["-f", "lavfi", "-i", "testsrc2=s=160x96:r=30"])
        .args(["-f", "lavfi", "-i", "sine=r=48000"])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt"])
        .args(["yuv420p", "-bf", "0", "-g", "30", "-c:a", "aac", "-ac", "2"])
        .args(["-f", "flv", &format!("rtmp://127.0.0.1:{port}/live/retake")])
        .spawn()
        .unwrap()
}
fn soon(what: &str, seconds: u64, check: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while !check() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn obs_can_always_send_except_while_a_camera_runs() {
    let state = AppState::new_pilot_with(SourceId::mint, Arc::new(Instant::now())).unwrap();
    let feed = state.pilot.as_ref().unwrap().feed.clone();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let server = Arc::new(
        crate::rtmp::RtmpServer::new(
            port,
            state.buffer.clone(),
            state.stats.clone(),
            state.is_paused.clone(),
        )
        .with_dvr(feed.clone()),
    );
    let service = CaptureService::new(feed.clone(), server.clone());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let listening = server.clone();
    runtime.spawn(async move { listening.start().await });
    soon("the server listens", 5, || server.is_running());

    let seen = || match service.step(CaptureRequest::Look {}).unwrap() {
        CaptureReply::Seen { obs, .. } => obs,
        other => panic!("{other:?}"),
    };
    let video = || feed.view().unwrap().edge().is_some();
    assert_eq!(seen(), ObsVideo::None);

    // Nobody has pressed Start, and the video of OBS is already there.
    let mut obs = sender(port);
    soon("video from OBS", 10, video);
    assert_eq!(seen(), ObsVideo::Arriving);
    assert!(!service.is_active(), "OBS must not count as a camera");

    // A camera starts, so the connection ends and the feed is free for it.
    let turn = server.camera_turn();
    soon("the end of the video from OBS", 3, || !video());
    drop(feed.publish().expect("the feed is free for the camera"));
    let _ = obs.wait();

    // OBS tries again while the picture before the start still uses the camera. It waits, and then it gets in.
    let mut obs = sender(port);
    soon("OBS asks", 10, || seen() == ObsVideo::Arriving);
    assert!(!video());
    drop(turn);
    soon("video from OBS after the camera", 10, video);
    let _ = obs.kill();
    let _ = obs.wait();
    soon("the end of OBS", 3, || seen() == ObsVideo::None);

    // One asks and leaves again while the camera runs. The next one still gets in.
    let turn = server.camera_turn();
    let mut gone = sender(port);
    soon("the first one asks", 10, || seen() == ObsVideo::Arriving);
    let _ = gone.kill();
    let _ = gone.wait();
    let mut obs = sender(port);
    std::thread::sleep(Duration::from_millis(1500));
    drop(turn);
    soon("video from the second one", 10, video);
    let _ = obs.kill();
    let _ = obs.wait();
    soon("the end of the second one", 3, || seen() == ObsVideo::None);

    // Live Delay keeps the camera, so OBS is turned away after a moment.
    let turn = server.camera_turn();
    let mut obs = sender(port);
    let refused = Instant::now() + Duration::from_secs(15);
    while obs.try_wait().unwrap().is_none() {
        assert!(Instant::now() < refused, "OBS is turned away");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!video());
    drop(turn);
}

#[test]
fn wedged_child_cannot_hold_a_publisher_until_reap() {
    let feed = feed();
    let mut cmd = Command::new("sleep");
    cmd.arg("30");
    let mut pipe = Pipe::spawn(&mut cmd, None).unwrap();
    let ctl = Control::default();
    let start = Instant::now();
    let publisher = feed.publish().unwrap();
    assert!(pipe
        .pump(
            &ctl,
            move |_| {
                let _ = &publisher;
                Ok(())
            },
            || start.elapsed() < Duration::from_millis(45)
        )
        .is_err());
    // The pump no longer owns the lease, but its sleeping process has not been killed yet.
    assert!(feed.publish().is_ok());
    drop(pipe);
    assert!(start.elapsed() < Duration::from_secs(2));
}
