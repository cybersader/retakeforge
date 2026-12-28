use super::tv_screen::{Link, Privacy, Screen};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
const OUTPUT_TECH_OTHER: u32 = 0xFFFF_FFFF;
const OUTPUT_TECH_HD15: u32 = 0;
const OUTPUT_TECH_SVIDEO: u32 = 1;
const OUTPUT_TECH_COMPOSITE_VIDEO: u32 = 2;
const OUTPUT_TECH_COMPONENT_VIDEO: u32 = 3;
const OUTPUT_TECH_DVI: u32 = 4;
pub(crate) const OUTPUT_TECH_HDMI: u32 = 5;
const OUTPUT_TECH_LVDS: u32 = 6;
const OUTPUT_TECH_D_JPN: u32 = 8;
const OUTPUT_TECH_SDI: u32 = 9;
pub(crate) const OUTPUT_TECH_DISPLAYPORT_EXTERNAL: u32 = 10;
const OUTPUT_TECH_DISPLAYPORT_EMBEDDED: u32 = 11;
const OUTPUT_TECH_UDI_EXTERNAL: u32 = 12;
const OUTPUT_TECH_UDI_EMBEDDED: u32 = 13;
const OUTPUT_TECH_SDTV_DONGLE: u32 = 14;
const OUTPUT_TECH_MIRACAST: u32 = 15;
const OUTPUT_TECH_INDIRECT_WIRED: u32 = 16;
#[cfg(test)]
const OUTPUT_TECH_INDIRECT_VIRTUAL: u32 = 17;
pub(crate) const OUTPUT_TECH_DISPLAYPORT_USB_TUNNEL: u32 = 18;
const OUTPUT_TECH_INTERNAL: u32 = 0x8000_0000;

const DISPLAYCONFIG_PATH_ACTIVE: u32 = 0x0000_0001;
const DISPLAYCONFIG_PATH_MODE_IDX_INVALID: u32 = 0xFFFF_FFFF;
const DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE: u32 = 1;
const DISPLAYCONFIG_MODE_INFO_TYPE_TARGET: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Luid {
    pub low_part: u32,
    pub high_part: i32,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct DisplayConfigRational {
    numerator: u32,
    denominator: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct DisplayConfig2DRegion {
    cx: u32,
    cy: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct PointL {
    x: i32,
    y: i32,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct RectL {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct DisplayConfigPathSourceInfo {
    adapter_id: Luid,
    id: u32,
    mode_info_idx: u32,
    status_flags: u32,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct DisplayConfigPathTargetInfo {
    adapter_id: Luid,
    id: u32,
    mode_info_idx: u32,
    output_technology: u32,
    rotation: u32,
    scaling: u32,
    refresh_rate: DisplayConfigRational,
    scan_line_ordering: u32,
    target_available: i32,
    status_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct DisplayConfigPathInfo {
    source_info: DisplayConfigPathSourceInfo,
    target_info: DisplayConfigPathTargetInfo,
    flags: u32,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct DisplayConfigVideoSignalInfo {
    pixel_rate: u64,
    h_sync_freq: DisplayConfigRational,
    v_sync_freq: DisplayConfigRational,
    active_size: DisplayConfig2DRegion,
    total_size: DisplayConfig2DRegion,
    video_standard: u32,
    scan_line_ordering: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct DisplayConfigTargetMode {
    target_video_signal_info: DisplayConfigVideoSignalInfo,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct DisplayConfigSourceMode {
    width: u32,
    height: u32,
    pixel_format: u32,
    position: PointL,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct DisplayConfigDesktopImageInfo {
    path_source_size: PointL,
    desktop_image_region: RectL,
    desktop_image_clip: RectL,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
union DisplayConfigModeInfoUnion {
    target_mode: DisplayConfigTargetMode,
    source_mode: DisplayConfigSourceMode,
    desktop_image_info: DisplayConfigDesktopImageInfo,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DisplayConfigModeInfo {
    info_type: u32,
    id: u32,
    adapter_id: Luid,
    mode: DisplayConfigModeInfoUnion,
}

impl Default for DisplayConfigModeInfo {
    fn default() -> Self {
        Self {
            info_type: 0,
            id: 0,
            adapter_id: Luid::default(),
            mode: DisplayConfigModeInfoUnion {
                target_mode: DisplayConfigTargetMode::default(),
            },
        }
    }
}

const _: () = {
    assert!(std::mem::size_of::<Luid>() == 8);
    assert!(std::mem::size_of::<DisplayConfigRational>() == 8);
    assert!(std::mem::size_of::<DisplayConfigPathSourceInfo>() == 20);
    assert!(std::mem::size_of::<DisplayConfigPathTargetInfo>() == 48);
    assert!(std::mem::size_of::<DisplayConfigPathInfo>() == 72);
    assert!(std::mem::align_of::<DisplayConfigPathInfo>() == 4);
    assert!(std::mem::offset_of!(DisplayConfigPathInfo, source_info) == 0);
    assert!(std::mem::offset_of!(DisplayConfigPathInfo, target_info) == 20);
    assert!(std::mem::offset_of!(DisplayConfigPathInfo, flags) == 68);
    assert!(std::mem::size_of::<DisplayConfigVideoSignalInfo>() == 48);
    assert!(std::mem::size_of::<DisplayConfigTargetMode>() == 48);
    assert!(std::mem::size_of::<DisplayConfigSourceMode>() == 20);
    assert!(std::mem::size_of::<DisplayConfigDesktopImageInfo>() == 40);
    assert!(std::mem::size_of::<DisplayConfigModeInfo>() == 64);
    assert!(std::mem::align_of::<DisplayConfigModeInfo>() == 8);
    assert!(std::mem::offset_of!(DisplayConfigModeInfo, info_type) == 0);
    assert!(std::mem::offset_of!(DisplayConfigModeInfo, id) == 4);
    assert!(std::mem::offset_of!(DisplayConfigModeInfo, adapter_id) == 8);
    assert!(std::mem::offset_of!(DisplayConfigModeInfo, mode) == 16);
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct DisplayRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct WindowsDisplayPath {
    pub adapter_luid: Luid,
    pub source_id: u32,
    pub target_id: u32,
    pub output_technology: u32,
    pub resolution: (u32, u32),
    pub monitor_rect: DisplayRect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WindowState {
    pub visible: bool,
    pub minimized: bool,
    pub inner_size: (u32, u32),
    pub current_monitor: Option<DisplayRect>,
}

pub(crate) fn is_external_tv_technology(tech: u32) -> bool {
    matches!(
        tech,
        OUTPUT_TECH_HDMI | OUTPUT_TECH_DISPLAYPORT_EXTERNAL | OUTPUT_TECH_DISPLAYPORT_USB_TUNNEL
    )
}

fn extract_active_paths(
    paths: &[DisplayConfigPathInfo],
    modes: &[DisplayConfigModeInfo],
) -> Option<Vec<WindowsDisplayPath>> {
    let mut active = Vec::new();
    for path in paths {
        if (path.flags & DISPLAYCONFIG_PATH_ACTIVE) == 0 {
            continue;
        }
        if path.target_info.target_available == 0 {
            return None;
        }
        let src_idx = path.source_info.mode_info_idx;
        if src_idx == DISPLAYCONFIG_PATH_MODE_IDX_INVALID {
            return None;
        }
        let src_entry = modes.get(src_idx as usize)?;
        if src_entry.info_type != DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE
            || src_entry.id != path.source_info.id
            || src_entry.adapter_id != path.source_info.adapter_id
        {
            return None;
        }
        // SAFETY: `info_type == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE` guarantees the
        // `source_mode` union field was initialized by `QueryDisplayConfig`.
        let src_mode = unsafe { src_entry.mode.source_mode };
        if src_mode.width == 0 || src_mode.height == 0 {
            return None;
        }
        let monitor_rect = DisplayRect {
            x: src_mode.position.x,
            y: src_mode.position.y,
            width: src_mode.width,
            height: src_mode.height,
        };
        let mut resolution = (src_mode.width, src_mode.height);
        let tgt_idx = path.target_info.mode_info_idx;
        if tgt_idx != DISPLAYCONFIG_PATH_MODE_IDX_INVALID {
            let tgt_entry = modes.get(tgt_idx as usize)?;
            if tgt_entry.info_type != DISPLAYCONFIG_MODE_INFO_TYPE_TARGET
                || tgt_entry.id != path.target_info.id
                || tgt_entry.adapter_id != path.target_info.adapter_id
            {
                return None;
            }
            // SAFETY: `info_type == DISPLAYCONFIG_MODE_INFO_TYPE_TARGET` guarantees the
            // `target_mode` union field was initialized by `QueryDisplayConfig`.
            let active_size = unsafe {
                tgt_entry
                    .mode
                    .target_mode
                    .target_video_signal_info
                    .active_size
            };
            if active_size.cx > 0 && active_size.cy > 0 {
                resolution = (active_size.cx, active_size.cy);
            }
        }
        active.push(WindowsDisplayPath {
            adapter_luid: path.source_info.adapter_id,
            source_id: path.source_info.id,
            target_id: path.target_info.id,
            output_technology: path.target_info.output_technology,
            resolution,
            monitor_rect,
        });
    }
    (!active.is_empty()).then_some(active)
}

fn validate_groups(
    paths: &[WindowsDisplayPath],
) -> Option<BTreeMap<(Luid, u32), Vec<WindowsDisplayPath>>> {
    if paths.is_empty() {
        return None;
    }
    let mut groups: BTreeMap<(Luid, u32), Vec<WindowsDisplayPath>> = BTreeMap::new();
    for &path in paths {
        if path.resolution.0 == 0
            || path.resolution.1 == 0
            || path.monitor_rect.width == 0
            || path.monitor_rect.height == 0
        {
            return None;
        }
        groups
            .entry((path.adapter_luid, path.source_id))
            .or_default()
            .push(path);
    }
    for group in groups.values_mut() {
        group.sort();
        let expected_rect = group[0].monitor_rect;
        if group.iter().any(|p| p.monitor_rect != expected_rect) {
            return None;
        }
        if group.windows(2).any(|w| w[0].target_id == w[1].target_id) {
            return None;
        }
    }
    Some(groups)
}

fn fingerprint_paths(paths: &[WindowsDisplayPath]) -> String {
    let mut sorted = paths.to_vec();
    sorted.sort();
    let mut hasher = Sha256::new();
    for path in sorted {
        hasher.update(path.adapter_luid.low_part.to_le_bytes());
        hasher.update(path.adapter_luid.high_part.to_le_bytes());
        hasher.update(path.source_id.to_le_bytes());
        hasher.update(path.target_id.to_le_bytes());
        hasher.update(path.output_technology.to_le_bytes());
        hasher.update(path.resolution.0.to_le_bytes());
        hasher.update(path.resolution.1.to_le_bytes());
        hasher.update(path.monitor_rect.x.to_le_bytes());
        hasher.update(path.monitor_rect.y.to_le_bytes());
        hasher.update(path.monitor_rect.width.to_le_bytes());
        hasher.update(path.monitor_rect.height.to_le_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn window_ready(window: Option<WindowState>) -> Option<DisplayRect> {
    let window = window?;
    if !window.visible || window.minimized || window.inner_size.0 == 0 || window.inner_size.1 == 0 {
        return None;
    }
    let rect = window.current_monitor?;
    (rect.width > 0 && rect.height > 0).then_some(rect)
}

pub(crate) fn evaluate_output(
    paths: Option<&[WindowsDisplayPath]>,
    window: Option<WindowState>,
    require_mirror: bool,
) -> (Option<String>, bool) {
    let Some(groups) = paths.and_then(validate_groups) else {
        return (None, false);
    };
    let Some(win_rect) = window_ready(window) else {
        return (None, false);
    };
    let matching: Vec<&Vec<WindowsDisplayPath>> = groups
        .values()
        .filter(|g| g[0].monitor_rect == win_rect)
        .collect();
    if matching.len() != 1 {
        return (None, false);
    }
    let matched = matching[0];
    if matched.len() >= 2 {
        if matched
            .iter()
            .any(|p| is_external_tv_technology(p.output_technology))
        {
            return (
                Some(format!("win-mirror:{}", fingerprint_paths(matched))),
                true,
            );
        }
        return (None, false);
    }
    if require_mirror {
        return (None, false);
    }
    let origin = (win_rect.x, win_rect.y);
    if groups
        .values()
        .filter(|g| (g[0].monitor_rect.x, g[0].monitor_rect.y) == origin)
        .count()
        != 1
    {
        return (None, false);
    }
    (
        Some(format!("win-desk:{}", fingerprint_paths(matched))),
        false,
    )
}

pub(crate) fn evaluate_private_output(
    paths: Option<&[WindowsDisplayPath]>,
    window: Option<WindowState>,
    require_mirror: bool,
) -> bool {
    if require_mirror {
        return false;
    }
    let Some(groups) = paths.and_then(validate_groups) else {
        return false;
    };
    let Some(win_rect) = window_ready(window) else {
        return false;
    };
    if groups.values().any(|g| g.len() > 1) {
        return false;
    }
    let mut origins = BTreeSet::new();
    for group in groups.values() {
        let origin = (group[0].monitor_rect.x, group[0].monitor_rect.y);
        if !origins.insert(origin) {
            return false;
        }
    }
    groups
        .values()
        .filter(|g| g[0].monitor_rect == win_rect)
        .count()
        == 1
}

fn link(tech: u32) -> Link {
    match tech {
        OUTPUT_TECH_HDMI
        | OUTPUT_TECH_SVIDEO
        | OUTPUT_TECH_COMPOSITE_VIDEO
        | OUTPUT_TECH_COMPONENT_VIDEO
        | OUTPUT_TECH_D_JPN
        | OUTPUT_TECH_SDI
        | OUTPUT_TECH_SDTV_DONGLE
        | OUTPUT_TECH_MIRACAST => Link::Tv,
        OUTPUT_TECH_DISPLAYPORT_EXTERNAL | OUTPUT_TECH_DISPLAYPORT_USB_TUNNEL => Link::DisplayPort,
        OUTPUT_TECH_HD15
        | OUTPUT_TECH_DVI
        | OUTPUT_TECH_UDI_EXTERNAL
        | OUTPUT_TECH_INDIRECT_WIRED => Link::OtherWired,
        OUTPUT_TECH_INTERNAL
        | OUTPUT_TECH_LVDS
        | OUTPUT_TECH_DISPLAYPORT_EMBEDDED
        | OUTPUT_TECH_UDI_EMBEDDED => Link::NotTv,
        // Virtual screens and everything that Windows cannot name.
        _ => Link::NotTv,
    }
}

/// `size` answers in millimetres. It is asked only when there is a single screen.
fn privacy(
    paths: Option<&[WindowsDisplayPath]>,
    window: Option<WindowState>,
    require_mirror: bool,
    size: impl FnOnce(&WindowsDisplayPath) -> (u32, u32),
) -> Privacy {
    let unmirrored = evaluate_private_output(paths, window, require_mirror);
    let screens = match paths {
        Some([only]) if unmirrored => vec![Screen {
            link: link(only.output_technology),
            mm: size(only),
        }],
        _ => Vec::new(),
    };
    Privacy::new(unmirrored, &screens)
}

/// Where Windows keeps the data block of the monitor behind a device path such as
/// `\\\\?\\DISPLAY#GSM59F1#5&2a&0&UID4352#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}`.
fn edid_key(device_path: &str) -> Option<String> {
    let mut parts = device_path.strip_prefix(r"\\?\")?.split('#');
    let (bus, model, instance) = (parts.next()?, parts.next()?, parts.next()?);
    if !bus.eq_ignore_ascii_case("DISPLAY")
        || [model, instance]
            .iter()
            .any(|p| p.is_empty() || p.contains(['\\', '/']))
    {
        return None;
    }
    Some(format!(
        r"SYSTEM\CurrentControlSet\Enum\DISPLAY\{model}\{instance}\Device Parameters"
    ))
}

pub(crate) fn evaluate_should_start_fullscreen(
    paths: Option<&[WindowsDisplayPath]>,
    require_mirror: bool,
) -> bool {
    if require_mirror {
        return true;
    }
    let Some(groups) = paths.and_then(validate_groups) else {
        return false;
    };
    groups.values().any(|group| {
        group.len() >= 2
            && group
                .iter()
                .any(|p| is_external_tv_technology(p.output_technology))
    })
}

#[cfg(target_os = "windows")]
mod native {
    use super::*;
    use std::{ffi::c_void, sync::mpsc, time::Duration};
    use tauri::WebviewWindow;

    const QDC_ONLY_ACTIVE_PATHS: u32 = 0x0000_0002;
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
    const MAX_QUERY_ATTEMPTS: usize = 3;
    const MAX_PATHS: usize = 256;
    const MAX_MODES: usize = 1024;

    #[link(name = "user32")]
    extern "system" {
        fn GetDisplayConfigBufferSizes(
            flags: u32,
            num_path_array_elements: *mut u32,
            num_mode_info_array_elements: *mut u32,
        ) -> i32;
        fn QueryDisplayConfig(
            flags: u32,
            num_path_array_elements: *mut u32,
            path_array: *mut DisplayConfigPathInfo,
            num_mode_info_array_elements: *mut u32,
            mode_info_array: *mut DisplayConfigModeInfo,
            current_topology_id: *mut u32,
        ) -> i32;
        fn DisplayConfigGetDeviceInfo(packet: *mut TargetDeviceName) -> i32;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            key: *mut c_void,
            sub_key: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            bytes: *mut u32,
        ) -> i32;
    }

    const DEVICE_INFO_GET_TARGET_NAME: u32 = 2;
    const RRF_RT_REG_BINARY: u32 = 8;
    const MAX_EDID_BYTES: usize = 4096;

    /// DISPLAYCONFIG_TARGET_DEVICE_NAME, starting with its DISPLAYCONFIG_DEVICE_INFO_HEADER.
    #[repr(C)]
    struct TargetDeviceName {
        kind: u32,
        size: u32,
        adapter_id: Luid,
        id: u32,
        flags: u32,
        output_technology: u32,
        manufacturer: u16,
        product: u16,
        connector: u32,
        friendly_name: [u16; 64],
        device_path: [u16; 128],
    }
    const _: () = assert!(std::mem::size_of::<TargetDeviceName>() == 420);

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// (0, 0) if Windows does not have the data block of this monitor.
    pub(super) fn physical_mm(path: &WindowsDisplayPath) -> (u32, u32) {
        read_edid(path).map_or((0, 0), |edid| crate::delay::tv_screen::edid_mm(&edid))
    }

    fn read_edid(path: &WindowsDisplayPath) -> Option<Vec<u8>> {
        let mut name = TargetDeviceName {
            kind: DEVICE_INFO_GET_TARGET_NAME,
            size: std::mem::size_of::<TargetDeviceName>() as u32,
            adapter_id: path.adapter_luid,
            id: path.target_id,
            flags: 0,
            output_technology: 0,
            manufacturer: 0,
            product: 0,
            connector: 0,
            friendly_name: [0; 64],
            device_path: [0; 128],
        };
        // SAFETY: the packet is writable, has the Win32 layout asserted above and states its size.
        if unsafe { DisplayConfigGetDeviceInfo(&mut name) } != ERROR_SUCCESS {
            return None;
        }
        let end = name.device_path.iter().position(|&c| c == 0)?;
        let key = wide(&edid_key(
            &String::from_utf16(&name.device_path[..end]).ok()?,
        )?);
        let value = wide("EDID");
        let mut data = vec![0u8; MAX_EDID_BYTES];
        let mut bytes = MAX_EDID_BYTES as u32;
        // HKEY_LOCAL_MACHINE is a predefined, sign-extended handle that is never closed.
        let machine = 0x8000_0002_u32 as i32 as isize as *mut c_void;
        // SAFETY: both strings end with a zero, and `data` holds the `bytes` it is said to hold.
        let rc = unsafe {
            RegGetValueW(
                machine,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_BINARY,
                std::ptr::null_mut(),
                data.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if rc != ERROR_SUCCESS {
            return None;
        }
        data.truncate(bytes as usize);
        Some(data)
    }

    pub(super) fn query_active_paths() -> Option<Vec<WindowsDisplayPath>> {
        for _ in 0..MAX_QUERY_ATTEMPTS {
            let mut path_count: u32 = 0;
            let mut mode_count: u32 = 0;
            // SAFETY: out-pointers are valid stack integers; flags request read-only active paths.
            let size_rc = unsafe {
                GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
            };
            if size_rc != ERROR_SUCCESS
                || path_count == 0
                || mode_count == 0
                || (path_count as usize) > MAX_PATHS
                || (mode_count as usize) > MAX_MODES
            {
                return None;
            }
            let mut paths = vec![DisplayConfigPathInfo::default(); path_count as usize];
            let mut modes = vec![DisplayConfigModeInfo::default(); mode_count as usize];
            // SAFETY: `paths` and `modes` match `path_count`/`mode_count` and match Win32 ABI
            // sizes asserted at compile time; `current_topology_id` must be null for
            // `QDC_ONLY_ACTIVE_PATHS`.
            let rc = unsafe {
                QueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &mut path_count,
                    paths.as_mut_ptr(),
                    &mut mode_count,
                    modes.as_mut_ptr(),
                    std::ptr::null_mut(),
                )
            };
            if rc == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            if rc != ERROR_SUCCESS
                || (path_count as usize) > paths.len()
                || (mode_count as usize) > modes.len()
            {
                return None;
            }
            paths.truncate(path_count as usize);
            modes.truncate(mode_count as usize);
            return extract_active_paths(&paths, &modes);
        }
        None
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
                    let current_monitor = main.current_monitor().ok()?.map(|m| DisplayRect {
                        x: m.position().x,
                        y: m.position().y,
                        width: m.size().width,
                        height: m.size().height,
                    });
                    Some(WindowState {
                        visible,
                        minimized,
                        inner_size: (size.width, size.height),
                        current_monitor,
                    })
                })();
                let _ = tx.send(state);
            })
            .ok()?;
        rx.recv_timeout(Duration::from_millis(250)).ok()?
    }
}

#[cfg(target_os = "windows")]
pub(super) fn resolve_output(
    window: &tauri::WebviewWindow,
    require_mirror: bool,
) -> (Option<String>, bool) {
    let paths = native::query_active_paths();
    let window_state = native::read_window_state(window);
    evaluate_output(paths.as_deref(), window_state, require_mirror)
}

#[cfg(target_os = "windows")]
pub(super) fn private_output(window: &tauri::WebviewWindow) -> Privacy {
    let paths = native::query_active_paths();
    let window_state = native::read_window_state(window);
    privacy(
        paths.as_deref(),
        window_state,
        super::require_mirror(),
        native::physical_mm,
    )
}

#[cfg(target_os = "windows")]
pub(super) fn should_start_fullscreen() -> bool {
    let paths = native::query_active_paths();
    evaluate_should_start_fullscreen(paths.as_deref(), super::require_mirror())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every request for live pictures reads them again, ten times a second.
    #[cfg(target_os = "windows")]
    #[test]
    fn reading_the_displays_is_quick() {
        let start = std::time::Instant::now();
        for _ in 0..50 {
            let _ = native::query_active_paths();
        }
        let each = start.elapsed() / 50;
        assert!(each < std::time::Duration::from_millis(20), "{each:?}");
    }

    const PRIMARY_RECT: DisplayRect = DisplayRect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    };
    const SECOND_RECT: DisplayRect = DisplayRect {
        x: 1920,
        y: 0,
        width: 2560,
        height: 1440,
    };

    fn luid(low: u32) -> Luid {
        Luid {
            low_part: low,
            high_part: 0,
        }
    }

    fn path(
        adapter: u32,
        source_id: u32,
        target_id: u32,
        tech: u32,
        rect: DisplayRect,
    ) -> WindowsDisplayPath {
        WindowsDisplayPath {
            adapter_luid: luid(adapter),
            source_id,
            target_id,
            output_technology: tech,
            resolution: (rect.width, rect.height),
            monitor_rect: rect,
        }
    }

    fn visible_window(rect: DisplayRect) -> WindowState {
        WindowState {
            visible: true,
            minimized: false,
            inner_size: (1280, 720),
            current_monitor: Some(rect),
        }
    }

    #[test]
    fn single_desk_display_allows_desk_and_private_review() {
        let paths = [path(1, 0, 100, OUTPUT_TECH_INTERNAL, PRIMARY_RECT)];
        let win = visible_window(PRIMARY_RECT);

        let (output, mirror) = evaluate_output(Some(&paths), Some(win), false);
        assert!(output
            .as_deref()
            .is_some_and(|s| s.starts_with("win-desk:")));
        assert!(!mirror);
        assert!(evaluate_private_output(Some(&paths), Some(win), false));
        assert!(!evaluate_should_start_fullscreen(Some(&paths), false));
    }

    #[test]
    fn extended_dual_display_allows_desk_and_private_review() {
        let paths = [
            path(1, 0, 100, OUTPUT_TECH_INTERNAL, PRIMARY_RECT),
            path(1, 1, 200, OUTPUT_TECH_HDMI, SECOND_RECT),
        ];
        let win_primary = visible_window(PRIMARY_RECT);
        let win_second = visible_window(SECOND_RECT);

        let (out_a, mirror_a) = evaluate_output(Some(&paths), Some(win_primary), false);
        let (out_b, mirror_b) = evaluate_output(Some(&paths), Some(win_second), false);
        assert!(out_a.as_deref().is_some_and(|s| s.starts_with("win-desk:")));
        assert!(out_b.as_deref().is_some_and(|s| s.starts_with("win-desk:")));
        assert_ne!(out_a, out_b);
        assert!(!mirror_a);
        assert!(!mirror_b);
        assert!(evaluate_private_output(
            Some(&paths),
            Some(win_primary),
            false
        ));
        assert!(evaluate_private_output(
            Some(&paths),
            Some(win_second),
            false
        ));
        assert!(!evaluate_should_start_fullscreen(Some(&paths), false));
    }

    #[test]
    fn cloned_hdmi_room_tv_proves_mirror_and_blocks_private_review() {
        let paths = [
            path(1, 0, 100, OUTPUT_TECH_INTERNAL, PRIMARY_RECT),
            path(1, 0, 200, OUTPUT_TECH_HDMI, PRIMARY_RECT),
        ];
        let win = visible_window(PRIMARY_RECT);

        let (out_normal, mirror_normal) = evaluate_output(Some(&paths), Some(win), false);
        let (out_strict, mirror_strict) = evaluate_output(Some(&paths), Some(win), true);
        assert!(out_normal
            .as_deref()
            .is_some_and(|s| s.starts_with("win-mirror:")));
        assert!(mirror_normal);
        assert_eq!(out_normal, out_strict);
        assert!(mirror_strict);
        assert!(!evaluate_private_output(Some(&paths), Some(win), false));
        assert!(!evaluate_private_output(Some(&paths), Some(win), true));
        assert!(evaluate_should_start_fullscreen(Some(&paths), false));
    }

    #[test]
    fn cloned_displayport_external_and_usb_tunnel_qualify_but_miracast_and_virtual_fail_closed() {
        for tech in [
            OUTPUT_TECH_DISPLAYPORT_EXTERNAL,
            OUTPUT_TECH_DISPLAYPORT_USB_TUNNEL,
        ] {
            let paths = [
                path(1, 0, 100, OUTPUT_TECH_LVDS, PRIMARY_RECT),
                path(1, 0, 200, tech, PRIMARY_RECT),
            ];
            let (out, mirror) =
                evaluate_output(Some(&paths), Some(visible_window(PRIMARY_RECT)), true);
            assert!(out.as_deref().is_some_and(|s| s.starts_with("win-mirror:")));
            assert!(mirror);
            assert!(!evaluate_private_output(
                Some(&paths),
                Some(visible_window(PRIMARY_RECT)),
                false
            ));
            assert!(evaluate_should_start_fullscreen(Some(&paths), false));
        }

        for tech in [
            OUTPUT_TECH_MIRACAST,
            OUTPUT_TECH_INDIRECT_VIRTUAL,
            OUTPUT_TECH_DISPLAYPORT_EMBEDDED,
            OUTPUT_TECH_UDI_EMBEDDED,
            OUTPUT_TECH_OTHER,
            OUTPUT_TECH_INTERNAL,
            OUTPUT_TECH_HD15,
            OUTPUT_TECH_SVIDEO,
            OUTPUT_TECH_COMPOSITE_VIDEO,
            OUTPUT_TECH_COMPONENT_VIDEO,
            OUTPUT_TECH_DVI,
            OUTPUT_TECH_UDI_EXTERNAL,
            OUTPUT_TECH_INDIRECT_WIRED,
        ] {
            let paths = [
                path(1, 0, 100, OUTPUT_TECH_INTERNAL, PRIMARY_RECT),
                path(1, 0, 200, tech, PRIMARY_RECT),
            ];
            assert_eq!(
                evaluate_output(Some(&paths), Some(visible_window(PRIMARY_RECT)), false),
                (None, false),
                "unexpected admission for non-TV clone tech {tech}"
            );
            assert!(!evaluate_private_output(
                Some(&paths),
                Some(visible_window(PRIMARY_RECT)),
                false
            ));
        }
    }

    #[test]
    fn require_mirror_on_desk_fails_closed_and_hints_fullscreen() {
        let paths = [path(1, 0, 100, OUTPUT_TECH_INTERNAL, PRIMARY_RECT)];
        let win = visible_window(PRIMARY_RECT);

        assert_eq!(
            evaluate_output(Some(&paths), Some(win), true),
            (None, false)
        );
        assert!(!evaluate_private_output(Some(&paths), Some(win), true));
        assert!(evaluate_should_start_fullscreen(Some(&paths), true));
    }

    #[test]
    fn active_clone_group_blocks_private_review_even_when_window_is_on_extended_monitor() {
        let paths = [
            path(1, 0, 100, OUTPUT_TECH_INTERNAL, PRIMARY_RECT),
            path(1, 0, 200, OUTPUT_TECH_HDMI, PRIMARY_RECT),
            path(1, 1, 300, OUTPUT_TECH_DISPLAYPORT_EXTERNAL, SECOND_RECT),
        ];
        let win_extended = visible_window(SECOND_RECT);

        assert!(!evaluate_private_output(
            Some(&paths),
            Some(win_extended),
            false
        ));
        assert_eq!(
            evaluate_output(Some(&paths), Some(win_extended), true),
            (None, false)
        );
        let (desk_out, desk_mirror) = evaluate_output(Some(&paths), Some(win_extended), false);
        assert!(desk_out
            .as_deref()
            .is_some_and(|s| s.starts_with("win-desk:")));
        assert!(!desk_mirror);
    }

    #[test]
    fn hidden_minimized_empty_or_error_topology_always_fails_closed() {
        let paths = [path(1, 0, 100, OUTPUT_TECH_INTERNAL, PRIMARY_RECT)];
        let win = visible_window(PRIMARY_RECT);

        assert_eq!(evaluate_output(None, Some(win), false), (None, false));
        assert_eq!(evaluate_output(Some(&[]), Some(win), false), (None, false));
        assert_eq!(evaluate_output(Some(&paths), None, false), (None, false));
        assert!(!evaluate_private_output(None, Some(win), false));
        assert!(!evaluate_private_output(Some(&[]), Some(win), false));
        assert!(!evaluate_private_output(Some(&paths), None, false));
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
                current_monitor: None,
                ..win
            },
            WindowState {
                current_monitor: Some(SECOND_RECT),
                ..win
            },
        ] {
            assert_eq!(
                evaluate_output(Some(&paths), Some(bad_window), false),
                (None, false)
            );
            assert!(!evaluate_private_output(
                Some(&paths),
                Some(bad_window),
                false
            ));
        }
    }

    #[test]
    fn ambiguous_duplicate_targets_or_overlapping_sources_fail_closed() {
        let duplicate_target = [
            path(1, 0, 100, OUTPUT_TECH_HDMI, PRIMARY_RECT),
            path(1, 0, 100, OUTPUT_TECH_HDMI, PRIMARY_RECT),
        ];
        assert_eq!(
            evaluate_output(
                Some(&duplicate_target),
                Some(visible_window(PRIMARY_RECT)),
                false
            ),
            (None, false)
        );
        assert!(!evaluate_private_output(
            Some(&duplicate_target),
            Some(visible_window(PRIMARY_RECT)),
            false
        ));

        let overlapping_sources = [
            path(1, 0, 100, OUTPUT_TECH_INTERNAL, PRIMARY_RECT),
            path(1, 1, 200, OUTPUT_TECH_HDMI, PRIMARY_RECT),
        ];
        assert_eq!(
            evaluate_output(
                Some(&overlapping_sources),
                Some(visible_window(PRIMARY_RECT)),
                false
            ),
            (None, false)
        );
        assert!(!evaluate_private_output(
            Some(&overlapping_sources),
            Some(visible_window(PRIMARY_RECT)),
            false
        ));
    }

    #[test]
    fn fingerprint_is_order_independent_and_changes_when_tv_changes() {
        let a = path(1, 0, 100, OUTPUT_TECH_INTERNAL, PRIMARY_RECT);
        let b = path(1, 0, 200, OUTPUT_TECH_HDMI, PRIMARY_RECT);
        let c = path(1, 0, 201, OUTPUT_TECH_HDMI, PRIMARY_RECT);
        let win = visible_window(PRIMARY_RECT);

        let first = evaluate_output(Some(&[a, b]), Some(win), true);
        let reversed = evaluate_output(Some(&[b, a]), Some(win), true);
        let swapped = evaluate_output(Some(&[a, c]), Some(win), true);

        assert_eq!(first, reversed);
        assert_ne!(first.0, swapped.0);
    }

    #[test]
    fn raw_ccd_structs_extract_clone_group_and_verify_abi_sizes() {
        assert_eq!(std::mem::size_of::<DisplayConfigPathInfo>(), 72);
        assert_eq!(std::mem::size_of::<DisplayConfigModeInfo>(), 64);

        let adapter = luid(7);
        let modes = [
            DisplayConfigModeInfo {
                info_type: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
                id: 0,
                adapter_id: adapter,
                mode: DisplayConfigModeInfoUnion {
                    source_mode: DisplayConfigSourceMode {
                        width: 1920,
                        height: 1080,
                        pixel_format: 4,
                        position: PointL { x: 0, y: 0 },
                    },
                },
            },
            DisplayConfigModeInfo {
                info_type: DISPLAYCONFIG_MODE_INFO_TYPE_TARGET,
                id: 100,
                adapter_id: adapter,
                mode: DisplayConfigModeInfoUnion {
                    target_mode: DisplayConfigTargetMode {
                        target_video_signal_info: DisplayConfigVideoSignalInfo {
                            active_size: DisplayConfig2DRegion { cx: 1920, cy: 1080 },
                            ..Default::default()
                        },
                    },
                },
            },
            DisplayConfigModeInfo {
                info_type: DISPLAYCONFIG_MODE_INFO_TYPE_TARGET,
                id: 200,
                adapter_id: adapter,
                mode: DisplayConfigModeInfoUnion {
                    target_mode: DisplayConfigTargetMode {
                        target_video_signal_info: DisplayConfigVideoSignalInfo {
                            active_size: DisplayConfig2DRegion { cx: 3840, cy: 2160 },
                            ..Default::default()
                        },
                    },
                },
            },
        ];
        let raw_paths = [
            DisplayConfigPathInfo {
                source_info: DisplayConfigPathSourceInfo {
                    adapter_id: adapter,
                    id: 0,
                    mode_info_idx: 0,
                    status_flags: 1,
                },
                target_info: DisplayConfigPathTargetInfo {
                    adapter_id: adapter,
                    id: 100,
                    mode_info_idx: 1,
                    output_technology: OUTPUT_TECH_INTERNAL,
                    target_available: 1,
                    ..Default::default()
                },
                flags: DISPLAYCONFIG_PATH_ACTIVE,
            },
            DisplayConfigPathInfo {
                source_info: DisplayConfigPathSourceInfo {
                    adapter_id: adapter,
                    id: 0,
                    mode_info_idx: 0,
                    status_flags: 1,
                },
                target_info: DisplayConfigPathTargetInfo {
                    adapter_id: adapter,
                    id: 200,
                    mode_info_idx: 2,
                    output_technology: OUTPUT_TECH_HDMI,
                    target_available: 1,
                    ..Default::default()
                },
                flags: DISPLAYCONFIG_PATH_ACTIVE,
            },
        ];

        let parsed = extract_active_paths(&raw_paths, &modes).expect("valid CCD clone group");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[1].resolution, (3840, 2160));
        let (output, is_mirror) =
            evaluate_output(Some(&parsed), Some(visible_window(PRIMARY_RECT)), true);
        assert!(output
            .as_deref()
            .is_some_and(|s| s.starts_with("win-mirror:")));
        assert!(is_mirror);

        let mut unavailable = raw_paths;
        unavailable[1].target_info.target_available = 0;
        assert!(extract_active_paths(&unavailable, &modes).is_none());
    }

    #[test]
    fn a_lone_tv_is_told_apart_from_a_monitor() {
        use crate::delay::tv_screen::{
            edid_mm,
            tests::{edid, MONITOR_27, TV_32, TV_55},
        };
        let window = Some(WindowState {
            visible: true,
            minimized: false,
            inner_size: (1280, 720),
            current_monitor: Some(PRIMARY_RECT),
        });
        let one = |tech, mm| {
            let paths = [path(1, 0, 10, tech, PRIMARY_RECT)];
            privacy(Some(&paths), window, false, |_| mm)
        };
        for (tech, mm, expected) in [
            (OUTPUT_TECH_HDMI, TV_55, Privacy::OnlyTv),
            (OUTPUT_TECH_HDMI, TV_32, Privacy::OnlyTv),
            (OUTPUT_TECH_HDMI, (0, 0), Privacy::OnlyTv),
            (OUTPUT_TECH_HDMI, edid_mm(&edid(16, 9)), Privacy::OnlyTv),
            (OUTPUT_TECH_HDMI, MONITOR_27, Privacy::Private),
            (OUTPUT_TECH_MIRACAST, (0, 0), Privacy::OnlyTv),
            (OUTPUT_TECH_DISPLAYPORT_EXTERNAL, TV_32, Privacy::Private),
            (OUTPUT_TECH_DISPLAYPORT_USB_TUNNEL, TV_55, Privacy::OnlyTv),
            (OUTPUT_TECH_INTERNAL, TV_55, Privacy::Private),
            // Virtual machines and remote desktops.
            (OUTPUT_TECH_OTHER, (0, 0), Privacy::Private),
            (OUTPUT_TECH_HD15, (0, 0), Privacy::Private),
            (OUTPUT_TECH_INDIRECT_WIRED, (0, 0), Privacy::Private),
            (OUTPUT_TECH_INDIRECT_VIRTUAL, (0, 0), Privacy::Private),
        ] {
            assert_eq!(one(tech, mm), expected, "{tech} {mm:?}");
        }

        let extended = [
            path(1, 0, 10, OUTPUT_TECH_HDMI, PRIMARY_RECT),
            path(1, 1, 11, OUTPUT_TECH_HDMI, SECOND_RECT),
        ];
        assert_eq!(
            privacy(Some(&extended), window, false, |_| panic!()),
            Privacy::Private
        );
        let mirrored = [
            path(1, 0, 10, OUTPUT_TECH_HDMI, PRIMARY_RECT),
            path(1, 0, 11, OUTPUT_TECH_INTERNAL, PRIMARY_RECT),
        ];
        assert_eq!(
            privacy(Some(&mirrored), window, false, |_| panic!()),
            Privacy::Shared
        );
        assert_eq!(privacy(None, window, false, |_| panic!()), Privacy::Shared);
    }

    #[test]
    fn the_registry_key_comes_only_from_a_monitor_path() {
        assert_eq!(
            edid_key(r"\\?\DISPLAY#GSM59F1#5&2a&0&UID4352#{e6f07b5f}").as_deref(),
            Some(r"SYSTEM\CurrentControlSet\Enum\DISPLAY\GSM59F1\5&2a&0&UID4352\Device Parameters")
        );
        for bad in [
            "",
            r"\\?\DISPLAY",
            r"\\?\DISPLAY##5#{x}",
            r"\\?\USB#A#B#{x}",
            r"\\?\DISPLAY#A\..#B#{x}",
            "DISPLAY#A#B#{x}",
        ] {
            assert_eq!(edid_key(bad), None, "{bad}");
        }
    }
}
