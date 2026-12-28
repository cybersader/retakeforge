//! The camera supplies the input. Hardware is selected by measured output, not encoder names.
use super::ipc::CaptureModeDto;
use crate::{
    rtmp::dvr::{DvrFeed, ReadError},
    stitcher::fmp4::stage,
};
use std::process::Command;

// Thirty frames at 30000/1001 span exactly 1001 ms in the FLV clock.
pub(super) const MIN_GOP_MS: u64 = 900;
pub(super) const MAX_GOP_MS: u64 = crate::rtmp::dvr::MAX_STAGE_GOP_MS;
pub(super) const FRAME_MS: std::ops::RangeInclusive<u64> = 32..=35;
/// What the test accepts between two pictures that this computer encodes itself. Live Delay times them evenly, so a
/// picture may come up to half a frame early or late (33.3 ms plus or minus 16.7). A dropped one leaves 67 ms.
pub(super) const ARRIVAL_MS: std::ops::RangeInclusive<u64> = 18..=50;
/// The keyframe distance that every encoder here is told to use.
pub(super) const GOP_FRAMES: usize = 30;
pub(super) const NTSC: (u32, u32) = (30000, 1001);

pub(super) fn steady_rate(frames: u64, ms: u64) -> bool {
    frames * 1000 >= 29 * ms
}

pub(super) fn rate(mode: &CaptureModeDto) -> String {
    format!("{}/{}", mode.fps_num, mode.fps_den)
}

pub(crate) fn mode(
    format: &'static str,
    width: u32,
    height: u32,
    num: u32,
    den: u32,
) -> CaptureModeDto {
    let (mut a, mut b) = (num, den);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    let (fps_num, fps_den) = (num / a.max(1), den / a.max(1));
    let unsupported_reason = match (fps_num, fps_den) {
        (30, 1) | NTSC
            if (1..=1920).contains(&width)
                && (1..=1080).contains(&height)
                && width % 2 == 0
                && height % 2 == 0 =>
        {
            None
        }
        (30, 1) | NTSC => Some("Choose an even-sized mode up to 1920 x 1080."),
        _ => Some("Choose a camera mode with 29.97 or 30 fps."),
    };
    let rate = match (fps_num, fps_den) {
        NTSC => "29.97".into(),
        (_, 1) => fps_num.to_string(),
        _ => format!("{fps_num}/{fps_den}"),
    };
    CaptureModeDto {
        mode_id: format!("{format}-{width}x{height}-{fps_num}-{fps_den}"),
        label: if format == "auto" {
            format!("{width} x {height}, {rate} fps (test it first)")
        } else {
            format!("{width} x {height}, {rate} fps, {format}")
        },
        pixel_format: format.into(),
        width,
        height,
        fps_num,
        fps_den,
        copy_eligible: format == "h264" && unsupported_reason.is_none(),
        supported: unsupported_reason.is_none(),
        unsupported_reason: unsupported_reason.map(Into::into),
    }
}

#[cfg(any(test, target_os = "windows"))]
pub(super) fn windows_candidates(mode: &CaptureModeDto) -> impl Iterator<Item = &'static str> {
    mode.copy_eligible.then_some("copy").into_iter().chain([
        "h264_nvenc",
        "h264_qsv",
        "h264_amf",
        "libx264",
    ])
}

#[cfg(any(test, target_os = "macos"))]
pub(super) fn macos_candidates(mode: &CaptureModeDto) -> impl Iterator<Item = &'static str> {
    mode.copy_eligible
        .then_some("copy")
        .into_iter()
        .chain(["h264_videotoolbox", "libx264"])
}

#[cfg(target_os = "macos")]
pub(super) use macos_candidates as candidates;
#[cfg(target_os = "windows")]
pub(super) use windows_candidates as candidates;
#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub(super) fn candidates(_: &CaptureModeDto) -> impl Iterator<Item = &'static str> {
    std::iter::once("libx264")
}

#[cfg(target_os = "linux")]
pub(super) fn candidates(mode: &CaptureModeDto) -> impl Iterator<Item = &'static str> {
    use std::path::Path;
    candidates_for(
        mode,
        Path::new("/proc/driver/nvidia/version").exists()
            || Path::new("/sys/module/nvidia_drm").exists(),
    )
}

#[cfg(any(test, target_os = "linux"))]
fn candidates_for(
    mode: &CaptureModeDto,
    nvidia_present: bool,
) -> impl Iterator<Item = &'static str> {
    let encoders = if nvidia_present {
        ["h264_nvenc", "h264_vaapi", "h264_qsv"]
    } else {
        ["h264_vaapi", "h264_qsv", "h264_nvenc"]
    };
    mode.copy_eligible
        .then_some("copy")
        .into_iter()
        .chain(encoders)
        // Fedora's FFmpeg has only the first of these, and the one from Debian and Ubuntu only the second.
        .chain(["libopenh264", "libx264"])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_order(nvidia: bool, encoders: [&str; 5]) {
        let mjpeg = mode("mjpeg", 1920, 1080, 30, 1);
        let h264 = mode("h264", 1920, 1080, 30, 1);
        assert!(candidates_for(&mjpeg, nvidia).eq(encoders));
        assert!(candidates_for(&h264, nvidia).eq(std::iter::once("copy").chain(encoders)));
    }

    #[test]
    fn exact_rates_have_stable_ids_and_human_labels() {
        for (num, den, id, label) in [(60000, 2002, "30000-1001", "29.97"), (60, 2, "30-1", "30")] {
            let selected = mode("h264", 1920, 1080, num, den);
            assert!(selected.supported && selected.copy_eligible);
            assert_eq!(selected.mode_id, format!("h264-1920x1080-{id}"));
            assert_eq!(selected.label, format!("1920 x 1080, {label} fps, h264"));
            for (width, height) in [(1921, 1080), (1920, 1079), (1922, 1080), (0, 720)] {
                assert!(!mode("h264", width, height, num, den).supported);
            }
        }
        for (num, den) in [(2997, 100), (30000, 1002), (60, 1), (0, 0)] {
            assert!(!mode("h264", 1280, 720, num, den).supported);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn v4l2_uses_the_exact_rate_and_never_fills_probe_frames() {
        for (num, den, rate) in [(30, 1, "30/1"), (30000, 1001, "30000/1001")] {
            let selected = mode("mjpeg", 1280, 720, num, den);
            for (cmd, live) in [
                (command(&selected, 9, "libopenh264"), true),
                (probe_command(&selected, 9, "libopenh264"), false),
            ] {
                let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
                assert!(args.windows(2).any(|p| p == ["-framerate", rate]));
                assert_eq!(args.windows(2).any(|p| p == ["-r", rate]), live);
                assert_eq!(args.contains(&"passthrough"), !live);
            }
        }
    }

    #[test]
    fn nvidia_prefers_nvenc_after_eligible_copy() {
        assert_order(
            true,
            [
                "h264_nvenc",
                "h264_vaapi",
                "h264_qsv",
                "libopenh264",
                "libx264",
            ],
        );
    }

    #[test]
    fn other_hosts_keep_vaapi_first_after_eligible_copy() {
        assert_order(
            false,
            [
                "h264_vaapi",
                "h264_qsv",
                "h264_nvenc",
                "libopenh264",
                "libx264",
            ],
        );
    }
}

#[cfg(target_os = "linux")]
pub(super) fn command(mode: &CaptureModeDto, fd: i32, encoder: &'static str) -> Command {
    let mut cmd = input(mode, fd, encoder);
    output(&mut cmd, encoder, mode);
    cmd
}

#[cfg(target_os = "linux")]
pub(super) fn probe_command(mode: &CaptureModeDto, fd: i32, encoder: &'static str) -> Command {
    let mut cmd = input(mode, fd, encoder);
    probe_output(&mut cmd, encoder);
    cmd
}

#[cfg(target_os = "linux")]
fn input(mode: &CaptureModeDto, fd: i32, encoder: &'static str) -> Command {
    let mut cmd = retakeforge::host_command::host_command("ffmpeg");
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-nostats"]);
    if encoder == "h264_vaapi" {
        cmd.args(["-vaapi_device", "/dev/dri/renderD128"]);
    }
    cmd.args([
        "-f",
        "v4l2",
        "-input_format",
        mode.pixel_format.as_ref(),
        "-video_size",
        &format!("{}x{}", mode.width, mode.height),
        "-framerate",
        &rate(mode),
        "-i",
        &format!("/proc/self/fd/{fd}"),
    ]);
    cmd
}

pub(super) fn probe_output(cmd: &mut Command, encoder: &'static str) {
    // CFR would silently fill dim-light drops with duplicate pictures.
    encode(
        cmd,
        encoder,
        &["-fps_mode", "passthrough", "-enc_time_base", "1:1000"],
    );
}

pub(crate) fn output(cmd: &mut Command, encoder: &'static str, mode: &CaptureModeDto) {
    encode(cmd, encoder, &["-r", &rate(mode), "-fps_mode", "cfr"]);
}

fn encode(cmd: &mut Command, encoder: &'static str, cadence: &[&str]) {
    cmd.args(["-map", "0:v:0", "-an", "-c:v", encoder]);
    if encoder != "copy" {
        if encoder == "libx264" {
            cmd.args([
                "-profile:v",
                "baseline",
                "-preset",
                "veryfast",
                "-tune",
                "zerolatency",
                "-flags",
                "+cgop",
                "-sc_threshold",
                "0",
            ]);
        }
        match encoder {
            "h264_nvenc" => {
                cmd.args(["-zerolatency", "1"]);
            }
            "h264_qsv" => {
                cmd.args(["-async_depth", "1"]);
            }
            "h264_amf" => {
                cmd.args(["-usage", "lowlatency"]);
            }
            "h264_videotoolbox" => {
                cmd.args(["-realtime", "1", "-allow_sw", "0"]);
            }
            _ => {}
        }
        let filter = match encoder {
            "h264_vaapi" => "format=nv12,hwupload",
            "h264_qsv" | "h264_nvenc" | "h264_amf" => "format=nv12",
            _ => "format=yuv420p",
        };
        cmd.args(["-vf", filter]).args(cadence).args([
            "-g",
            "30",
            "-keyint_min",
            "30",
            "-bf",
            "0",
            "-threads",
            "2",
            "-b:v",
            "8M",
        ]);
    }
    cmd.args([
        "-f",
        "flv",
        "-flvflags",
        "no_metadata+no_duration_filesize+no_sequence_end",
        "-flush_packets",
        "1",
        "pipe:1",
    ]);
}

/// Prove one sealed GOP from the actual camera in a private feed. The same process
/// continues after admission, starting at the next IDR, without replaying the probe.
pub(crate) fn probe(feed: &DvrFeed) -> Result<bool, ReadError> {
    let (proof, item) = {
        let view = feed.view()?;
        let Some(proof) = view.snapshot()?.pop() else {
            return Ok(false);
        };
        let item = view.observe(&proof, view.init().ok_or(ReadError::MissingInit)?)?;
        (proof, item)
    };
    // Stage needs 56 seconds in at most 90 rows for the 45-second delay.
    let ms = u64::try_from(proof.row.duration.as_millis()).map_err(|_| ReadError::Limit)?;
    if !(MIN_GOP_MS..=MAX_GOP_MS).contains(&ms) || !steady_rate(proof.video_ms.len() as u64, ms) {
        return Err(ReadError::Gap);
    }
    stage::timing(&proof)?;
    for track in [stage::Track::Video, stage::Track::Audio] {
        stage::fragment(track, 1, proof.video_ms[0], &proof, &item.gop.frames)?;
    }
    Ok(true)
}
