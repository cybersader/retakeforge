//! Linux Stage evidence. A desktop model is not a port, and sysfs `modes`
//! advertises capabilities, not the resolution currently scanned out.
use super::tv_screen::{Link, Privacy, Screen};
use sha2::{Digest, Sha256};
use std::{fs, os::fd::AsRawFd, path::Path, sync::mpsc, time::Duration};
use tauri::WebviewWindow;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Output {
    model: String,
    mm: (u32, u32),
    pixels: (u32, u32),
}

fn sink(edid: &[u8], modes: &str, mm: (u32, u32), pixels: (u32, u32)) -> Option<Output> {
    let base = edid.get(..128)?;
    if base[..8] != [0, 255, 255, 255, 255, 255, 255, 0]
        || base[18] != 1
        || edid.len() != (usize::from(base[126]) + 1) * 128
        || edid
            .chunks_exact(128)
            .any(|block| block.iter().copied().fold(0u8, u8::wrapping_add) != 0)
        || mm.0 == 0
        || mm.1 == 0
        || pixels.0 == 0
        || pixels.1 == 0
    {
        return None;
    }
    let active = format!("{}x{}", pixels.0, pixels.1);
    if !modes.lines().any(|mode| mode == active) {
        return None;
    }
    // EDID base dimensions are cm. Detailed timing descriptors can provide
    // the precise mm pair reported by KMS/GDK instead.
    let mut physical = mm == (u32::from(base[21]) * 10, u32::from(base[22]) * 10);
    let mut name = None;
    for d in base[54..126].chunks_exact(18) {
        if d[..5] == [0, 0, 0, 0xfc, 0] {
            let value = std::str::from_utf8(&d[5..])
                .ok()?
                .trim_end_matches([' ', '\n', '\0']);
            if value.is_empty() || !value.bytes().all(|b| (32..=126).contains(&b)) || name.is_some()
            {
                return None;
            }
            name = Some(value.to_owned());
        } else if d[..2] != [0, 0] {
            let width = u32::from(d[12]) + (u32::from(d[14] >> 4) << 8);
            let height = u32::from(d[13]) + (u32::from(d[14] & 15) << 8);
            physical |= mm == (width, height);
        }
    }
    physical.then_some(Output {
        model: name?,
        mm,
        pixels,
    })
}

fn associated(outputs: &[Output], sinks: &[(String, Output, [u8; 32])]) -> bool {
    let ([a, b], [(_, x, _), (_, y, _)]) = (outputs, sinks) else {
        return false;
    };
    sinks.iter().any(|(name, _, _)| {
        name.split_once('-')
            .is_some_and(|(_, port)| port.starts_with("HDMI-A-"))
    }) && a.pixels == b.pixels
        && ((a == x && b == y) ^ (a == y && b == x))
}

pub(super) fn require_mirror() -> bool {
    std::env::var_os("RETAKEFORGE_DVR_REQUIRE_MIRROR").as_deref() == Some(std::ffi::OsStr::new("1"))
}

// Startup is only a layout hint. Two extended displays can also match it;
// only mirror() can establish Room TV evidence.
pub(super) fn should_start_fullscreen() -> bool {
    require_mirror()
        || active_connectors().is_ok_and(|ports| should_start_fullscreen_from_connectors(&ports))
}

fn active_connectors() -> std::io::Result<Vec<String>> {
    let mut ports = Vec::new();
    for entry in fs::read_dir("/sys/class/drm")? {
        let entry = entry?;
        let name = entry.file_name();
        let Some((card, port)) = name.to_str().and_then(|s| s.split_once('-')) else {
            continue;
        };
        if card.starts_with("card")
            && fs::read_to_string(entry.path().join("enabled"))?.trim() == "enabled"
            && fs::read_to_string(entry.path().join("status"))?.trim() == "connected"
        {
            ports.push(port.to_owned());
        }
    }
    Ok(ports)
}

fn should_start_fullscreen_from_connectors(ports: &[impl AsRef<str>]) -> bool {
    ports.len() == 2
        && ports
            .iter()
            .any(|port| port.as_ref().starts_with("HDMI-A-"))
}

pub(super) fn resolve_output(
    window: &WebviewWindow,
    require_mirror: bool,
) -> (Option<String>, bool) {
    select_output(mirror(window), require_mirror, || desk_visible(window))
}

fn select_output(
    evidence: Option<String>,
    require_mirror: bool,
    desk_visible: impl FnOnce() -> bool,
) -> (Option<String>, bool) {
    if let Some(evidence) = evidence {
        return (Some(format!("hdmi-mirror:{evidence}")), true);
    }
    if require_mirror || !desk_visible() {
        return (None, false);
    }
    // Moving, resizing or toggling fullscreen keeps the same desk reader.
    // Hiding, minimizing or qualifying a mirror changes the binding and revokes it.
    (Some("desk-window:main".into()), false)
}

fn desk_visible(window: &WebviewWindow) -> bool {
    let (tx, rx) = mpsc::sync_channel(1);
    let main = window.clone();
    window
        .run_on_main_thread(move || {
            let ready = main.is_visible().ok() == Some(true)
                && main.is_minimized().ok() == Some(false)
                && main
                    .inner_size()
                    .is_ok_and(|size| size.width > 0 && size.height > 0);
            let _ = tx.send(ready);
        })
        .is_ok()
        && rx.recv_timeout(Duration::from_millis(250)) == Ok(true)
}

// Review needs affirmative evidence even outside fullscreen. A compositor can
// collapse multiple physical outputs into one logical monitor, so also require
// a consistent number of scanouts (except a single virtual desktop).
fn private_topology(current: (i32, i32), positions: &[(i32, i32)], crtcs: &[(u32, u32)]) -> bool {
    positions.iter().filter(|&&p| p == current).count() == 1
        && (positions.len() == crtcs.len() || (positions.len() == 1 && crtcs.is_empty()))
        && crtcs
            .iter()
            .enumerate()
            .all(|(i, id)| id.1 != 0 && !crtcs[..i].contains(id))
}

struct ActiveOutput {
    crtc: (u32, u32),
    screen: Screen,
}

/// `port` is the kernel's name of a connector, such as `HDMI-A-1`.
fn link(port: &str) -> Link {
    match port.rsplit_once('-').map_or(port, |(kind, _)| kind) {
        "HDMI-A" | "HDMI-B" | "Composite" | "SVIDEO" | "Component" | "DIN" | "TV" => Link::Tv,
        "DP" => Link::DisplayPort,
        "VGA" | "DVI-I" | "DVI-D" | "DVI-A" | "USB" => Link::OtherWired,
        // eDP, LVDS, DSI, DPI, Virtual, Writeback and Unknown.
        _ => Link::NotTv,
    }
}

fn active_outputs(root: &Path) -> Option<Vec<ActiveOutput>> {
    let mut outputs = Vec::new();
    for entry in fs::read_dir(root).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name().into_string().ok()?;
        let Some((card, port)) = name.split_once('-') else {
            continue;
        };
        if !card.starts_with("card") {
            continue;
        }
        let path = entry.path();
        match fs::read_to_string(path.join("enabled")).ok()?.trim() {
            "disabled" => continue,
            "enabled" if fs::read_to_string(path.join("status")).ok()?.trim() == "connected" => (),
            _ => return None,
        }
        // DRM object IDs are unique only within one graphics device.
        let device = card.strip_prefix("card")?.parse().ok()?;
        let (mm, _, crtc) = scanout(&path, card, port)?;
        outputs.push(ActiveOutput {
            crtc: (device, crtc),
            screen: Screen {
                link: link(port),
                mm,
            },
        });
    }
    Some(outputs)
}

pub(super) fn private_output(window: &WebviewWindow) -> Privacy {
    if require_mirror() {
        return Privacy::Shared;
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let main = window.clone();
    let desktop = move || {
        let size = main.inner_size().ok()?;
        if !main.is_visible().ok()?
            || main.is_minimized().ok()?
            || size.width == 0
            || size.height == 0
        {
            return None;
        }
        let current = main.current_monitor().ok()??;
        let monitors = main.available_monitors().ok()?;
        if !monitors.iter().any(|m| {
            m.name() == current.name()
                && m.position() == current.position()
                && m.size() == current.size()
                && m.scale_factor() == current.scale_factor()
        }) {
            return None;
        }
        let positions = monitors
            .iter()
            .map(|m| (m.position().x, m.position().y))
            .collect::<Vec<_>>();
        Some(((current.position().x, current.position().y), positions))
    };
    if window
        .run_on_main_thread(move || {
            let _ = tx.send(desktop());
        })
        .is_err()
    {
        return Privacy::Shared;
    }
    let Ok(Some((current, positions))) = rx.recv_timeout(Duration::from_millis(250)) else {
        return Privacy::Shared;
    };
    let Some(outputs) = active_outputs(Path::new("/sys/class/drm")) else {
        return Privacy::Shared;
    };
    let crtcs = outputs.iter().map(|o| o.crtc).collect::<Vec<_>>();
    let screens = outputs.iter().map(|o| o.screen).collect::<Vec<_>>();
    Privacy::new(private_topology(current, &positions, &crtcs), &screens)
}

pub(super) fn mirror(window: &WebviewWindow) -> Option<String> {
    let (tx, rx) = mpsc::sync_channel(1);
    let main = window.clone();
    window
        .run_on_main_thread(move || {
            let _ = tx.send(desktop(&main));
        })
        .ok()?;
    let (geometry, outputs) = rx.recv_timeout(Duration::from_millis(250)).ok()??;
    let mut sinks = Vec::new();
    for entry in fs::read_dir("/sys/class/drm").ok()? {
        let entry = entry.ok()?;
        let path = entry.path();
        let name = entry.file_name().into_string().ok()?;
        let Some((card, port)) = name.split_once('-') else {
            continue;
        };
        if !card.starts_with("card") {
            continue;
        }
        match fs::read_to_string(path.join("enabled")).ok()?.trim() {
            "disabled" => continue,
            "enabled" => (),
            _ => return None,
        }
        if sinks.len() == 2 || fs::read_to_string(path.join("status")).ok()?.trim() != "connected" {
            return None;
        }
        let edid = fs::read(path.join("edid")).ok()?;
        let modes = fs::read_to_string(path.join("modes")).ok()?;
        let (mm, pixels, _) = scanout(&path, card, port)?;
        sinks.push((
            name,
            sink(&edid, &modes, mm, pixels)?,
            Sha256::digest(edid).into(),
        ));
    }
    sinks.sort_by(|a, b| a.0.cmp(&b.0));
    associated(&outputs, &sinks).then(|| format!("{geometry}:{outputs:?}:{sinks:?}"))
}

fn desktop(window: &WebviewWindow) -> Option<(String, Vec<Output>)> {
    use std::ffi::c_void;
    use webkit2gtk::glib::object::ObjectType;
    // Tauri exposes only GDK model and geometry. Read the missing physical
    // dimensions on the same display, in Tao's GDK enumeration order.
    #[link(name = "gtk-3")]
    extern "C" {
        fn gtk_widget_get_display(widget: *mut c_void) -> *mut c_void;
    }
    #[link(name = "gdk-3")]
    extern "C" {
        fn gdk_display_get_monitor(display: *mut c_void, index: i32) -> *mut c_void;
        fn gdk_monitor_get_width_mm(monitor: *mut c_void) -> i32;
        fn gdk_monitor_get_height_mm(monitor: *mut c_void) -> i32;
    }
    if !window.is_visible().ok()? || window.is_minimized().ok()? || !window.is_fullscreen().ok()? {
        return None;
    }
    let current = window.current_monitor().ok()??;
    let monitors = window.available_monitors().ok()?;
    if monitors.len() != 2
        || window.inner_size().ok()? != *current.size()
        || !monitors.iter().any(|m| m.name() == current.name())
    {
        return None;
    }
    let gtk = window.gtk_window().ok()?;
    let mut outputs = Vec::new();
    for (i, m) in monitors.iter().enumerate() {
        if m.position() != current.position()
            || m.size() != current.size()
            || m.scale_factor() != current.scale_factor()
        {
            return None;
        }
        // SAFETY: all calls run synchronously on the GTK thread. The live GTK
        // window owns the display reference; GDK owns its borrowed monitors.
        let mm = unsafe {
            let display = gtk_widget_get_display(gtk.as_ptr().cast());
            if display.is_null() {
                return None;
            }
            let monitor = gdk_display_get_monitor(display, i as i32);
            if monitor.is_null() {
                return None;
            }
            (
                gdk_monitor_get_width_mm(monitor).try_into().ok()?,
                gdk_monitor_get_height_mm(monitor).try_into().ok()?,
            )
        };
        outputs.push(Output {
            model: m.name()?.clone(),
            mm,
            pixels: (m.size().width, m.size().height),
        });
    }
    Some((format!("{current:?}"), outputs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crtc_ids_are_scoped_to_the_drm_card() {
        let positions = [(0, 0), (1920, 0)];
        assert!(private_topology(
            positions[0],
            &positions,
            &[(0, 31), (1, 31)]
        ));
        assert!(!private_topology(
            positions[0],
            &positions,
            &[(0, 31), (0, 31)]
        ));
    }

    #[test]
    fn only_a_connector_that_carries_a_tv_can_close_the_clips() {
        use crate::delay::tv_screen::tests::{MONITOR_27, TV_32, TV_55};
        for (port, mm, tv) in [
            ("HDMI-A-1", TV_55, true),
            ("HDMI-A-2", TV_32, true),
            ("HDMI-B-1", (0, 0), true),
            ("HDMI-A-1", MONITOR_27, false),
            ("HDMI-A-1", (160, 90), true),
            ("Composite-1", (0, 0), true),
            ("DP-3", TV_32, false),
            ("DP-3", TV_55, true),
            ("VGA-1", (0, 0), false),
            ("eDP-1", TV_55, false),
            ("Virtual-1", (0, 0), false),
            ("Unknown-1", TV_55, false),
            ("", TV_55, false),
        ] {
            let screen = Screen {
                link: link(port),
                mm,
            };
            assert_eq!(
                Privacy::new(true, &[screen]) == Privacy::OnlyTv,
                tv,
                "{port} {mm:?}"
            );
        }
        // A virtual machine without any connector stays private.
        assert_eq!(Privacy::new(true, &[]), Privacy::Private);
    }

    #[test]
    fn private_review_rejects_logical_and_hardware_clones_even_windowed() {
        let a = (0, 0);
        let b = (1920, 0);
        assert!(private_topology(a, &[a], &[]));
        assert!(private_topology(a, &[a], &[(0, 1)]));
        assert!(private_topology(a, &[a, b], &[(0, 1), (0, 2)]));
        assert!(!private_topology(a, &[b], &[(0, 1)]));
        assert!(!private_topology(a, &[a, a], &[(0, 1), (0, 2)]));
        assert!(!private_topology(a, &[a, b], &[(0, 1), (0, 1)]));
        assert!(!private_topology(a, &[a], &[(0, 1), (0, 2)]));
        assert!(!private_topology(a, &[a], &[(0, 0)]));
        let root = tempfile::tempdir().unwrap();
        let port = root.path().join("card0-HDMI-A-1");
        assert!(active_outputs(&port).is_none());
        fs::create_dir(&port).unwrap();
        fs::write(port.join("enabled"), "enabled").unwrap();
        assert!(active_outputs(root.path()).is_none());
        fs::write(port.join("status"), "connected").unwrap();
        assert!(active_outputs(root.path()).is_none());
    }

    #[test]
    fn only_non_strict_visible_desks_can_start_without_mirror_evidence() {
        for strict in [false, true] {
            assert_eq!(
                select_output(Some("proof".into()), strict, || panic!()),
                (Some("hdmi-mirror:proof".into()), true)
            );
        }
        assert_eq!(select_output(None, true, || true), (None, false));
        assert_eq!(select_output(None, false, || false), (None, false));
        assert_eq!(
            select_output(None, false, || true),
            (Some("desk-window:main".into()), false)
        );
    }

    #[test]
    fn fullscreen_hint_requires_exactly_two_active_ports_including_hdmi_a() {
        let hint = |ports: &[&str]| should_start_fullscreen_from_connectors(ports);
        assert!(!hint(&[]));
        assert!(!hint(&["eDP-1"]));
        assert!(!hint(&["HDMI-A-1"]));
        assert!(!hint(&["DP-1", "HDMI-B-1"]));
        assert!(!hint(&["DP-2", "DP-3", "HDMI-A-1"]));
        assert!(hint(&["eDP-1", "HDMI-A-1"]));
        assert!(hint(&["HDMI-A-2", "DP-3"]));
    }

    fn edid(name: &[u8]) -> [u8; 128] {
        let mut b = [0; 128];
        b[1..7].fill(255);
        b[18] = 1;
        b[21..23].copy_from_slice(&[52, 29]);
        b[54] = 1;
        b[66..69].copy_from_slice(&[7, 36, 0x21]); // 519 x 292 mm detailed timing
        b[75] = 0xfc;
        b[77..77 + name.len()].copy_from_slice(name);
        b[127] = b.iter().copied().fold(0u8, u8::wrapping_sub);
        b
    }

    #[test]
    fn mirror_needs_unique_physical_edid_and_active_mode_matches() {
        let modes = "3840x2160\n1920x1080\n";
        let pixels = (1920, 1080);
        let tv = Output {
            model: "TV".into(),
            mm: (519, 292),
            pixels,
        };
        let desk = Output {
            model: "Desk".into(),
            mm: (520, 290),
            pixels,
        };
        let outputs = [desk.clone(), tv.clone()];
        let mut sinks = [
            (
                "card0-HDMI-A-1".into(),
                sink(&edid(b"TV\n"), modes, tv.mm, pixels).unwrap(),
                [1; 32],
            ),
            (
                "card0-eDP-1".into(),
                sink(&edid(b"Desk"), modes, desk.mm, pixels).unwrap(),
                [2; 32],
            ),
        ];
        assert!(associated(&outputs, &sinks));
        sinks[0].1.pixels = (3840, 2160); // The requested resolution is advertised but not active.
        assert!(!associated(&outputs, &sinks));
        sinks[0].1.pixels = pixels;
        assert!(!associated(&outputs[..1], &sinks));
        for wrong in [
            Output {
                mm: (0, 0),
                ..tv.clone()
            },
            Output {
                model: "HDMI-A-1".into(),
                ..tv.clone()
            },
            Output {
                mm: (520, 290),
                ..tv.clone()
            },
            Output {
                pixels: (3840, 2160),
                ..tv.clone()
            },
        ] {
            assert!(!associated(&[desk.clone(), wrong], &sinks));
        }
        sinks[0].0 = "card0-DP-1".into();
        assert!(!associated(&outputs, &sinks));
        sinks[0].0 = "card0-HDMI-A-1".into();
        sinks[1].1 = tv.clone();
        assert!(!associated(&[tv.clone(), tv], &sinks));
    }

    #[test]
    fn missing_mode_or_invalid_edid_never_qualifies() {
        let mut b = edid(b"TV");
        let valid = |bytes: &[u8], modes, pixels| sink(bytes, modes, (519, 292), pixels).is_some();
        let mode = "1920x1080";
        let pixels = (1920, 1080);
        assert!(!valid(&b, "", pixels));
        assert!(!valid(&b, mode, (0, 0)));
        assert!(!valid(&b, mode, (1280, 720)));
        assert!(!valid(&b[..127], mode, pixels));
        assert!(!valid(&edid(b""), mode, pixels));
        b[77] ^= 1;
        assert!(!valid(&b, mode, pixels));
    }
}

// Linux UAPI drm_mode.h. Only GET requests; a one-mode scratch buffer avoids
// the forced connector probe associated with count_modes=0. Never set a mode.
#[repr(C)]
#[derive(Default)]
struct Mode {
    clock: u32,
    horizontal: [u16; 5],
    vertical: [u16; 5],
    refresh_flags_type: [u32; 3],
    name: [u8; 32],
}
#[repr(C)]
#[derive(Default)]
struct Connector {
    encoders: u64,
    modes: u64,
    props: u64,
    values: u64,
    count_modes: u32,
    count_props: u32,
    count_encoders: u32,
    encoder_id: u32,
    id: u32,
    kind: u32,
    number: u32,
    connection: u32,
    width_mm: u32,
    height_mm: u32,
    subpixel: u32,
    pad: u32,
}
#[repr(C)]
#[derive(Default)]
struct Encoder {
    id: u32,
    kind: u32,
    crtc_id: u32,
    possible_crtcs: u32,
    possible_clones: u32,
}
#[repr(C)]
#[derive(Default)]
struct Crtc {
    connectors: u64,
    count: u32,
    id: u32,
    fb: u32,
    x: u32,
    y: u32,
    gamma_size: u32,
    valid: u32,
    mode: Mode,
}

fn scanout(path: &Path, card: &str, port: &str) -> Option<((u32, u32), (u32, u32), u32)> {
    let device = fs::File::open(Path::new("/dev/dri").join(card)).ok()?;
    let fd = device.as_raw_fd();
    let mut scratch = Mode::default();
    let mut c = Connector {
        id: fs::read_to_string(path.join("connector_id"))
            .ok()?
            .trim()
            .parse()
            .ok()?,
        count_modes: 1,
        modes: std::ptr::addr_of_mut!(scratch) as u64,
        ..Default::default()
    };
    let drm = u32::from(b'd');
    // SAFETY: ioctl sizes and writable structs match the kernel ABI. The only
    // non-null array pointer has one live Mode for the duration of the call.
    unsafe {
        if libc::ioctl(fd, libc::_IOWR::<Connector>(drm, 0xa7), &mut c) != 0
            || c.connection != 1
            || c.encoder_id == 0
            || (port.starts_with("HDMI-A-")
                && (c.kind != 11 || port != format!("HDMI-A-{}", c.number)))
        {
            return None;
        }
        let mut encoder = Encoder {
            id: c.encoder_id,
            ..Default::default()
        };
        if libc::ioctl(fd, libc::_IOWR::<Encoder>(drm, 0xa6), &mut encoder) != 0
            || encoder.crtc_id == 0
        {
            return None;
        }
        let mut crtc = Crtc {
            id: encoder.crtc_id,
            ..Default::default()
        };
        if libc::ioctl(fd, libc::_IOWR::<Crtc>(drm, 0xa1), &mut crtc) != 0 || crtc.valid != 1 {
            return None;
        }
        Some((
            (c.width_mm, c.height_mm),
            (crtc.mode.horizontal[0].into(), crtc.mode.vertical[0].into()),
            crtc.id,
        ))
    }
}
