//! Real AVC packets and deterministic timestamps. No driver, GPU or camera required.
use super::*;
use crate::{
    capture::{flv::fixture, silence::AU, CaptureService},
    AppState,
};
use serde_json::{json, Value};
use std::{process::Command, sync::mpsc};

fn mode() -> CaptureModeDto {
    recipe::mode("h264", 160, 96, 30, 1)
}

fn packet(out: &mut Vec<u8>, dts: u32, data: &[u8]) {
    let size = data.len() as u32;
    out.push(9);
    out.extend(&size.to_be_bytes()[1..]);
    out.extend(&dts.to_be_bytes()[1..]);
    out.extend([(dts >> 24) as u8, 0, 0, 0]);
    out.extend(data);
    out.extend((11 + size).to_be_bytes());
}

fn stream(frames: u32, interval: u32, timestamp: impl Fn(u32) -> u32) -> Vec<u8> {
    let mut bytes = b"FLV\x01\x01\0\0\0\x09\0\0\0\0".to_vec();
    packet(&mut bytes, 0, fixture(&[0x17, 0]));
    let key = fixture(&[0x17, 1]);
    let inter = fixture(&[0x27, 1]);
    for i in 0..frames {
        packet(
            &mut bytes,
            timestamp(i),
            if i % interval == 0 { key } else { inter },
        );
    }
    bytes
}
fn thirty(i: u32) -> u32 {
    (i * 100 + 1) / 3
}

fn evaluate(
    mode: &CaptureModeDto,
    target_secs: u32,
    bytes: &[u8],
    fail: &[&str],
) -> ProbeStatusDto {
    let run = Run::default();
    let mut result = ProbeStatusDto {
        state: ProbePhase::Running,
        target_secs,
        ..Default::default()
    };
    evaluate_stream(mode, false, &run, &mut result, |encoder, eval, status| {
        if fail.contains(&encoder) {
            return Err(EncoderUnavailable);
        }
        for chunk in bytes.chunks(379) {
            eval.push(chunk, status)?;
            if status.elapsed_secs >= target_secs {
                return Ok(());
            }
        }
        eval.push(&[], status)
    });
    result
}
fn failed(status: ProbeStatusDto, issue: ProbeIssue) {
    assert_eq!(status.state, ProbePhase::Failed, "{status:?}");
    assert_eq!(status.verdict, Some(ProbeVerdict::Fail));
    assert!(status.issues.contains(&issue), "{status:?}");
    assert!(status.report_json.is_some());
    assert!(!status.fallback_used);
}

#[test]
fn clean_minute_reports_only_allowlisted_measurements() {
    let mut selected = mode();
    selected.label = "username@hostname /dev/video0 SERIAL-9876".into();
    let result = evaluate(&selected, 60, &stream(1802, 30, thirty), &[]);
    assert_eq!(result.state, ProbePhase::Passed);
    assert_eq!(result.verdict, Some(ProbeVerdict::Pass));
    assert_eq!(result.measured_fps_x100, Some(3000));
    assert!(result.issues.is_empty());
    let raw = result.report_json.unwrap();
    assert!(!raw.contains("/dev/") && !raw.contains("SERIAL-9876"));
    assert_eq!(
        serde_json::from_str::<Value>(&raw).unwrap(),
        json!({
            "schema":"retakeforge.compat-probe.v1", "verdict":"pass",
            "mode":{"width":160,"height":96,"pixel_format":"h264","fps_num":30,"fps_den":1},
            "target_secs":60, "elapsed_secs":60, "selected_encoder":"copy", "fallback_used":false,
            "measured_fps_x100":3000, "min_gop_ms":1000,"max_gop_ms":1000,"sealed_gops":60,
            "dropped_or_gap_events":0,"hdmi_mirror_ready":null,
            "attempts":[{"encoder":"copy","outcome":"passed","reason":null}],"issues":[]
        })
    );
}

#[test]
fn perfect_dts_in_half_second_bursts_expires_the_stage_edge() {
    let mut status = ProbeStatusDto {
        target_secs: 5,
        ..Default::default()
    };
    let start = Instant::now();
    evaluate_stream(
        &mode(),
        false,
        &Run::default(),
        &mut status,
        |_, eval, s| {
            eval.push_at(&stream(15, 30, thirty), s, start)?;
            let mut burst = Vec::new();
            for i in 15..30 {
                packet(&mut burst, thirty(i), fixture(&[0x27, 1]));
            }
            eval.push_at(&burst, s, start + Duration::from_millis(500))
        },
    );
    assert_eq!(status.issues, [FrameRateDrop]);
    assert_eq!(status.dropped_or_gap_events, 1);
    failed(status, FrameRateDrop);
}

fn padded_inter(size: u32) -> Vec<u8> {
    let mut inter = fixture(&[0x27, 1]).to_vec();
    inter.extend(size.to_be_bytes());
    inter.push(12);
    inter.resize(inter.len() + size as usize - 2, 0xff);
    inter.push(0x80);
    inter
}

#[test]
fn high_bitrate_is_rejected_before_eviction() {
    let mut bytes = stream(1, 30, thirty);
    let inter = padded_inter(108_000);
    for i in 1..=31 {
        packet(
            &mut bytes,
            thirty(i),
            if i == 30 { fixture(&[0x17, 1]) } else { &inter },
        );
    }
    let status = evaluate(&mode(), 60, &bytes, &[]);
    assert_eq!(status.sealed_gops, 1);
    assert_eq!(status.issues, [IncompatibleStream]);
    assert!(status
        .summary
        .as_deref()
        .unwrap()
        .contains("lower resolution"));
    failed(status, IncompatibleStream);
}

#[test]
fn oversized_first_gop_cannot_hide_behind_a_smaller_rolling_suffix() {
    // The first 3 MiB row would roll out before the minute ends. The remaining
    // rows fit the 56-second projection, so inspecting only that suffix misses it.
    let peak = padded_inter(108_000);
    let normal = padded_inter(78_000);
    let mut status = ProbeStatusDto {
        target_secs: 60,
        ..Default::default()
    };
    let now = Instant::now();
    evaluate_stream(
        &mode(),
        false,
        &Run::default(),
        &mut status,
        |_, eval, s| {
            let mut bytes = stream(0, 30, thirty);
            for i in 0..1802 {
                let sample = if i % 30 == 0 {
                    fixture(&[0x17, 1])
                } else if i < 30 {
                    &peak
                } else {
                    &normal
                };
                packet(&mut bytes, thirty(i), sample);
                eval.push_at(&bytes, s, now + Duration::from_millis(thirty(i).into()))?;
                bytes.clear();
            }
            Ok(())
        },
    );
    assert_eq!(status.sealed_gops, 1);
    assert_eq!(status.attempts.len(), 1);
    assert!(status.summary.as_deref().unwrap().contains("bitrate"));
    failed(status, IncompatibleStream);
}

#[test]
fn overlong_last_gop_clamps_progress_not_evidence() {
    // 59 one-second GOPs, one 900 ms GOP, then 1,100 ms ending at 61 s.
    let mut bytes = stream(1797, 30, thirty);
    for i in 1797..1832 {
        let key = i == 1797 || i == 1830;
        packet(
            &mut bytes,
            thirty(i),
            fixture(&[if key { 0x17 } else { 0x27 }, 1]),
        );
    }
    let status = evaluate(&mode(), 60, &bytes, &[]);
    assert_eq!(status.elapsed_secs, 60);
    assert_eq!(
        (status.min_gop_ms, status.max_gop_ms),
        (Some(900), Some(1100))
    );
    assert_eq!(status.issues, [GopTooLong]);
    failed(status, GopTooLong);
}

#[test]
fn ntsc_minute_passes_catalog_and_measured_timing() {
    let selected = recipe::mode("h264", 160, 96, 30000, 1001);
    assert!(selected.supported && selected.copy_eligible);
    let status = evaluate(
        &selected,
        60,
        &stream(1802, 30, |i| (i * 1001 + 15) / 30),
        &[],
    );
    assert_eq!(status.max_gop_ms, Some(1001));
    assert_eq!(status.measured_fps_x100, Some(2997));
    assert_eq!(status.sealed_gops, 60);
    assert_eq!(status.verdict, Some(ProbeVerdict::Pass));
    assert!(status.issues.is_empty());
    let over = evaluate(
        &selected,
        5,
        &stream(152, 30, |i| (i * 1002 + 15) / 30),
        &[],
    );
    failed(over, GopTooLong);
}

#[test]
fn exposure_drop_mid_window_is_not_masked_by_an_encoder_retry() {
    let bytes = stream(152, 30, |i| {
        if i < 60 {
            thirty(i)
        } else {
            2000 + (i - 60) * 51
        }
    });
    let status = evaluate(&mode(), 5, &bytes, &[]);
    assert_eq!(status.attempts.len(), 1);
    assert_eq!(status.dropped_or_gap_events, 30);
    assert!(status.measured_fps_x100.unwrap() < 2900);
    failed(status, FrameRateDrop);
    let cmd = recipe::probe_command(&mode(), 9, "libopenh264", false);
    assert!(cmd.get_args().any(|a| a == "passthrough"));
    assert!(!cmd.get_args().any(|a| a == "cfr"));
}

/// A camera whose pictures this computer encodes. Every encoder but the last is missing.
fn encoded(target_secs: u32, bytes: &[u8]) -> ProbeStatusDto {
    let mode = recipe::mode("mjpeg", 160, 96, 30, 1);
    let missing = ["h264_vaapi", "h264_qsv", "h264_nvenc", "libopenh264"];
    evaluate(&mode, target_secs, bytes, &missing)
}

#[test]
fn pictures_that_arrive_a_little_early_or_late_pass_the_whole_minute() {
    // Up to 15 ms late in no order that repeats with the keyframes, as from a busy computer.
    let late = |most: u32| move |i: u32| thirty(i) + (i * 7919 % 104_729) % (most + 1);
    for most in [1, 2, 8, 15] {
        let status = encoded(60, &stream(1804, 30, late(most)));
        assert_eq!(status.verdict, Some(ProbeVerdict::Fallback), "{status:?}");
        assert_eq!((status.sealed_gops, status.dropped_or_gap_events), (60, 0));
        assert!((2990..=3010).contains(&status.measured_fps_x100.unwrap()));
    }
    // The camera's own stream reaches the player as it is, so it has to be even.
    failed(
        evaluate(&mode(), 60, &stream(1804, 30, late(8)), &[]),
        FrameRateDrop,
    );
}

#[test]
fn a_dropped_picture_or_a_slow_camera_still_fails_when_this_computer_encodes() {
    let dropped = |i: u32| thirty(if i < 70 { i } else { i + 1 });
    let status = encoded(5, &stream(152, 30, dropped));
    assert_eq!(status.dropped_or_gap_events, 1);
    failed(status, FrameRateDrop);
    // 20, 24, 28 and 15 pictures a second, all with even steps, and 40 for one that is too fast.
    for step in [50, 42, 36, 67, 25] {
        failed(encoded(5, &stream(302, 30, |i| i * step)), FrameRateDrop);
    }
    failed(encoded(5, &stream(152, 15, thirty)), GopTooShort);
    failed(encoded(5, &stream(152, 31, thirty)), GopTooLong);
}

#[test]
fn legal_frame_deltas_alone_do_not_prove_29_fps() {
    let status = evaluate(&mode(), 5, &stream(152, 28, |i| i * 35), &[]);
    assert_eq!(status.measured_fps_x100, Some(2857));
    failed(status, FrameRateDrop);
}

#[test]
fn half_second_gops_exceed_stage_row_budget() {
    let status = evaluate(&mode(), 5, &stream(152, 15, thirty), &[]);
    assert_eq!(status.min_gop_ms, Some(500));
    failed(status, GopTooShort);
}

#[test]
fn video_only_gets_six_byte_silent_audio_without_cumulative_rounding() {
    let mut status = ProbeStatusDto {
        target_secs: 8,
        ..Default::default()
    };
    let video_only = stream(242, 30, thirty);
    assert_eq!(
        evaluate(&mode(), 8, &video_only, &[]).state,
        ProbePhase::Passed
    );
    let mut eval = ProbeEvaluator::new(true).unwrap();
    eval.push(&video_only, &mut status).unwrap();
    assert_eq!(status.sealed_gops, 8);
    let view = eval.feed.view().unwrap();
    let mut k = 0u64;
    for row in view.snapshot().unwrap() {
        let item = view.observe(&row, view.init().unwrap()).unwrap();
        let fragment = stage::fragment(stage::Track::Audio, 1, 0, &row, &item.gop.frames).unwrap();
        assert!(fragment.windows(4).any(|b| b == b"mdat"));
        for frame in item.gop.frames.iter().filter(|f| !f.is_video) {
            assert_eq!(frame.data, AU);
            assert_eq!(frame.data[2..].len(), 6);
            assert_eq!(u64::from(frame.timestamp_ms), (64 * k + 1) / 3);
            k += 1;
        }
        assert_eq!(row.next_audio_ms, (64 * k + 1) / 3);
    }
    assert_eq!(k, 375);
}

#[test]
fn unplug_on_tag_boundary_or_inside_a_tag_cannot_pass() {
    let mut bytes = stream(78, 30, thirty);
    for _ in 0..2 {
        let status = evaluate(&mode(), 5, &bytes, &[]);
        assert_eq!(status.sealed_gops, 2);
        assert_eq!(status.dropped_or_gap_events, 1);
        failed(status, StreamInterrupted);
        bytes.truncate(bytes.len() - 9);
    }
}

#[test]
fn extreme_gaps_before_seal_preserve_the_timing_diagnosis() {
    let mut bytes = stream(42, 30, thirty);
    packet(&mut bytes, 5000, fixture(&[0x27, 1]));
    let status = evaluate(&mode(), 5, &bytes, &[]);
    assert_eq!(status.sealed_gops, 1);
    assert_eq!(status.attempts.len(), 1);
    assert_eq!(status.dropped_or_gap_events, 1);
    failed(status, FrameRateDrop);
    failed(
        evaluate(&mode(), 5, &stream(80, 75, thirty), &[]),
        GopTooLong,
    );
}

#[test]
fn nonzero_composition_time_and_missing_parameter_sets_are_incompatible() {
    let mut bytes = stream(37, 30, thirty);
    let mut inter = fixture(&[0x27, 1]).to_vec();
    inter[4] = 33;
    packet(&mut bytes, thirty(37), &inter);
    let status = evaluate(&mode(), 5, &bytes, &[]);
    assert_eq!(status.attempts.len(), 1);
    failed(status, IncompatibleStream);
    bytes.truncate(13);
    packet(&mut bytes, 0, fixture(&[0x17, 1]));
    failed(evaluate(&mode(), 5, &bytes, &[]), IncompatibleStream);
}

#[test]
fn copy_first_gop_rejected_by_stage_can_try_the_next_candidate() {
    let mut bad = stream(1, 30, thirty);
    // Non-IDR B slice (first_mb=0, slice_type=1) passes DVR framing, but
    // Stage rejects its ordering even with a zero composition offset.
    packet(
        &mut bad,
        thirty(1),
        &[0x27, 1, 0, 0, 0, 0, 0, 0, 2, 0x41, 0xa0],
    );
    for i in 2..32 {
        packet(
            &mut bad,
            thirty(i),
            fixture(&[if i == 30 { 0x17 } else { 0x27 }, 1]),
        );
    }
    let mut status = ProbeStatusDto {
        target_secs: 5,
        ..Default::default()
    };
    evaluate_stream(
        &mode(),
        false,
        &Run::default(),
        &mut status,
        |encoder, eval, s| {
            if encoder == "copy" {
                let result = eval.push(&bad, s);
                assert_eq!(result, Err(IncompatibleStream));
                assert_eq!((s.sealed_gops, eval.admitted_gops), (1, 0));
                return result;
            }
            eval.push(&stream(152, 30, thirty), s)
        },
    );
    assert_eq!(status.attempts.len(), 2);
    assert_eq!(status.attempts[0].outcome, AttemptOutcome::Failed);
    assert_eq!(
        status.selected_encoder.as_deref(),
        recipe::candidates(&mode(), false).nth(1)
    );
    assert_eq!(status.sealed_gops, 5);
    assert_eq!(status.verdict, Some(ProbeVerdict::Pass));
    assert!(status.issues.is_empty());
}

#[test]
fn startup_generation_rotation_is_not_encoder_exhaustion() {
    let mut status = ProbeStatusDto {
        target_secs: 5,
        ..Default::default()
    };
    evaluate_stream(
        &mode(),
        false,
        &Run::default(),
        &mut status,
        |_, eval, s| {
            assert_eq!(eval.pipe_result(None, true), Err(EncoderUnavailable));
            eval.push(&stream(2, 30, thirty), s)?;
            eval.feed.reset().unwrap();
            let mut next = Vec::new();
            packet(&mut next, thirty(2), fixture(&[0x27, 1]));
            let outcome = eval.push(&next, s);
            assert_eq!(outcome, Err(StreamInterrupted));
            eval.pipe_result(Some(outcome), false)
        },
    );
    assert_eq!(status.sealed_gops, 0);
    assert_eq!(status.attempts.len(), 1);
    assert_eq!(status.dropped_or_gap_events, 1);
    assert_eq!(status.issues, [StreamInterrupted]);
    failed(status, StreamInterrupted);
}

#[test]
fn partial_hardware_output_falls_back_but_running_software_faults_are_terminal() {
    let mode = recipe::mode("mjpeg", 160, 96, 30, 1);
    for (frames, interval, expected) in [
        (152, 30, None),
        (75, 30, Some(StreamInterrupted)),
        (152, 33, Some(GopTooLong)),
    ] {
        let bytes = stream(frames, interval, thirty);
        let mut status = ProbeStatusDto {
            target_secs: 5,
            ..Default::default()
        };
        evaluate_stream(
            &mode,
            false,
            &Run::default(),
            &mut status,
            |encoder, eval, s| {
                let len = match encoder {
                    "h264_vaapi" => 13,
                    "h264_qsv" => 19,
                    "h264_nvenc" => stream(4, interval, thirty).len(),
                    _ => bytes.len(),
                };
                eval.push(&bytes[..len], s)?;
                if s.elapsed_secs < s.target_secs {
                    eval.push(&[], s)?;
                }
                Ok(())
            },
        );
        assert_eq!(status.attempts.len(), 4);
        if let Some(issue) = expected {
            assert_eq!(status.issues, [issue]);
            failed(status, issue);
        } else {
            assert_eq!(status.state, ProbePhase::Fallback);
            assert_eq!(status.selected_encoder.as_deref(), Some("libopenh264"));
            assert!(status.fallback_used && status.issues.is_empty());
        }
    }
}

#[test]
fn portable_hardware_startup_failures_require_measured_x264_fallback() {
    let mode = recipe::mode("mjpeg", 160, 96, 30000, 1001);
    for candidates in [
        recipe::windows_candidates(&mode, false).collect::<Vec<_>>(),
        recipe::macos_candidates(&mode).collect(),
    ] {
        let mut status = ProbeStatusDto {
            target_secs: 5,
            ..Default::default()
        };
        evaluate_candidates(
            &mode,
            &Run::default(),
            &mut status,
            candidates.iter().copied(),
            |encoder, eval, s| {
                if encoder != "libx264" {
                    return eval.push(&[], s);
                }
                eval.push(&stream(152, 30, |i| (i * 1001 + 15) / 30), s)
            },
        );
        assert!(status
            .attempts
            .iter()
            .map(|a| a.encoder.as_ref())
            .eq(candidates));
        assert_eq!(status.selected_encoder.as_deref(), Some("libx264"));
        assert_eq!(status.verdict, Some(ProbeVerdict::Fallback));
        assert_eq!(status.measured_fps_x100, Some(2997));
        assert!(status.fallback_used && status.issues.is_empty());
    }
}

#[test]
fn software_fallback_and_exhaustion_keep_actual_candidate_order() {
    let mode = recipe::mode("mjpeg", 160, 96, 30, 1);
    let mut unavailable = vec!["h264_vaapi", "h264_qsv", "h264_nvenc"];
    let bytes = stream(152, 30, thirty);
    let status = evaluate(&mode, 5, &bytes, &unavailable);
    assert_eq!(status.state, ProbePhase::Fallback);
    assert_eq!(status.verdict, Some(ProbeVerdict::Fallback));
    assert!(status.fallback_used && status.issues.is_empty());
    assert_eq!(status.selected_encoder.as_deref(), Some("libopenh264"));
    assert_eq!(status.attempts.len(), 4);
    for (attempt, expected) in status.attempts.iter().zip(recipe::candidates(&mode, false)) {
        assert_eq!(attempt.encoder, expected);
        if expected == "libopenh264" {
            assert_eq!(attempt.outcome, AttemptOutcome::Passed);
            assert!(attempt.reason.is_none());
        } else {
            assert_eq!(attempt.outcome, AttemptOutcome::Failed);
            assert!(attempt.reason.is_some());
        }
    }
    // The FFmpeg of Debian and Ubuntu has no libopenh264.
    unavailable.push("libopenh264");
    let status = evaluate(&mode, 5, &bytes, &unavailable);
    assert_eq!(status.selected_encoder.as_deref(), Some("libx264"));
    unavailable.push("libx264");
    failed(evaluate(&mode, 5, &bytes, &unavailable), EncoderUnavailable);
}

fn service() -> CaptureService {
    let state = AppState::new_pilot_with(SourceId::mint, Arc::new(Instant::now())).unwrap();
    CaptureService::new(
        state.pilot.as_ref().unwrap().feed.clone(),
        state.rtmp_server.clone(),
    )
}
fn device() -> Device {
    Device {
        dto: CaptureDeviceDto {
            device_id: "opaque".into(),
            name: "Private SERIAL-9876".into(),
            subtitle: String::new(),
            modes: vec![mode()],
        },
        binding: crate::capture::linux::Binding {
            sys: "/dev/not-a-camera".into(),
            inode: 1,
            slot: "private".into(),
            usb: None,
        },
    }
}
fn start(duration_secs: u32) -> CaptureRequest {
    CaptureRequest::ProbeStart {
        catalog_epoch: 1,
        device_id: "opaque".into(),
        mode_id: mode().mode_id,
        duration_secs,
        deinterlace: false,
    }
}

#[test]
fn idle_wire_has_explicit_nulls_and_requests_are_object_only() {
    let reply = service().step(CaptureRequest::ProbeStatus {}).unwrap();
    assert_eq!(
        serde_json::to_value(reply).unwrap(),
        json!({
            "kind":"probe", "state":"idle", "probe_id":null, "device_name":null,"mode_label":null,
            "target_secs":0,"elapsed_secs":0,"verdict":null,"selected_encoder":null,"fallback_used":false,
            "measured_fps_x100":null,"min_gop_ms":null,"max_gop_ms":null,"sealed_gops":0,
            "dropped_or_gap_events":0,"hdmi_mirror_ready":null,"attempts":[],"issues":[],"summary":null,"report_json":null
        })
    );
    for bad in [
        json!(["probe_status"]),
        json!({"op":"probe_status","path":"bad"}),
        json!({"op":"probe_cancel","probe_id":1}),
        json!({"op":"probe_cancel","probe_id":"01"}),
        json!({"op":"probe_start","catalog_epoch":1,"device_id":"a","mode_id":"b","duration_secs":60}),
    ] {
        assert!(serde_json::from_value::<CaptureRequest>(bad).is_err());
    }
    for req in [
        start(60),
        CaptureRequest::ProbeStatus {},
        CaptureRequest::ProbeCancel { probe_id: u64::MAX },
    ] {
        let wire = serde_json::to_value(req).unwrap();
        let parsed: CaptureRequest = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), wire);
    }
}

#[test]
fn probe_validates_catalog_and_duration_and_does_not_expose_identity_on_failure() {
    let service = service();
    let list = || Ok(vec![device()]);
    assert_eq!(
        service.dispatch(start(5), list).unwrap_err(),
        Reject::StaleCatalog
    );
    for duration in [0, 4, 61] {
        assert_eq!(
            service.dispatch(start(duration), list).unwrap_err(),
            Reject::UnsupportedMode
        );
    }
    let CaptureReply::Probe(running) = service
        .dispatch_with_mirror(start(5), |_| list(), Some(false))
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(running.state, ProbePhase::Running);
    assert_eq!(running.hdmi_mirror_ready, Some(false));
    assert!(running.report_json.is_none());
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let CaptureReply::Probe(status) = service.step(CaptureRequest::ProbeStatus {}).unwrap()
        else {
            panic!()
        };
        if status.state != ProbePhase::Running {
            assert_eq!(status.state, ProbePhase::Failed);
            assert_eq!(status.hdmi_mirror_ready, Some(false));
            let report = status.report_json.unwrap();
            assert!(!report.contains("/dev/") && !report.contains("SERIAL-9876"));
            break;
        }
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    for devices in [vec![device(), device()], vec![]] {
        let s = self::service();
        let list = || Ok(devices.clone());
        s.dispatch(CaptureRequest::List {}, list).unwrap();
        assert_eq!(
            s.dispatch(start(60), list).unwrap_err(),
            Reject::DeviceUnavailable
        );
    }
    let mut camera = device();
    camera.dto.modes[0].supported = false;
    let s = self::service();
    let list = || Ok(vec![camera.clone()]);
    s.dispatch(CaptureRequest::List {}, list).unwrap();
    assert_eq!(
        s.dispatch(start(60), list).unwrap_err(),
        Reject::UnsupportedMode
    );
}

#[test]
fn mirror_drop_during_probe_survives_worker_updates_and_refreshes_the_report() {
    let service = service();
    let (release, wait) = mpsc::channel();
    service
        .session
        .lock()
        .unwrap()
        .probe
        .start(
            device(),
            mode(),
            5,
            Some(true),
            move |_, mode, run, status| {
                wait.recv_timeout(Duration::from_secs(3)).unwrap();
                evaluate_stream(mode, false, run, status, |_, eval, s| {
                    eval.push(&stream(152, 30, thirty), s)
                });
            },
        )
        .unwrap();
    let poll = |mirror| {
        let CaptureReply::Probe(s) = service
            .step_with_mirror(CaptureRequest::ProbeStatus {}, mirror)
            .unwrap()
        else {
            panic!()
        };
        s
    };
    let running = poll(Some(false));
    assert_eq!(running.state, ProbePhase::Running);
    assert_eq!(running.hdmi_mirror_ready, Some(false));
    assert_eq!(running.issues, [HdmiNotMirrored]);
    assert!(running.report_json.is_none());
    release.send(()).unwrap();
    let worker = service.session.lock().unwrap().probe.worker.take().unwrap();
    worker.join().unwrap();
    for mirror in [None, Some(false), Some(true), Some(false)] {
        let status = poll(mirror);
        let ready = mirror.unwrap_or(false);
        assert_eq!(status.state, ProbePhase::Passed);
        assert_eq!(status.hdmi_mirror_ready, Some(ready));
        let report: Value = serde_json::from_str(status.report_json.as_deref().unwrap()).unwrap();
        assert_eq!(report["hdmi_mirror_ready"], ready);
        assert_eq!(report["issues"], json!(status.issues));
        assert_eq!(
            report["issues"],
            if ready {
                json!([])
            } else {
                json!(["hdmi_not_mirrored"])
            }
        );
    }
}

#[test]
fn slow_cancel_keeps_ownership_without_blocking_status_or_close() {
    let service = Arc::new(service());
    let (ready, cancelling) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    service
        .session
        .lock()
        .unwrap()
        .probe
        .start(device(), mode(), 60, Some(true), move |_, _, run, _| {
            while !run.control.stopped() {
                thread::yield_now();
            }
            ready.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(3)).unwrap();
        })
        .unwrap();
    let s = service.clone();
    let cancel = thread::spawn(move || s.step(CaptureRequest::ProbeCancel { probe_id: 1 }));
    cancelling.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(
        service
            .dispatch(start(5), || panic!("enumerated during reap"))
            .unwrap_err(),
        Reject::Busy
    );
    let CaptureReply::Probe(status) = service.step(CaptureRequest::ProbeStatus {}).unwrap() else {
        panic!()
    };
    assert_eq!(status.hdmi_mirror_ready, Some(true));
    assert!(matches!(
        service.step(CaptureRequest::Status {}),
        Ok(CaptureReply::Status(_))
    ));
    service.close();
    release.send(()).unwrap();
    assert!(cancel.join().unwrap().is_ok());
}

#[test]
fn a_test_waits_for_a_running_camera_and_a_stale_stop_cannot_end_its_successor() {
    let s = service();
    let control = Arc::new(Control::new(Status::default()));
    let run = control.clone();
    {
        let mut session = s.session.lock().unwrap();
        session.serial = 2;
        session.control = control;
        session.worker = Some(thread::spawn(move || {
            while !run.stopped() {
                thread::sleep(Duration::from_millis(5));
            }
        }));
    }
    assert!(s.is_active());
    assert_eq!(
        s.dispatch(start(5), || panic!("busy camera enumerated"))
            .unwrap_err(),
        Reject::Busy
    );
    assert_eq!(
        s.step(CaptureRequest::Stop { run_id: 1 }).unwrap_err(),
        Reject::StaleRun
    );
    assert!(s.is_active());
    let CaptureReply::Status(status) = s.step(CaptureRequest::Stop { run_id: 2 }).unwrap() else {
        panic!()
    };
    assert_eq!(status.state, Phase::Stopped);
    assert!(!s.is_active());
}

#[test]
fn a_driver_that_hangs_while_listing_does_not_hold_up_the_look() {
    let s = service();
    let hanging = s.catalog.lock().unwrap();
    assert_eq!(s.step(CaptureRequest::List {}).unwrap_err(), Reject::Busy);
    assert!(matches!(
        s.step(CaptureRequest::Look {}),
        Ok(CaptureReply::Seen {
            obs: ObsVideo::None,
            ..
        })
    ));
    drop(hanging);
}

#[test]
fn exclusive_probe_cancels_and_reaps_even_with_status_contention_and_close() {
    let s = Arc::new(service());
    let generation = s.feed.view().unwrap().generation();
    for id in 1..=2 {
        let (ready, started) = mpsc::channel();
        s.session
            .lock()
            .unwrap()
            .probe
            .start(device(), mode(), 60, None, move |_, _, run, _| {
                let mut pipe = Pipe::spawn(Command::new("sleep").arg("30"), None).unwrap();
                ready.send(()).unwrap();
                let _ = pipe.pump(&run.control, |_| Ok(()), || true);
            })
            .unwrap();
        started.recv_timeout(Duration::from_secs(2)).unwrap();
        let capture = CaptureRequest::Start {
            catalog_epoch: 1,
            device_id: "opaque".into(),
            mode_id: mode().mode_id,
            audio_mode: AudioMode::SilentSynthetic,
            source_kind: SourceKind::Direct,
            deinterlace: false,
        };
        for req in [capture, start(5)] {
            assert_eq!(
                s.dispatch(req, || panic!("busy camera enumerated"))
                    .unwrap_err(),
                Reject::Busy
            );
        }
        assert_eq!(
            s.step(CaptureRequest::ProbeCancel { probe_id: id - 1 })
                .unwrap_err(),
            Reject::StaleRun
        );
        if id == 1 {
            let mut locked = s.session.lock().unwrap();
            let service = s.clone();
            let cancel =
                thread::spawn(move || service.step(CaptureRequest::ProbeCancel { probe_id: id }));
            assert!(matches!(
                locked.probe.status(None),
                Ok(CaptureReply::Probe(_))
            ));
            drop(locked);
            let CaptureReply::Probe(cancelled) = cancel.join().unwrap().unwrap() else {
                panic!()
            };
            assert_eq!(cancelled.state, ProbePhase::Cancelled);
            assert!(cancelled.report_json.is_none() && cancelled.verdict.is_none());
            assert_eq!(
                s.step(CaptureRequest::ProbeCancel { probe_id: id })
                    .unwrap_err(),
                Reject::StaleRun
            );
        } else {
            s.close();
            let deadline = Instant::now() + Duration::from_secs(2);
            let run = s.session.lock().unwrap().probe.run.clone();
            while run.latest.lock().unwrap().state == ProbePhase::Running {
                assert!(Instant::now() < deadline);
                thread::yield_now();
            }
        }
        let session = s.session.lock().unwrap();
        assert!(session.probe.worker.is_none());
        assert_eq!(
            session.probe.run.latest.lock().unwrap().state,
            ProbePhase::Cancelled
        );
        assert_eq!(s.feed.view().unwrap().generation(), generation);
    }
}
