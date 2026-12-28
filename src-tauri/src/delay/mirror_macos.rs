use super::tv_screen::{Link, Privacy, Screen};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct CgPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct CgSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct CgRect {
    origin: CgPoint,
    size: CgSize,
}

const _: () = {
    assert!(std::mem::size_of::<CgPoint>() == 16);
    assert!(std::mem::size_of::<CgSize>() == 16);
    assert!(std::mem::size_of::<CgRect>() == 32);
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct LogicalRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct MacDisplay {
    pub display_id: u32,
    pub is_in_mirror_set: bool,
    pub mirrors_display: u32,
    pub is_builtin: bool,
    pub bounds: LogicalRect,
    pub pixels: (u32, u32),
    /// (0, 0) if macOS gave no usable size.
    pub mm: (u32, u32),
    pub vendor: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WindowState {
    pub visible: bool,
    pub minimized: bool,
    pub inner_size: (u32, u32),
    pub monitor_bounds: Option<LogicalRect>,
}

fn cg_rect_to_logical(rect: CgRect) -> Option<LogicalRect> {
    if !rect.origin.x.is_finite()
        || !rect.origin.y.is_finite()
        || !rect.size.width.is_finite()
        || !rect.size.height.is_finite()
    {
        return None;
    }
    let width = rect.size.width.round();
    let height = rect.size.height.round();
    if width <= 0.0 || height <= 0.0 || width > u32::MAX as f64 || height > u32::MAX as f64 {
        return None;
    }
    let x = rect.origin.x.round();
    let y = rect.origin.y.round();
    if x < i32::MIN as f64 || x > i32::MAX as f64 || y < i32::MIN as f64 || y > i32::MAX as f64 {
        return None;
    }
    Some(LogicalRect {
        x: x as i32,
        y: y as i32,
        width: width as u32,
        height: height as u32,
    })
}

fn rect_matches(a: LogicalRect, b: LogicalRect) -> bool {
    a.x.abs_diff(b.x) <= 1
        && a.y.abs_diff(b.y) <= 1
        && a.width.abs_diff(b.width) <= 1
        && a.height.abs_diff(b.height) <= 1
}

fn validate_displays(displays: &[MacDisplay]) -> Option<Vec<MacDisplay>> {
    if displays.is_empty() {
        return None;
    }
    let mut sorted = displays.to_vec();
    sorted.sort_by_key(|d| d.display_id);
    for display in &sorted {
        if display.display_id == 0
            || display.pixels.0 == 0
            || display.pixels.1 == 0
            || display.bounds.width == 0
            || display.bounds.height == 0
        {
            return None;
        }
        if display.mirrors_display != 0 && !display.is_in_mirror_set {
            return None;
        }
        if display.mirrors_display == display.display_id {
            return None;
        }
    }
    if sorted
        .windows(2)
        .any(|w| w[0].display_id == w[1].display_id)
    {
        return None;
    }
    Some(sorted)
}

fn fingerprint_displays(displays: &[MacDisplay]) -> String {
    let mut sorted = displays.to_vec();
    sorted.sort();
    let mut hasher = Sha256::new();
    for display in sorted {
        hasher.update(display.display_id.to_le_bytes());
        hasher.update([
            u8::from(display.is_in_mirror_set),
            u8::from(display.is_builtin),
        ]);
        hasher.update(display.mirrors_display.to_le_bytes());
        hasher.update(display.bounds.x.to_le_bytes());
        hasher.update(display.bounds.y.to_le_bytes());
        hasher.update(display.bounds.width.to_le_bytes());
        hasher.update(display.bounds.height.to_le_bytes());
        hasher.update(display.pixels.0.to_le_bytes());
        hasher.update(display.pixels.1.to_le_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn window_ready(window: Option<WindowState>) -> Option<LogicalRect> {
    let window = window?;
    if !window.visible || window.minimized || window.inner_size.0 == 0 || window.inner_size.1 == 0 {
        return None;
    }
    let bounds = window.monitor_bounds?;
    (bounds.width > 0 && bounds.height > 0).then_some(bounds)
}

fn mirror_set_has_external_evidence(displays: &[MacDisplay]) -> bool {
    displays.len() >= 2
        && displays.iter().any(|d| d.mirrors_display != 0)
        && displays.iter().any(|d| d.is_in_mirror_set && !d.is_builtin)
}

pub(crate) fn evaluate_output(
    displays: Option<&[MacDisplay]>,
    window: Option<WindowState>,
    require_mirror: bool,
) -> (Option<String>, bool) {
    let Some(displays) = displays.and_then(validate_displays) else {
        return (None, false);
    };
    let Some(win_bounds) = window_ready(window) else {
        return (None, false);
    };
    let any_mirrored = displays.iter().any(|d| d.is_in_mirror_set);
    if any_mirrored {
        let primaries: Vec<&MacDisplay> =
            displays.iter().filter(|d| d.mirrors_display == 0).collect();
        if primaries.is_empty() {
            return (None, false);
        }
        let matching: Vec<&MacDisplay> = primaries
            .into_iter()
            .filter(|d| rect_matches(d.bounds, win_bounds))
            .collect();
        if matching.len() != 1 {
            return (None, false);
        }
        let matched = matching[0];
        if !matched.is_in_mirror_set {
            return (None, false);
        }
        let mirror_set: Vec<MacDisplay> = displays
            .iter()
            .copied()
            .filter(|d| {
                d.display_id == matched.display_id || d.mirrors_display == matched.display_id
            })
            .collect();
        if !mirror_set_has_external_evidence(&mirror_set) {
            return (None, false);
        }
        return (
            Some(format!("mac-mirror:{}", fingerprint_displays(&mirror_set))),
            true,
        );
    }
    if require_mirror {
        return (None, false);
    }
    let mut origins = BTreeSet::new();
    for display in &displays {
        if !origins.insert((display.bounds.x, display.bounds.y)) {
            return (None, false);
        }
    }
    let matching: Vec<MacDisplay> = displays
        .iter()
        .copied()
        .filter(|d| rect_matches(d.bounds, win_bounds))
        .collect();
    if matching.len() != 1 {
        return (None, false);
    }
    (
        Some(format!("mac-desk:{}", fingerprint_displays(&matching))),
        false,
    )
}

pub(crate) fn evaluate_private_output(
    displays: Option<&[MacDisplay]>,
    window: Option<WindowState>,
    require_mirror: bool,
) -> bool {
    if require_mirror {
        return false;
    }
    let Some(displays) = displays.and_then(validate_displays) else {
        return false;
    };
    let Some(win_bounds) = window_ready(window) else {
        return false;
    };
    if displays
        .iter()
        .any(|d| d.is_in_mirror_set || d.mirrors_display != 0)
    {
        return false;
    }
    let mut origins = BTreeSet::new();
    for display in &displays {
        if !origins.insert((display.bounds.x, display.bounds.y)) {
            return false;
        }
    }
    displays
        .iter()
        .filter(|d| rect_matches(d.bounds, win_bounds))
        .count()
        == 1
}

/// Apple makes monitors but no TVs, so its own large monitors stay private.
const APPLE_VENDOR: u32 = 0x610;

/// Without data from the display, macOS makes up a size of 72 dots per inch.
fn real_mm(mm: (u32, u32), points: (u32, u32)) -> (u32, u32) {
    let guess = |dots: u32| (f64::from(dots) * 25.4 / 72.0).round() as u32;
    if mm.0.abs_diff(guess(points.0)) <= 1 && mm.1.abs_diff(guess(points.1)) <= 1 {
        return (0, 0);
    }
    mm
}

/// macOS does not say how a screen is connected, so every external screen of another maker is
/// judged like one on HDMI.
fn screen(display: &MacDisplay) -> Screen {
    let points = (display.bounds.width, display.bounds.height);
    let mut mm = real_mm(display.mm, points);
    if mm != (0, 0) {
        mm = real_mm(mm, display.pixels);
    }
    Screen {
        link: if display.is_builtin || display.vendor == APPLE_VENDOR {
            Link::NotTv
        } else {
            Link::Tv
        },
        mm,
    }
}

fn privacy(
    displays: Option<&[MacDisplay]>,
    window: Option<WindowState>,
    require_mirror: bool,
) -> Privacy {
    let screens: Vec<Screen> = displays.unwrap_or_default().iter().map(screen).collect();
    Privacy::new(
        evaluate_private_output(displays, window, require_mirror),
        &screens,
    )
}

pub(crate) fn evaluate_should_start_fullscreen(
    displays: Option<&[MacDisplay]>,
    require_mirror: bool,
) -> bool {
    if require_mirror {
        return true;
    }
    let Some(displays) = displays.and_then(validate_displays) else {
        return false;
    };
    displays
        .iter()
        .filter(|d| d.is_in_mirror_set && d.mirrors_display == 0)
        .any(|primary| {
            let mirror_set: Vec<MacDisplay> = displays
                .iter()
                .copied()
                .filter(|d| {
                    d.display_id == primary.display_id || d.mirrors_display == primary.display_id
                })
                .collect();
            mirror_set_has_external_evidence(&mirror_set)
        })
}

#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use std::{sync::mpsc, time::Duration};
    use tauri::WebviewWindow;

    const CG_ERROR_SUCCESS: i32 = 0;
    const MAX_DISPLAYS: u32 = 64;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGGetActiveDisplayList(
            max_displays: u32,
            active_displays: *mut u32,
            display_count: *mut u32,
        ) -> i32;
        fn CGGetOnlineDisplayList(
            max_displays: u32,
            online_displays: *mut u32,
            display_count: *mut u32,
        ) -> i32;
        fn CGDisplayIsInMirrorSet(display: u32) -> u32;
        fn CGDisplayMirrorsDisplay(display: u32) -> u32;
        fn CGDisplayIsBuiltin(display: u32) -> u32;
        fn CGDisplayPixelsWide(display: u32) -> usize;
        fn CGDisplayPixelsHigh(display: u32) -> usize;
        fn CGDisplayBounds(display: u32) -> CgRect;
        fn CGDisplayScreenSize(display: u32) -> CgSize;
        fn CGDisplayVendorNumber(display: u32) -> u32;
    }

    fn fetch_display_ids(
        list_fn: unsafe extern "C" fn(u32, *mut u32, *mut u32) -> i32,
    ) -> Option<Vec<u32>> {
        let mut ids = [0u32; MAX_DISPLAYS as usize];
        let mut count: u32 = 0;
        // SAFETY: `ids` has length `MAX_DISPLAYS` and `count` is a valid out-pointer.
        if unsafe { list_fn(MAX_DISPLAYS, ids.as_mut_ptr(), &mut count) } != CG_ERROR_SUCCESS {
            return None;
        }
        if count == 0 || count >= MAX_DISPLAYS {
            return None;
        }
        Some(ids[..count as usize].to_vec())
    }

    pub(super) fn query_displays() -> Option<Vec<MacDisplay>> {
        let mut display_ids = fetch_display_ids(CGGetActiveDisplayList)?;
        let online_ids = fetch_display_ids(CGGetOnlineDisplayList)?;
        for id in online_ids {
            // CoreGraphics omits secondary mirrored displays from CGGetActiveDisplayList;
            // merge online mirror-set members so external Room TVs remain visible even
            // when the built-in display is primary.
            // SAFETY: `id` was returned by `CGGetOnlineDisplayList`.
            if !display_ids.contains(&id) && unsafe { CGDisplayIsInMirrorSet(id) } != 0 {
                display_ids.push(id);
            }
        }
        let mut displays = Vec::with_capacity(display_ids.len());
        for display_id in display_ids {
            // SAFETY: each `display_id` was returned by CoreGraphics above.
            let (
                is_in_mirror_set,
                mirrors_display,
                is_builtin,
                bounds_raw,
                wide,
                high,
                size,
                vendor,
            ) = unsafe {
                (
                    CGDisplayIsInMirrorSet(display_id) != 0,
                    CGDisplayMirrorsDisplay(display_id),
                    CGDisplayIsBuiltin(display_id) != 0,
                    CGDisplayBounds(display_id),
                    CGDisplayPixelsWide(display_id),
                    CGDisplayPixelsHigh(display_id),
                    CGDisplayScreenSize(display_id),
                    CGDisplayVendorNumber(display_id),
                )
            };
            let bounds = cg_rect_to_logical(bounds_raw)?;
            let wide = u32::try_from(wide).ok()?;
            let high = u32::try_from(high).ok()?;
            displays.push(MacDisplay {
                display_id,
                is_in_mirror_set,
                mirrors_display,
                is_builtin,
                bounds,
                pixels: (wide, high),
                // A cast from a float is 0 for NaN and negative numbers.
                mm: (size.width.round() as u32, size.height.round() as u32),
                vendor,
            });
        }
        Some(displays)
    }

    fn monitor_to_logical_rect(monitor: &tauri::Monitor) -> Option<LogicalRect> {
        let scale = monitor.scale_factor();
        if !scale.is_finite() || scale <= 0.0 {
            return None;
        }
        let pos = monitor.position();
        let size = monitor.size();
        cg_rect_to_logical(CgRect {
            origin: CgPoint {
                x: pos.x as f64 / scale,
                y: pos.y as f64 / scale,
            },
            size: CgSize {
                width: size.width as f64 / scale,
                height: size.height as f64 / scale,
            },
        })
    }

    pub(super) fn read_window_state(window: &WebviewWindow) -> Option<WindowState> {
        let (tx, rx) = mpsc::sync_channel(1);
        let main = window.clone();
        window
            .run_on_main_thread(move || {
                let state = (|| {
                    let visible = main.is_visible().ok()?;
                    let minimized = main.is_minimized().ok()?;
                    let size = main.inner_size().ok()?;
                    let monitor_bounds = main
                        .current_monitor()
                        .ok()?
                        .and_then(|m| monitor_to_logical_rect(&m));
                    Some(WindowState {
                        visible,
                        minimized,
                        inner_size: (size.width, size.height),
                        monitor_bounds,
                    })
                })();
                let _ = tx.send(state);
            })
            .ok()?;
        rx.recv_timeout(Duration::from_millis(250)).ok()?
    }
}

#[cfg(target_os = "macos")]
pub(super) fn resolve_output(
    window: &tauri::WebviewWindow,
    require_mirror: bool,
) -> (Option<String>, bool) {
    let displays = native::query_displays();
    let window_state = native::read_window_state(window);
    evaluate_output(displays.as_deref(), window_state, require_mirror)
}

#[cfg(target_os = "macos")]
pub(super) fn private_output(window: &tauri::WebviewWindow) -> Privacy {
    let displays = native::query_displays();
    let window_state = native::read_window_state(window);
    privacy(displays.as_deref(), window_state, super::require_mirror())
}

#[cfg(target_os = "macos")]
pub(super) fn should_start_fullscreen() -> bool {
    let displays = native::query_displays();
    evaluate_should_start_fullscreen(displays.as_deref(), super::require_mirror())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every request for live pictures reads them again, ten times a second.
    #[cfg(target_os = "macos")]
    #[test]
    fn reading_the_displays_is_quick() {
        let start = std::time::Instant::now();
        for _ in 0..50 {
            let _ = native::query_displays();
        }
        let each = start.elapsed() / 50;
        assert!(each < std::time::Duration::from_millis(20), "{each:?}");
    }

    const BUILTIN_RECT: LogicalRect = LogicalRect {
        x: 0,
        y: 0,
        width: 1440,
        height: 900,
    };
    const EXT_RECT: LogicalRect = LogicalRect {
        x: 1440,
        y: 0,
        width: 1920,
        height: 1080,
    };

    fn display(
        id: u32,
        is_in_mirror_set: bool,
        mirrors_display: u32,
        is_builtin: bool,
        bounds: LogicalRect,
        pixels: (u32, u32),
    ) -> MacDisplay {
        MacDisplay {
            display_id: id,
            is_in_mirror_set,
            mirrors_display,
            is_builtin,
            bounds,
            pixels,
            mm: (0, 0),
            vendor: 0,
        }
    }

    fn visible_window(bounds: LogicalRect) -> WindowState {
        WindowState {
            visible: true,
            minimized: false,
            inner_size: (1280, 720),
            monitor_bounds: Some(bounds),
        }
    }

    #[test]
    fn single_desk_display_allows_desk_and_private_review() {
        let displays = [display(1, false, 0, true, BUILTIN_RECT, (2880, 1800))];
        let win = visible_window(BUILTIN_RECT);

        let (output, is_mirror) = evaluate_output(Some(&displays), Some(win), false);
        assert!(output
            .as_deref()
            .is_some_and(|s| s.starts_with("mac-desk:")));
        assert!(!is_mirror);
        assert!(evaluate_private_output(Some(&displays), Some(win), false));
        assert!(!evaluate_should_start_fullscreen(Some(&displays), false));
    }

    #[test]
    fn extended_dual_display_allows_desk_and_private_review() {
        let displays = [
            display(1, false, 0, true, BUILTIN_RECT, (2880, 1800)),
            display(2, false, 0, false, EXT_RECT, (1920, 1080)),
        ];
        let win_a = visible_window(BUILTIN_RECT);
        let win_b = visible_window(EXT_RECT);

        let (out_a, mirror_a) = evaluate_output(Some(&displays), Some(win_a), false);
        let (out_b, mirror_b) = evaluate_output(Some(&displays), Some(win_b), false);
        assert!(out_a.as_deref().is_some_and(|s| s.starts_with("mac-desk:")));
        assert!(out_b.as_deref().is_some_and(|s| s.starts_with("mac-desk:")));
        assert_ne!(out_a, out_b);
        assert!(!mirror_a);
        assert!(!mirror_b);
        assert!(evaluate_private_output(Some(&displays), Some(win_a), false));
        assert!(evaluate_private_output(Some(&displays), Some(win_b), false));
        assert!(!evaluate_should_start_fullscreen(Some(&displays), false));
    }

    #[test]
    fn mirrored_room_tv_proves_mirror_and_blocks_private_review() {
        let displays = [
            display(1, true, 0, true, BUILTIN_RECT, (1920, 1080)),
            display(2, true, 1, false, BUILTIN_RECT, (1920, 1080)),
        ];
        let win = visible_window(BUILTIN_RECT);

        let (out_normal, mirror_normal) = evaluate_output(Some(&displays), Some(win), false);
        let (out_strict, mirror_strict) = evaluate_output(Some(&displays), Some(win), true);
        assert!(out_normal
            .as_deref()
            .is_some_and(|s| s.starts_with("mac-mirror:")));
        assert!(mirror_normal);
        assert_eq!(out_normal, out_strict);
        assert!(mirror_strict);
        assert!(!evaluate_private_output(Some(&displays), Some(win), false));
        assert!(!evaluate_private_output(Some(&displays), Some(win), true));
        assert!(evaluate_should_start_fullscreen(Some(&displays), false));
    }

    #[test]
    fn external_primary_mirror_set_with_partner_proves_mirror() {
        let tv_rect = LogicalRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let displays = [
            display(20, true, 0, false, tv_rect, (1920, 1080)),
            display(1, true, 20, true, tv_rect, (1920, 1080)),
        ];
        let win = visible_window(tv_rect);

        let (out, mirror) = evaluate_output(Some(&displays), Some(win), true);
        assert!(out.as_deref().is_some_and(|s| s.starts_with("mac-mirror:")));
        assert!(mirror);
        assert!(!evaluate_private_output(Some(&displays), Some(win), false));
        assert!(evaluate_should_start_fullscreen(Some(&displays), false));
    }

    #[test]
    fn single_display_mirror_flag_without_partner_fails_closed() {
        let tv_rect = LogicalRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let displays = [display(20, true, 0, false, tv_rect, (1920, 1080))];
        let win = visible_window(tv_rect);

        assert_eq!(
            evaluate_output(Some(&displays), Some(win), false),
            (None, false)
        );
        assert_eq!(
            evaluate_output(Some(&displays), Some(win), true),
            (None, false)
        );
        assert!(!evaluate_private_output(Some(&displays), Some(win), false));
        assert!(!evaluate_should_start_fullscreen(Some(&displays), false));
    }

    #[test]
    fn require_mirror_on_desk_fails_closed_and_hints_fullscreen() {
        let displays = [display(1, false, 0, true, BUILTIN_RECT, (2880, 1800))];
        let win = visible_window(BUILTIN_RECT);

        assert_eq!(
            evaluate_output(Some(&displays), Some(win), true),
            (None, false)
        );
        assert!(!evaluate_private_output(Some(&displays), Some(win), true));
        assert!(evaluate_should_start_fullscreen(Some(&displays), true));
    }

    #[test]
    fn active_mirror_set_blocks_private_review_and_unmirrored_window_fails_closed() {
        let displays = [
            display(1, false, 0, true, BUILTIN_RECT, (2880, 1800)),
            display(2, true, 0, false, EXT_RECT, (1920, 1080)),
            display(3, true, 2, false, EXT_RECT, (1920, 1080)),
        ];
        let win_builtin = visible_window(BUILTIN_RECT);
        let win_mirrored = visible_window(EXT_RECT);

        assert!(!evaluate_private_output(
            Some(&displays),
            Some(win_builtin),
            false
        ));
        assert_eq!(
            evaluate_output(Some(&displays), Some(win_builtin), false),
            (None, false)
        );
        let (out, mirror) = evaluate_output(Some(&displays), Some(win_mirrored), true);
        assert!(out.as_deref().is_some_and(|s| s.starts_with("mac-mirror:")));
        assert!(mirror);
    }

    #[test]
    fn hidden_minimized_empty_error_or_ambiguous_topology_fails_closed() {
        let displays = [display(1, false, 0, true, BUILTIN_RECT, (2880, 1800))];
        let win = visible_window(BUILTIN_RECT);

        assert_eq!(evaluate_output(None, Some(win), false), (None, false));
        assert_eq!(evaluate_output(Some(&[]), Some(win), false), (None, false));
        assert_eq!(evaluate_output(Some(&displays), None, false), (None, false));
        assert!(!evaluate_private_output(None, Some(win), false));
        assert!(!evaluate_private_output(Some(&[]), Some(win), false));
        assert!(!evaluate_private_output(Some(&displays), None, false));
        assert!(!evaluate_should_start_fullscreen(None, false));

        for bad_window in [
            WindowState {
                visible: false,
                ..win
            },
            WindowState {
                minimized: true,
                ..win
            },
            WindowState {
                inner_size: (0, 720),
                ..win
            },
            WindowState {
                monitor_bounds: None,
                ..win
            },
            WindowState {
                monitor_bounds: Some(EXT_RECT),
                ..win
            },
        ] {
            assert_eq!(
                evaluate_output(Some(&displays), Some(bad_window), false),
                (None, false)
            );
            assert!(!evaluate_private_output(
                Some(&displays),
                Some(bad_window),
                false
            ));
        }

        let builtin_only_mirror = [display(1, true, 0, true, BUILTIN_RECT, (2880, 1800))];
        assert_eq!(
            evaluate_output(Some(&builtin_only_mirror), Some(win), false),
            (None, false)
        );
        assert!(!evaluate_private_output(
            Some(&builtin_only_mirror),
            Some(win),
            false
        ));

        let contradictory_mirror = [display(1, false, 2, false, BUILTIN_RECT, (1920, 1080))];
        assert_eq!(
            evaluate_output(Some(&contradictory_mirror), Some(win), false),
            (None, false)
        );
        assert!(!evaluate_private_output(
            Some(&contradictory_mirror),
            Some(win),
            false
        ));

        let overlapping_desk = [
            display(1, false, 0, true, BUILTIN_RECT, (2880, 1800)),
            display(2, false, 0, false, BUILTIN_RECT, (1920, 1080)),
        ];
        assert_eq!(
            evaluate_output(Some(&overlapping_desk), Some(win), false),
            (None, false)
        );
        assert!(!evaluate_private_output(
            Some(&overlapping_desk),
            Some(win),
            false
        ));
    }

    #[test]
    fn cg_rect_conversion_handles_retina_and_rejects_invalid_floats() {
        assert_eq!(
            cg_rect_to_logical(CgRect {
                origin: CgPoint { x: 0.0, y: 0.0 },
                size: CgSize {
                    width: 1440.0,
                    height: 900.0,
                },
            }),
            Some(BUILTIN_RECT)
        );
        assert!(cg_rect_to_logical(CgRect {
            origin: CgPoint {
                x: f64::NAN,
                y: 0.0
            },
            size: CgSize {
                width: 1440.0,
                height: 900.0,
            },
        })
        .is_none());
        assert!(cg_rect_to_logical(CgRect {
            origin: CgPoint { x: 0.0, y: 0.0 },
            size: CgSize {
                width: 0.0,
                height: 900.0,
            },
        })
        .is_none());
    }

    #[test]
    fn a_lone_tv_is_told_apart_from_a_monitor() {
        use crate::delay::tv_screen::tests::{MONITOR_27, TV_32, TV_55};
        let window = Some(visible_window(EXT_RECT));
        let external = |mm, vendor| MacDisplay {
            mm,
            vendor,
            ..display(2, false, 0, false, EXT_RECT, (1920, 1080))
        };
        for (mm, vendor, expected) in [
            (TV_55, 0x4c2d, Privacy::OnlyTv),
            (TV_32, 0x4c2d, Privacy::OnlyTv),
            ((0, 0), 0x4c2d, Privacy::OnlyTv),
            ((160, 90), 0x4c2d, Privacy::OnlyTv),
            // 1920 by 1080 at 72 dots per inch: macOS did not know the size.
            ((677, 381), 0x4c2d, Privacy::OnlyTv),
            (MONITOR_27, 0x4c2d, Privacy::Private),
            ((698, 393), APPLE_VENDOR, Privacy::Private),
        ] {
            assert_eq!(
                privacy(Some(&[external(mm, vendor)]), window, false),
                expected,
                "{mm:?}"
            );
        }
        let builtin = display(1, false, 0, true, BUILTIN_RECT, (2880, 1800));
        let desk = Some(visible_window(BUILTIN_RECT));
        assert_eq!(privacy(Some(&[builtin]), desk, false), Privacy::Private);
        let extended = [builtin, external(TV_55, 0x4c2d)];
        assert_eq!(privacy(Some(&extended), window, false), Privacy::Private);
        let mirrored = [
            display(1, true, 0, true, BUILTIN_RECT, (1920, 1080)),
            display(2, true, 1, false, BUILTIN_RECT, (1920, 1080)),
        ];
        assert_eq!(privacy(Some(&mirrored), desk, false), Privacy::Shared);
        assert_eq!(privacy(None, window, false), Privacy::Shared);
    }
}
