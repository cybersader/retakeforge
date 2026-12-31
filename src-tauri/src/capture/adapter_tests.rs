//! Recorded-shape fixtures, no platform camera or FFmpeg binary required.
use super::{
    ipc::Reject,
    macos::{build_avfoundation_ffmpeg_args, parse_avfoundation_devices},
    portable::{Binding, Pipe},
    recipe,
    windows::{build_dshow_ffmpeg_args, parse_dshow_devices, parse_dshow_options},
    Catalog,
};
use std::process::Command;

const DSHOW: &str = r#"[dshow @ 001] "Cam Link 4K" (video)
[dshow @ 001]   Alternative name "@device_pnp_\\?\usb#vid_1234#SERIAL-1#{guid}\global"
[dshow @ 001] "Cam Link 4K" (video)
[dshow @ 001]   Alternative name "@device_pnp_\\?\usb#vid_1234#SERIAL-2#{guid}\global"
[dshow @ 001] "Insta360 Link 2" (video)
[dshow @ 001] "Microphone (Cam Link 4K)" (audio)
[dshow @ 001]   Alternative name "@device_cm_private"
[in#0 @ 002] Error opening input: Immediate exit requested"#;

const AV: &str = "[AVFoundation indev @ 0x123] AVFoundation video devices:
[AVFoundation indev @ 0x123] [0] FaceTime HD Camera
[AVFoundation indev @ 0x123] [10] Cam Link 4K
[AVFoundation indev @ 0x123] [11] Capture screen 0
[AVFoundation indev @ 0x123] AVFoundation audio devices:
[AVFoundation indev @ 0x123] [0] Microphone
[AVFoundation indev @ 0x123] [10] HDMI Audio";

#[test]
fn dshow_distinguishes_uvc_alternates_without_exposing_native_selectors() {
    let list = parse_dshow_devices(DSHOW);
    assert_eq!(list.len(), 3);
    assert_ne!(list[0].dto.device_id, list[1].dto.device_id);
    assert!(list.iter().any(|c| c.dto.name == "Insta360 Link 2"));
    assert!(list.iter().any(|c| c.dto.name == "Cam Link 4K (2)"));
    assert!(list == parse_dshow_devices(&DSHOW.replace("001", "999")));
    // FFmpeg 9+ logs DirectShow device and option lines under `[in#0 @ ...]`.
    assert!(list == parse_dshow_devices(&DSHOW.replace("[dshow @ ", "[in#0 @ ")));
    assert!(list == parse_dshow_devices(&DSHOW.replace("[dshow @ ", "[in#0/dshow @ ")));
    let in0_opts = parse_dshow_options(
        "[in#0 @ 123]   vcodec=mjpeg min s=1920x1080 fps=30 max s=1920x1080 fps=30\n\
         [in#0 @ 123]   pixel_format=yuyv422 min s=1280x720 fps=30 max s=1280x720 fps=30(left)\n\
         [in#0 @ 123]   pixel_format=nv12 min s=1280x720 fps=29.97 max s=1280x720 fps=29.97(center)\n\
         [in#0 @ 123] Error opening input: I/O error",
    );
    assert_eq!(in0_opts.len(), 3);
    assert!(in0_opts.iter().all(|m| m.supported));
    assert!(in0_opts
        .iter()
        .any(|m| m.mode_id == "yuyv422-1280x720-30-1"));
    assert!(in0_opts
        .iter()
        .any(|m| m.mode_id == "nv12-1280x720-30000-1001"));
    let multi_pin = parse_dshow_devices(
        "[in#0 @ 123] \"HDMI Capture\" (video, audio)\n\
         [in#0 @ 123]   Alternative name \"@device_pnp_hdmi_1\"\n\
         [in#0 @ 123] \"Webcam Combo\" (audio, video)\n\
         [in#0 @ 123]   Alternative name \"@device_pnp_cam_2\"\n\
         [in#0 @ 123] \"Blocked Camera\" (none)\n\
         [in#0 @ 123]   Alternative name \"@device_pnp_cam_3\"",
    );
    assert_eq!(multi_pin.len(), 2);
    assert!(multi_pin.iter().any(|c| c.dto.name == "HDMI Capture"));
    assert!(multi_pin.iter().any(|c| c.dto.name == "Webcam Combo"));
    for camera in list {
        assert_eq!(camera.dto.device_id.len(), 64);
        assert!(camera.dto.device_id.bytes().all(|b| b.is_ascii_hexdigit()));
        let json = serde_json::to_string(&camera.dto).unwrap();
        for private in ["@device", "SERIAL", "usb#", "Microphone", "input:"] {
            assert!(!json.contains(private));
        }
    }
}

#[test]
fn dshow_legacy_sections_and_ambiguous_selectors_fail_closed() {
    let list = parse_dshow_devices(
        r#"[dshow @ 123] DirectShow video devices (some may be both video and audio devices)
[dshow @ 123]  "USB Video"
[dshow @ 123]  "USB Video"
[dshow @ 123]  "Unique Webcam"
[dshow @ 123] DirectShow audio devices
[dshow @ 123]  "USB Audio""#,
    );
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].dto.name, "Unique Webcam");
    assert_eq!(
        parse_dshow_devices(&DSHOW.replace("SERIAL-2", "SERIAL-1")).len(),
        1
    );
    assert!(parse_dshow_devices(
        "[dshow @ 123] \"-nostdin\" (video)\n[dshow @ 123] \"C:\\Users\\name\" (video)"
    )
    .is_empty());
}

#[test]
fn dshow_options_pair_size_rate_and_format_and_normalize_ntsc() {
    let modes = parse_dshow_options(
        "[dshow @ 123]   vcodec=mjpeg min s=1920x1080 fps=5 max s=1920x1080 fps=60.000
[dshow @ 123]   vcodec=mjpeg min s=1920x1080 fps=30 max s=1920x1080 fps=30
[dshow @ 123]   pixel_format=yuyv422 min s=640x480 fps=30 max s=640x480 fps=30 (tv, bt709)
[dshow @ 123]   pixel_format=nv12 min s=1280x720 fps=29.97 max s=1280x720 fps=29.97
[dshow @ 123]   vcodec=h264 min s=1280x720 fps=30000/1001 max s=1280x720 fps=30000/1001
[dshow @ 123]   vcodec=h264 min s=640x480 fps=30 max s=640x480 fps=30
[dshow @ 123]   vcodec=mjpeg min s=3840x2160 fps=30 max s=3840x2160 fps=30
[dshow @ 123]   vcodec=unknown min s=100x100 fps=30 max s=100x100 fps=30
[dshow @ 123]   vcodec=mjpeg min s=0x720 fps=30 max s=1280x720 fps=30
[dshow @ 123]   vcodec=h264 min s=1280x720 fps=30/0 max s=1280x720 fps=30",
    );
    assert_eq!(modes.len(), 6);
    assert_eq!(modes.iter().filter(|m| m.supported).count(), 5);
    assert!(modes
        .iter()
        .all(|m| m.copy_eligible == (m.pixel_format == "h264" && m.supported)));
    assert!(modes
        .iter()
        .any(|m| m.mode_id == "mjpeg-1920x1080-30-1" && m.supported));
    assert!(modes
        .iter()
        .any(|m| m.mode_id == "nv12-1280x720-30000-1001" && m.supported));
    assert!(modes
        .iter()
        .any(|m| m.mode_id == "h264-1280x720-30000-1001" && m.copy_eligible));
}

#[test]
fn avfoundation_keeps_video_indices_only_and_rejects_ambiguous_devices() {
    let list = parse_avfoundation_devices(AV);
    assert_eq!(list.len(), 2);
    assert!(matches!(list[0].binding, Binding::AvFoundation(0)));
    assert!(matches!(list[1].binding, Binding::AvFoundation(10)));
    assert_eq!(list[1].dto.name, "Cam Link 4K");
    assert_eq!(list[1].dto.modes.len(), 4);
    assert_eq!(
        list[1]
            .dto
            .modes
            .iter()
            .filter(|m| m.supported && m.label.contains("29.97 fps"))
            .count(),
        2
    );
    assert!(list[1]
        .dto
        .modes
        .iter()
        .all(|m| m.label.ends_with("(test it first)") && !m.copy_eligible));
    assert!(parse_avfoundation_devices(&AV.replace("[10]", "[0]")).is_empty());
    assert!(
        parse_avfoundation_devices(&AV.replace("Cam Link 4K", "FaceTime HD Camera")).is_empty()
    );
    assert!(parse_avfoundation_devices(&AV.replace("video devices:", "unknown:")).is_empty());
    assert_eq!(
        parse_avfoundation_devices(&AV.replace("[10]", "[-1]")).len(),
        1
    );
}

#[test]
fn changes_to_native_binding_or_capabilities_invalidate_the_listed_epoch() {
    let mut catalog = Catalog::default();
    let devices = parse_avfoundation_devices(AV);
    assert_eq!(catalog.refresh(devices.clone(), None), Ok(1));
    assert_eq!(catalog.refresh(devices, Some(1)), Ok(1));
    let moved = parse_avfoundation_devices(&AV.replace("[10]", "[3]"));
    assert_eq!(
        catalog.refresh(moved.clone(), Some(2)),
        Err(Reject::StaleCatalog)
    );
    assert_eq!(catalog.refresh(moved, Some(1)), Err(Reject::StaleCatalog));
    let mut windows = parse_dshow_devices(DSHOW);
    let epoch = catalog.refresh(windows.clone(), None).unwrap();
    windows[0]
        .dto
        .modes
        .push(recipe::mode("mjpeg", 1280, 720, 30, 1));
    assert_eq!(
        catalog.refresh(windows, Some(epoch)),
        Err(Reject::StaleCatalog)
    );
    assert_eq!(
        catalog.refresh(
            parse_dshow_devices(&DSHOW.replace("SERIAL-1", "NEW")),
            Some(epoch)
        ),
        Err(Reject::StaleCatalog)
    );
}

fn args(cmd: Command) -> Vec<String> {
    let program = std::path::Path::new(cmd.get_program());
    assert!(
        program == std::ffi::OsStr::new("ffmpeg")
            || program
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("ffmpeg.exe")),
        "unexpected ffmpeg program: {:?}",
        cmd.get_program()
    );
    cmd.get_args()
        .map(|a| a.to_str().unwrap().to_owned())
        .collect()
}

#[test]
fn both_adapters_share_video_only_closed_gops_and_probe_without_frame_filling() {
    for probe in [true, false] {
        let mode = recipe::mode("mjpeg", 1280, 720, 30, 1);
        let windows =
            args(build_dshow_ffmpeg_args("Cam Link 4K", &mode, "libx264", probe, false).unwrap());
        let mode = recipe::mode("auto", 1280, 720, 30, 1);
        let mac = args(build_avfoundation_ffmpeg_args(10, &mode, "libx264", probe).unwrap());
        for (argv, format, input) in [
            (&windows, "dshow", "video=Cam Link 4K"),
            (&mac, "avfoundation", "10:none"),
        ] {
            for pair in [
                ["-f", format],
                ["-i", input],
                ["-video_size", "1280x720"],
                ["-framerate", "30/1"],
                ["-map", "0:v:0"],
                ["-c:v", "libx264"],
                ["-profile:v", "baseline"],
                ["-flags", "+cgop"],
                ["-g", "30"],
                ["-keyint_min", "30"],
                ["-sc_threshold", "0"],
                ["-bf", "0"],
                ["-f", "flv"],
                ["-fps_mode", if probe { "passthrough" } else { "cfr" }],
            ] {
                assert!(argv.windows(2).any(|args| args == pair), "{pair:?}");
            }
            assert_eq!(argv.iter().filter(|arg| *arg == "-i").count(), 1);
            assert!(argv.iter().any(|arg| arg == "-an"));
            assert_eq!(argv.iter().any(|arg| arg == "-r"), !probe);
            assert_eq!(argv.last().unwrap(), "pipe:1");
        }
        assert!(windows.windows(2).any(|p| p == ["-vcodec", "mjpeg"]));
    }
}

#[test]
fn input_selectors_and_modes_cannot_introduce_another_source_or_flag() {
    let mode = recipe::mode("yuyv422", 640, 480, 30, 1);
    for bad in [
        "",
        "-f",
        " -i",
        "foo\n-i",
        "foo\0",
        "Cam:audio=Mic",
        "@device_pnp_x:audio=Mic",
        "a\"b",
    ] {
        assert!(build_dshow_ffmpeg_args(bad, &mode, "libx264", false, false).is_err());
    }
    let raw = args(
        build_dshow_ffmpeg_args("@device_pnp_\\\\?\\usb#1", &mode, "libx264", false, false)
            .unwrap(),
    );
    assert!(raw.windows(2).any(|p| p == ["-pixel_format", "yuyv422"]));
    assert!(raw
        .windows(2)
        .any(|p| p == ["-i", "video=@device_pnp_\\\\?\\usb#1"]));
    for bad in [
        recipe::mode("-f", 640, 480, 30, 1),
        recipe::mode("mjpeg", 640, 480, 30000, 1002),
    ] {
        assert!(build_dshow_ffmpeg_args("Cam", &bad, "libx264", false, false).is_err());
    }
    assert!(build_avfoundation_ffmpeg_args(
        u32::MAX,
        &recipe::mode("auto", 1280, 720, 30, 1),
        "libx264",
        false
    )
    .is_err());
    let device = &parse_avfoundation_devices(AV)[0];
    assert!(matches!(
        Pipe::camera(device, &mode, "libx264", false, false),
        Err(Reject::UnsupportedMode)
    ));
}

#[test]
fn discovery_uses_only_listed_video_selectors_and_rechecks_after_open() {
    let mut requests = Vec::new();
    let cameras = super::windows::inventory(None, |argv, _| {
        requests.push(argv.last().unwrap().to_string());
        match argv[0] {
            "-list_devices" => Some(DSHOW.into()),
            "-list_options" => {
                Some("[dshow @ 1] vcodec=mjpeg min s=1280x720 fps=30 max s=1280x720 fps=30".into())
            }
            _ => panic!("unexpected request"),
        }
    });
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[0], "dummy");
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.starts_with("video=@device_pnp_"))
            .count(),
        2
    );
    assert!(requests.contains(&"video=Insta360 Link 2".to_owned()));
    assert_eq!(cameras.len(), 3);
    assert!(cameras.iter().all(|c| c.dto.modes.len() == 1));
    let devices = parse_dshow_devices(DSHOW);
    assert!(super::portable::still_listed(&cameras[0], &devices));
    assert!(!super::portable::still_listed(&cameras[0], &[]));
    assert!(!super::portable::still_listed(
        &cameras[0],
        &[devices[0].clone(), devices[0].clone()]
    ));
    assert!(super::windows::inventory(None, |_, _| None).is_empty());
    let mac = super::macos::devices(|argv, _| {
        assert_eq!(
            argv,
            ["-f", "avfoundation", "-list_devices", "true", "-i", ""]
        );
        Some(AV.into())
    });
    assert!(!super::portable::still_listed(
        &mac[0],
        &parse_avfoundation_devices(&AV.replace("[0]", "[2]"))
    ));
}

#[test]
fn portable_encoders_prefer_eligible_copy_then_hardware_then_software() {
    for (format, copy) in [("h264", true), ("mjpeg", false)] {
        let mode = recipe::mode(format, 1920, 1080, 30000, 1001);
        let first = copy.then_some("copy").into_iter();
        assert!(
            recipe::windows_candidates(&mode, false).eq(first.clone().chain([
                "h264_nvenc",
                "h264_qsv",
                "h264_amf",
                "libx264"
            ]))
        );
        assert!(recipe::macos_candidates(&mode).eq(first.chain(["h264_videotoolbox", "libx264"])));
    }
    let h264 = recipe::mode("h264", 1920, 1080, 30000, 1001);
    let copy = args(build_dshow_ffmpeg_args("Cam", &h264, "copy", false, false).unwrap());
    assert!(copy.windows(2).any(|p| p == ["-c:v", "copy"]));
    assert!(copy.windows(2).any(|p| p == ["-framerate", "30000/1001"]));
    assert!(!copy
        .iter()
        .any(|arg| matches!(arg.as_str(), "-r" | "-vf" | "-g")));
    assert!(build_dshow_ffmpeg_args("Cam", &h264, "copy", false, true).is_err());
    assert!(build_dshow_ffmpeg_args("Cam", &h264, "h264_videotoolbox", false, false).is_err());
    let auto = recipe::mode("auto", 1280, 720, 30, 1);
    assert!(build_avfoundation_ffmpeg_args(0, &auto, "copy", false).is_err());
    assert!(build_avfoundation_ffmpeg_args(0, &auto, "h264_nvenc", false).is_err());
}

#[test]
fn portable_encoders_preserve_ntsc_and_measure_without_cfr() {
    let windows = recipe::mode("mjpeg", 1280, 720, 30000, 1001);
    let mac = recipe::mode("auto", 1280, 720, 30000, 1001);
    for probe in [false, true] {
        for (encoder, filter, latency) in [
            ("h264_nvenc", "format=nv12", ["-zerolatency", "1"]),
            ("h264_qsv", "format=nv12", ["-async_depth", "1"]),
            ("h264_amf", "format=nv12", ["-usage", "lowlatency"]),
            ("h264_videotoolbox", "format=yuv420p", ["-realtime", "1"]),
            ("libx264", "format=yuv420p", ["-tune", "zerolatency"]),
        ] {
            let argv = if encoder == "h264_videotoolbox" {
                let argv = args(build_avfoundation_ffmpeg_args(10, &mac, encoder, probe).unwrap());
                assert!(argv.windows(2).any(|p| p == ["-allow_sw", "0"]));
                argv
            } else {
                args(build_dshow_ffmpeg_args("Cam", &windows, encoder, probe, false).unwrap())
            };
            for pair in [
                ["-framerate", "30000/1001"],
                ["-c:v", encoder],
                ["-vf", filter],
                latency,
                ["-g", "30"],
                ["-keyint_min", "30"],
                ["-bf", "0"],
                ["-b:v", "8M"],
                ["-fps_mode", if probe { "passthrough" } else { "cfr" }],
            ] {
                assert!(argv.windows(2).any(|p| p == pair), "{encoder}: {pair:?}");
            }
            assert_eq!(argv.windows(2).any(|p| p == ["-r", "30000/1001"]), !probe);
            assert_eq!(argv.iter().any(|a| a == "-r"), !probe);
            assert!(!argv.iter().any(|a| a == "30/1"));
        }
    }
}

#[test]
fn dshow_start_rechecks_only_the_selected_driver_and_fails_closed_on_changes() {
    const OPTIONS: &str =
        "[dshow @ 1] vcodec=mjpeg min s=1280x720 fps=29.970 max s=1280x720 fps=30";
    let cameras = super::windows::inventory(None, |argv, _| {
        Some(
            if argv[0] == "-list_devices" {
                DSHOW
            } else {
                OPTIONS
            }
            .into(),
        )
    });
    let selected = cameras
        .iter()
        .find(|c| c.dto.name == "Insta360 Link 2")
        .unwrap();
    assert_eq!(selected.dto.modes.len(), 2);
    let id = &selected.dto.device_id;
    let mut catalog = Catalog::default();
    let epoch = catalog.refresh(cameras.clone(), None).unwrap();
    let mut requests = Vec::new();
    catalog
        .revalidate_selected(epoch, id, |target| {
            Ok(super::windows::inventory(target, |argv, _| {
                requests.push(argv.last().unwrap().to_string());
                Some(
                    if argv[0] == "-list_devices" {
                        DSHOW
                    } else {
                        OPTIONS
                    }
                    .into(),
                )
            }))
        })
        .unwrap();
    assert_eq!(requests, ["dummy", "video=Insta360 Link 2"]);
    assert!(catalog.devices == cameras);
    assert_eq!(
        catalog.revalidate_selected(epoch, "", |_| panic!("no selection opened a camera")),
        Err(Reject::DeviceUnavailable)
    );
    assert_eq!(
        catalog.revalidate_selected(epoch + 1, id, |_| panic!("stale selection opened a camera")),
        Err(Reject::StaleCatalog)
    );
    assert!(super::windows::inventory(Some(selected), |argv, _| {
        assert_eq!(argv[0], "-list_devices");
        Some(DSHOW.replace("Insta360 Link 2", "Other"))
    })
    .is_empty());
    assert_eq!(
        catalog.revalidate_selected(epoch, id, |target| Ok(super::windows::inventory(
            target,
            |argv, _| {
                Some(if argv[0] == "-list_devices" {
                    DSHOW.into()
                } else {
                    OPTIONS.replace("1280x720", "640x480")
                })
            }
        ))),
        Err(Reject::StaleCatalog)
    );
    assert_ne!(catalog.epoch, epoch);
}
