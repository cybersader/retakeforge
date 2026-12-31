//! DirectShow names are private FFmpeg input selectors, not wire identifiers.
use super::{
    ipc::*,
    portable::{self, Binding, Camera},
    recipe,
};
use std::process::Command;
use std::time::{Duration, Instant};

fn message(line: &str) -> Option<&str> {
    let rest = line
        .strip_prefix("[dshow @ ")
        .or_else(|| line.strip_prefix("[in#0 @ "))
        .or_else(|| line.strip_prefix("[in#0/dshow @ "))?;
    Some(rest.split_once(']')?.1.trim())
}

fn selector_ok(s: &str) -> bool {
    // A colon introduces another DirectShow input (including audio) within one argv.
    !s.is_empty()
        && s.len() <= 1024
        && s.trim() == s
        && !s.starts_with('-')
        && !s.contains([':', '"', '='])
        && !s.chars().any(char::is_control)
        && (s.starts_with("@device_") || portable::safe_label(s))
}

fn is_video_kind(kind: &str) -> bool {
    kind.trim()
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .is_some_and(|inner| inner.split(',').any(|part| part.trim() == "video"))
}

pub(super) fn parse_dshow_devices(text: &str) -> Vec<Camera> {
    let mut video_section = false;
    let mut rows = Vec::new();
    let mut lines = text.lines().filter_map(message).peekable();
    while let Some(line) = lines.next() {
        if line.starts_with("DirectShow video devices") {
            video_section = true;
            continue;
        }
        if line.starts_with("DirectShow audio devices") {
            video_section = false;
            continue;
        }
        let Some((name, kind)) = line.strip_prefix('"').and_then(|s| s.split_once('"')) else {
            continue;
        };
        if !(is_video_kind(kind) || (video_section && kind.trim().is_empty()))
            || !portable::safe_label(name)
        {
            continue;
        }
        let selector = if let Some(alt) = lines.next_if(|l| l.starts_with("Alternative name")) {
            let Some(id) = alt
                .strip_prefix("Alternative name")
                .map(str::trim)
                .and_then(|s| s.strip_prefix('"'))
                .and_then(|s| s.strip_suffix('"'))
            else {
                continue;
            };
            if !id.starts_with("@device_") {
                continue;
            }
            id
        } else {
            name
        };
        rows.push((name, selector));
    }
    // A plain friendly name cannot distinguish two identical UVC units. Never
    // silently open the first one, even when only one alternate was reported.
    let mut cameras: Vec<_> = rows
        .iter()
        .filter(|&&(name, selector)| {
            selector_ok(selector)
                && rows
                    .iter()
                    .filter(|&&(other, id)| id == selector || (selector == name && other == name))
                    .count()
                    == 1
        })
        .map(|&(name, selector)| {
            portable::camera(name, Binding::DirectShow(selector.into()), vec![])
        })
        .collect();
    // Give identical names a deterministic picker order without showing a serial.
    cameras.sort_by(|a, b| a.dto.device_id.cmp(&b.dto.device_id));
    let mut seen = std::collections::HashMap::new();
    for camera in &mut cameras {
        let name = &mut camera.dto.name;
        let n = seen.entry(name.clone()).or_insert(0);
        *n += 1;
        if *n > 1 {
            name.push_str(&format!(" ({n})"));
        }
    }
    cameras
}

fn endpoint(size: &str, rate: &str) -> Option<(u32, u32, u32, u32)> {
    let (w, h) = size.strip_prefix("s=")?.split_once('x')?;
    let (w, h) = (w.parse().ok()?, h.parse().ok()?);
    let rate = rate.strip_prefix("fps=")?;
    let rate = rate.split('(').next().unwrap_or(rate);
    // DirectShow prints the NTSC rate as a rounded decimal. Request the exact
    // rational from FFmpeg and still require measured timing before admission.
    let (num, den) = if rate.len() <= 9 && rate.trim_end_matches('0') == "29.97" {
        recipe::NTSC
    } else if let Some((n, d)) = rate.split_once('/') {
        (n.parse().ok()?, d.parse().ok()?)
    } else if let Some((whole, frac)) = rate.split_once('.') {
        if frac.is_empty() || frac.len() > 6 {
            return None;
        }
        (
            format!("{whole}{frac}").parse().ok()?,
            10u32.pow(frac.len() as u32),
        )
    } else {
        (rate.parse().ok()?, 1)
    };
    (w > 0 && h > 0 && num > 0 && den > 0).then_some((w, h, num, den))
}

pub(super) fn parse_dshow_options(text: &str) -> Vec<CaptureModeDto> {
    let mut modes = Vec::new();
    for line in text.lines().filter_map(message) {
        let mut words = line.split_whitespace();
        let format = match words.next() {
            Some("vcodec=mjpeg") => "mjpeg",
            Some("vcodec=h264") => "h264",
            Some("pixel_format=yuyv422") => "yuyv422",
            Some("pixel_format=uyvy422") => "uyvy422",
            Some("pixel_format=nv12") => "nv12",
            _ => continue,
        };
        let mut next = |label: &str| {
            if words.next()? != label {
                return None;
            }
            endpoint(words.next()?, words.next()?)
        };
        let (Some(lo), Some(hi)) = (next("min"), next("max")) else {
            continue;
        };
        let mut add = |(w, h, n, d)| {
            modes.push(recipe::mode(format, w, h, n, d));
        };
        if (lo.0, lo.1) == (hi.0, hi.1)
            && u64::from(lo.2) <= 30 * u64::from(lo.3)
            && u64::from(hi.2) >= 30 * u64::from(hi.3)
        {
            add((lo.0, lo.1, 30, 1));
            if u64::from(lo.2) * 1001 == 30000 * u64::from(lo.3) {
                add(lo);
            }
        } else {
            add(lo);
            add(hi);
        }
        if modes.len() >= 512 {
            break;
        }
    }
    modes.sort_by_key(|m| (!m.supported, m.mode_id.clone()));
    modes.dedup();
    modes
}

pub(super) fn devices(mut list: impl FnMut(&[&str], Instant) -> Option<String>) -> Vec<Camera> {
    let output = list(
        &["-list_devices", "true", "-f", "dshow", "-i", "dummy"],
        Instant::now() + Duration::from_secs(2),
    );
    parse_dshow_devices(output.as_deref().unwrap_or_default())
}

pub(super) fn inventory(
    selected: Option<&Camera>,
    mut list: impl FnMut(&[&str], Instant) -> Option<String>,
) -> Vec<Camera> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut cameras = devices(&mut list);
    // Listing names is passive. Asking for options opens a driver, so validate
    // the binding against the full list before touching only the selected input.
    if let Some(selected) = selected {
        if !portable::still_listed(selected, &cameras) {
            return Vec::new();
        }
        cameras.retain(|c| c.dto.device_id == selected.dto.device_id);
    }
    cameras.retain_mut(|camera| {
        let selector = match &camera.binding {
            Binding::DirectShow(selector) => selector,
            #[cfg(test)]
            Binding::AvFoundation(_) => return false,
        };
        let Some(options) = list(
            &[
                "-list_options",
                "true",
                "-f",
                "dshow",
                "-i",
                &format!("video={selector}"),
            ],
            deadline,
        ) else {
            return false;
        };
        camera.dto.modes = parse_dshow_options(&options);
        !camera.dto.modes.is_empty()
    });
    cameras
}

pub(super) fn build_dshow_ffmpeg_args(
    selector: &str,
    mode: &CaptureModeDto,
    encoder: &'static str,
    probe: bool,
    deinterlace: bool,
) -> Result<Command, Reject> {
    if !selector_ok(selector) {
        return Err(Reject::DeviceUnavailable);
    }
    if !recipe::windows_candidates(mode, deinterlace).any(|e| e == encoder) {
        return Err(Reject::UnsupportedMode);
    }
    let options = match mode.pixel_format.as_ref() {
        codec @ ("mjpeg" | "h264") => ["-vcodec", codec],
        pix @ ("yuyv422" | "uyvy422" | "nv12") => ["-pixel_format", pix],
        _ => return Err(Reject::UnsupportedMode),
    };
    portable::command(
        "dshow",
        &options,
        &format!("video={selector}"),
        mode,
        encoder,
        probe,
        deinterlace,
    )
}
