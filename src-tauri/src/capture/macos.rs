//! AVFoundation lists input indices, not persistent hardware IDs or supported modes.
use super::{
    ipc::*,
    portable::{self, Binding, Camera},
    recipe,
};
use std::process::Command;
use std::time::{Duration, Instant};

pub(super) fn parse_avfoundation_devices(text: &str) -> Vec<Camera> {
    let mut video = false;
    let mut rows = Vec::new();
    for line in text.lines() {
        let Some((_, msg)) = line
            .strip_prefix("[AVFoundation indev @ ")
            .or_else(|| line.strip_prefix("[in#0 @ "))
            .or_else(|| line.strip_prefix("[in#0/avfoundation @ "))
            .and_then(|s| s.split_once(']'))
        else {
            continue;
        };
        let msg = msg.trim();
        match msg {
            "AVFoundation video devices:" => {
                video = true;
                continue;
            }
            "AVFoundation audio devices:" => break,
            _ if !video => continue,
            _ => {}
        }
        let Some((index, name)) = msg.strip_prefix('[').and_then(|s| s.split_once("] ")) else {
            continue;
        };
        let Ok(index) = index.parse::<u32>() else {
            continue;
        };
        if index > i32::MAX as u32
            || name.starts_with("Capture screen")
            || !portable::safe_label(name)
        {
            continue;
        }
        rows.push((index, name));
    }
    // No serial is available. Reject indistinguishable cameras rather than
    // letting index reorder silently swap them on refresh.
    rows.iter()
        .filter(|&&(index, name)| {
            rows.iter()
                .filter(|&&(i, n)| i == index || n == name)
                .count()
                == 1
        })
        .map(|&(index, name)| {
            let mut modes = Vec::new();
            for (w, h) in [(1280, 720), (1920, 1080)] {
                for (num, den) in [(30, 1), recipe::NTSC] {
                    modes.push(recipe::mode("auto", w, h, num, den));
                }
            }
            portable::camera(name, Binding::AvFoundation(index), modes)
        })
        .collect()
}

pub(super) fn devices(mut list: impl FnMut(&[&str], Instant) -> Option<String>) -> Vec<Camera> {
    let output = list(
        &["-f", "avfoundation", "-list_devices", "true", "-i", ""],
        Instant::now() + Duration::from_secs(2),
    );
    parse_avfoundation_devices(output.as_deref().unwrap_or_default())
}

pub(super) fn build_avfoundation_ffmpeg_args(
    index: u32,
    mode: &CaptureModeDto,
    encoder: &'static str,
    probe: bool,
) -> Result<Command, Reject> {
    if index > i32::MAX as u32 {
        return Err(Reject::DeviceUnavailable);
    }
    if !recipe::macos_candidates(mode).any(|e| e == encoder)
        || mode.pixel_format != "auto"
        || !matches!((mode.width, mode.height), (1280, 720) | (1920, 1080))
    {
        return Err(Reject::UnsupportedMode);
    }
    portable::command(
        "avfoundation",
        &[],
        &format!("{index}:none"),
        mode,
        encoder,
        probe,
        false,
    )
}
