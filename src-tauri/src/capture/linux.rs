//! Single-planar V4L2. Enumerate driver-advertised tuples, not a Cartesian product.
use super::{ipc::*, recipe, Device};
use sha2::{Digest, Sha256};
use std::{
    collections::hash_map::DefaultHasher,
    fs::{self, File, OpenOptions},
    hash::{Hash, Hasher},
    os::{
        fd::AsRawFd,
        unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

// linux/videodev2.h. The two anonymous unions are six u32 words (discrete
// prefix or stepwise range). Use libc's target-specific ioctl number layout.
#[repr(C)]
#[derive(Default)]
struct Capability {
    driver: [u8; 16],
    card: [u8; 32],
    bus: [u8; 32],
    version: u32,
    caps: u32,
    device_caps: u32,
    reserved: [u32; 3],
}
#[repr(C)]
#[derive(Default)]
struct Format {
    index: u32,
    kind: u32,
    flags: u32,
    description: [u8; 32],
    fourcc: u32,
    mbus: u32,
    reserved: [u32; 3],
}
#[repr(C)]
#[derive(Default)]
struct Size {
    index: u32,
    fourcc: u32,
    kind: u32,
    values: [u32; 6],
    reserved: [u32; 2],
}
#[repr(C)]
#[derive(Default)]
struct Interval {
    index: u32,
    fourcc: u32,
    width: u32,
    height: u32,
    kind: u32,
    values: [u32; 6],
    reserved: [u32; 2],
}
const _: () = {
    assert!(size_of::<Capability>() == 104);
    assert!(size_of::<Format>() == 64);
    assert!(size_of::<Size>() == 44);
    assert!(size_of::<Interval>() == 52);
};
const VIDEO_CAPTURE: u32 = 1;
const DEVICE_CAPS: u32 = 0x8000_0000;
const FRMIVAL_DISCRETE: u32 = 1;
const FRMIVAL_CONTINUOUS: u32 = 2;
const FRMIVAL_STEPWISE: u32 = 3;

/// Normalize exact 100-ns UVC tick intervals (e.g. 333333/10000000 = 30 fps) used by cheap capture sticks.
fn normalize_uvc_interval(num: u32, den: u32) -> (u32, u32) {
    if den == 10_000_000 {
        match num {
            333_333 => return (1, 30),
            333_667 => return (1001, 30000),
            400_000 => return (1, 25),
            200_000 => return (1, 50),
            166_666 | 166_667 => return (1, 60),
            _ => {}
        }
    }
    (num, den)
}

fn interval_contains(
    min_n: u128,
    min_d: u128,
    max_n: u128,
    max_d: u128,
    step_n: u128,
    step_d: u128,
    stepwise: bool,
    fps_num: u32,
    fps_den: u32,
) -> bool {
    // Frame interval t = fps_den / fps_num seconds.
    let (t_n, t_d) = (u128::from(fps_den), u128::from(fps_num));
    if t_n * min_d < min_n * t_d || t_n * max_d > max_n * t_d {
        return false;
    }
    if !stepwise || (min_n * max_d == max_n * min_d) || step_n == 0 || step_d == 0 {
        return true;
    }
    // Fine step (<= 1 ms, e.g. 100-ns UVC ticks) can represent 30 and 29.97 accurately.
    if step_n * 1000 <= step_d {
        return true;
    }
    // Coarse stepwise: (t - min) must be an exact integer multiple of step.
    let diff_n = t_n * min_d - min_n * t_d;
    let diff_d = t_d * min_d;
    (diff_n * step_d) % (diff_d * step_n) == 0
}

fn parse_interval(
    format: &'static str,
    width: u32,
    height: u32,
    kind: u32,
    values: [u32; 6],
) -> Vec<CaptureModeDto> {
    match kind {
        FRMIVAL_DISCRETE => {
            let [den, num, ..] = values;
            if den == 0 || num == 0 {
                return Vec::new();
            }
            let (den, num) = normalize_uvc_interval(den, num);
            vec![recipe::mode(format, width, height, num, den)]
        }
        FRMIVAL_CONTINUOUS | FRMIVAL_STEPWISE => {
            let [min_n, min_d, max_n, max_d, step_n, step_d] = values;
            if min_n == 0 || min_d == 0 || max_n == 0 || max_d == 0 {
                return Vec::new();
            }
            let (min_n, min_d) = normalize_uvc_interval(min_n, min_d);
            let (max_n, max_d) = normalize_uvc_interval(max_n, max_d);
            let (min_n128, min_d128) = (u128::from(min_n), u128::from(min_d));
            let (max_n128, max_d128) = (u128::from(max_n), u128::from(max_d));
            if min_n128 * max_d128 > max_n128 * min_d128 {
                return Vec::new();
            }
            let stepwise = kind == FRMIVAL_STEPWISE;
            let mut found = Vec::new();
            for (fps_num, fps_den) in [(30, 1), recipe::NTSC] {
                if interval_contains(
                    min_n128,
                    min_d128,
                    max_n128,
                    max_d128,
                    u128::from(step_n),
                    u128::from(step_d),
                    stepwise,
                    fps_num,
                    fps_den,
                ) {
                    found.push(recipe::mode(format, width, height, fps_num, fps_den));
                }
            }
            if found.is_empty() {
                // Keep PAL-only (25/50 fps) and other out-of-range sticks visible with their plain-words reason.
                found.push(recipe::mode(format, width, height, min_d, min_n));
            }
            found
        }
        _ => Vec::new(),
    }
}

fn fourcc_format(fourcc: u32) -> Option<&'static str> {
    match &fourcc.to_le_bytes() {
        b"H264" => Some("h264"),
        b"MJPG" => Some("mjpeg"),
        b"YUYV" => Some("yuyv422"),
        b"UYVY" => Some("uyvy422"),
        b"NV12" => Some("nv12"),
        _ => None,
    }
}

impl Capability {
    fn query(file: &File) -> Option<Self> {
        let mut cap = Self::default();
        // SAFETY: VIDIOC_QUERYCAP writes the fixed-size plain C record above.
        let rc = unsafe {
            libc::ioctl(
                file.as_raw_fd(),
                libc::_IOR::<Self>('V' as u32, 0),
                &mut cap,
            )
        };
        (rc == 0 && is_capture(cap.caps, cap.device_caps)).then_some(cap)
    }
}
pub(crate) fn is_capture(caps: u32, device_caps: u32) -> bool {
    let effective = if caps & DEVICE_CAPS != 0 {
        device_caps
    } else {
        caps
    };
    effective & VIDEO_CAPTURE != 0
}
macro_rules! enumerate {
    ($ty:ident, $nr:literal) => {
        impl $ty {
            fn query(mut self, file: &File) -> Option<Self> {
                // SAFETY: each ioctl is paired with its initialized, writable UAPI record.
                let rc = unsafe {
                    libc::ioctl(
                        file.as_raw_fd(),
                        libc::_IOWR::<Self>('V' as u32, $nr),
                        &mut self,
                    )
                };
                (rc == 0).then_some(self)
            }
        }
    };
}
enumerate!(Format, 2);
enumerate!(Size, 74);
enumerate!(Interval, 75);

fn modes(file: &File) -> Vec<CaptureModeDto> {
    let mut modes = Vec::new();
    for index in 0..64 {
        let Some(fmt) = (Format {
            index,
            kind: VIDEO_CAPTURE,
            ..Default::default()
        })
        .query(file) else {
            break;
        };
        let fourcc = fmt.fourcc;
        let Some(format) = fourcc_format(fourcc) else {
            continue;
        };
        for index in 0..128 {
            let Some(size) = (Size {
                index,
                fourcc,
                ..Default::default()
            })
            .query(file) else {
                break;
            };
            // Do not advertise a speculative setting for a ranged descriptor.
            if size.kind != 1 {
                break;
            }
            let [width, height, ..] = size.values;
            if width == 0 || height == 0 {
                continue;
            }
            for index in 0..64 {
                let Some(interval) = (Interval {
                    index,
                    fourcc,
                    width,
                    height,
                    ..Default::default()
                })
                .query(file) else {
                    break;
                };
                for m in parse_interval(format, width, height, interval.kind, interval.values) {
                    modes.push(m);
                    if modes.len() == 512 {
                        return modes;
                    }
                }
                if interval.kind != FRMIVAL_DISCRETE {
                    break;
                }
            }
        }
    }
    modes.sort_by_key(|m| (!m.supported, !m.copy_eligible, m.mode_id.clone()));
    modes.dedup();
    modes
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Binding {
    pub sys: PathBuf,
    pub inode: u64,
    pub slot: String,
    pub usb: Option<UsbIdentity>,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct UsbIdentity {
    pub vendor: String,
    pub product: String,
    pub serial: String,
}

// A factory serial can look unique when identical cameras take turns in one slot.
fn is_placeholder_serial(serial: &str) -> bool {
    let id: String = serial
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if id.len() < 4
        || id.bytes().all(|b| b == id.as_bytes()[0])
        || ["0000", "ffff", "1234", "0123"]
            .iter()
            .any(|prefix| id.starts_with(prefix))
        || matches!(
            id.as_str(),
            "unknown" | "none" | "na" | "default" | "serial"
        )
    {
        return true;
    }
    let Some(digits) = id
        .chars()
        .map(|c| c.to_digit(16))
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    let radix = if digits.iter().all(|&d| d < 10) {
        10
    } else {
        16
    };
    digits
        .windows(2)
        .all(|pair| (pair[0] + 1) % radix == pair[1])
        || digits
            .windows(2)
            .all(|pair| (pair[1] + 1) % radix == pair[0])
}

pub(crate) fn can_reconnect(device: &Device, devices: &[Device]) -> bool {
    let Some(usb) = &device.binding.usb else {
        return false;
    };
    let serial = usb.serial.trim();
    !usb.vendor.is_empty()
        && !usb.product.is_empty()
        && !is_placeholder_serial(serial)
        && devices
            .iter()
            .filter_map(|d| d.binding.usb.as_ref())
            .filter(|other| other.serial.trim().eq_ignore_ascii_case(serial))
            .count()
            == 1
}

// An empty slot may come back. An occupied slot without an exact, unique match
// must go back to the picker, even if Linux reused the same video number.
pub(crate) fn retry_device<'a>(
    original: &Device,
    devices: &'a [Device],
) -> Result<Option<&'a Device>, Reject> {
    let mut matches = devices
        .iter()
        .filter(|d| d.binding.slot == original.binding.slot);
    let Some(current) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some()
        || current.dto.device_id != original.dto.device_id
        || current.binding.usb != original.binding.usb
        || !can_reconnect(current, devices)
    {
        return Err(Reject::DeviceUnavailable);
    }
    Ok(Some(current))
}

fn identity(
    sys: &Path,
    path: &Path,
    cap: &Capability,
) -> Option<(String, String, Option<UsbIdentity>)> {
    // The physical port/interface path and per-interface index survive videoN renumbering.
    // A virtual camera belongs to no device, so its own entry has to do.
    let port = fs::canonicalize(sys.join("device"))
        .or_else(|_| fs::canonicalize(sys))
        .ok()?;
    let index = fs::read_to_string(sys.join("index")).ok()?;
    // Stop at the nearest USB device. A hub's serial is not the camera's serial.
    let usb = port
        .ancestors()
        .find(|p| p.join("idVendor").exists())
        .map(|p| {
            let read = |field: &str| {
                fs::read_to_string(p.join(field))
                    .unwrap_or_default()
                    .trim()
                    .to_owned()
            };
            UsbIdentity {
                vendor: read("idVendor"),
                product: read("idProduct"),
                serial: read("serial"),
            }
        });
    let alias = fs::read_dir("/dev/v4l/by-id").ok().and_then(|entries| {
        entries
            .flatten()
            .filter(|e| fs::canonicalize(e.path()).ok().as_deref() == Some(path))
            .map(|e| e.file_name())
            .min()
    });
    let mut hash = Sha256::new();
    hash.update(port.as_os_str().as_encoded_bytes());
    hash.update([0]);
    hash.update(index.as_bytes());
    let slot = format!("{:x}", hash.clone().finalize());
    if let Some(usb) = &usb {
        for field in [&usb.vendor, &usb.product, &usb.serial] {
            hash.update([0]);
            hash.update(field.as_bytes());
        }
    }
    for field in [
        &cap.bus[..],
        &cap.card[..],
        alias.as_deref().unwrap_or_default().as_encoded_bytes(),
    ] {
        hash.update(field);
        hash.update([0]);
    }
    // Port alone cannot prove the same unit returned after an unplug.
    Some((format!("{:x}", hash.finalize()), slot, usb))
}

fn describe(sys: &Path) -> Option<(Device, File)> {
    let name = sys.file_name()?.to_str()?;
    let suffix = name.strip_prefix("video")?;
    if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let path = PathBuf::from("/dev").join(name);
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(&path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.file_type().is_char_device() {
        return None;
    }
    let cap = Capability::query(&file)?;
    let (device_id, slot, usb) = identity(sys, &path, &cap)?;
    let card = cap.card.split(|b| *b == 0).next()?;
    let label = String::from_utf8_lossy(card);
    let name =
        if label.trim().is_empty() || label.contains('/') || label.chars().any(char::is_control) {
            "Camera"
        } else {
            label.trim()
        };
    let modes = modes(&file);
    if modes.is_empty() {
        return None;
    }
    let dto = CaptureDeviceDto {
        device_id,
        name: name.to_owned(),
        subtitle: "No camera audio".into(),
        modes,
    };
    Some((
        Device {
            dto,
            binding: Binding {
                sys: sys.to_owned(),
                inode: meta.ino(),
                slot,
                usb,
            },
        },
        file,
    ))
}

/// Reads names only. No camera is opened.
pub(super) fn plugged_in() -> Option<String> {
    let mut entries: Vec<_> = fs::read_dir("/sys/class/video4linux")
        .into_iter()
        .flatten()
        .flatten()
        // A camera that was pulled out and plugged in again gets a new entry under its old name.
        .map(|e| (e.file_name(), fs::metadata(e.path()).map_or(0, |m| m.ino())))
        .collect();
    entries.sort();
    let mut hash = DefaultHasher::new();
    entries.hash(&mut hash);
    Some(hash.finish().to_string())
}

pub(super) fn inventory(_selected: Option<&Device>) -> Result<Vec<Device>, Reject> {
    let entries = match fs::read_dir("/sys/class/video4linux") {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(Reject::Unavailable),
    };
    let mut devices: Vec<_> = entries
        .flatten()
        .filter_map(|e| describe(&e.path()).map(|(d, _)| d))
        .collect();
    devices.sort_by(|a, b| a.dto.device_id.cmp(&b.dto.device_id));
    Ok(devices)
}

pub(super) fn pin(device: &Device) -> Result<File, Reject> {
    let (current, file) = describe(&device.binding.sys).ok_or(Reject::DeviceUnavailable)?;
    if current != *device {
        return Err(Reject::StaleCatalog);
    }
    Ok(file)
}

pub(super) fn verify(device: &Device) -> bool {
    pin(device).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_virtual_camera_without_a_device_has_an_identity_that_stays() {
        let dir = tempfile::tempdir().unwrap();
        let entry = |name: &str| {
            let sys = dir.path().join(name);
            fs::create_dir(&sys).unwrap();
            fs::write(sys.join("index"), "0\n").unwrap();
            let id = || identity(&sys, Path::new("/dev/none"), &Capability::default());
            let (first, slot, usb) = id().expect("a virtual camera is a camera");
            assert!(usb.is_none());
            assert_eq!(id().unwrap().0, first);
            (first, slot)
        };
        let (one, other) = (entry("video10"), entry("video11"));
        assert!(one.0 != other.0 && one.1 != other.1);
    }

    #[test]
    fn cheap_usb_sticks_uyvy_and_stepwise_intervals_are_accepted_while_pal_stays_refused() {
        assert_eq!(fourcc_format(u32::from_le_bytes(*b"UYVY")), Some("uyvy422"));
        assert_eq!(fourcc_format(u32::from_le_bytes(*b"YUYV")), Some("yuyv422"));

        // Real MacroSilicon MS2100E / "AV TO USB2.0" report:
        // Size: Discrete 720x480 -> Interval: Stepwise 0.033s - 0.033s step 0.000s (30.000-30.000 fps)
        let ms2100_ntsc = parse_interval(
            "yuyv422",
            720,
            480,
            FRMIVAL_STEPWISE,
            [333_333, 10_000_000, 333_333, 10_000_000, 0, 1],
        );
        assert_eq!(ms2100_ntsc.len(), 1);
        assert!(ms2100_ntsc[0].supported);
        assert_eq!(ms2100_ntsc[0].mode_id, "yuyv422-720x480-30-1");

        // Real MacroSilicon MS2100E PAL 720x576: Stepwise 0.040s - 0.040s step 0.000s (25.000 fps)
        let ms2100_pal = parse_interval(
            "yuyv422",
            720,
            576,
            FRMIVAL_STEPWISE,
            [400_000, 10_000_000, 400_000, 10_000_000, 0, 1],
        );
        assert_eq!(ms2100_pal.len(), 1);
        assert!(!ms2100_pal[0].supported);
        assert_eq!(ms2100_pal[0].fps_num, 25);
        assert_eq!(ms2100_pal[0].fps_den, 1);
        assert!(ms2100_pal[0]
            .unsupported_reason
            .as_deref()
            .unwrap()
            .contains("25 or 50"));

        // Real STK1160 / EM2860 analog grabbers: UYVY 720x480 discrete 1001/30000 (29.97 fps)
        let stk_ntsc = parse_interval(
            "uyvy422",
            720,
            480,
            FRMIVAL_DISCRETE,
            [1001, 30000, 0, 0, 0, 0],
        );
        assert_eq!(stk_ntsc.len(), 1);
        assert!(stk_ntsc[0].supported);
        assert_eq!(stk_ntsc[0].mode_id, "uyvy422-720x480-30000-1001");

        // UVC continuous/fine-stepwise range (1/60s .. 1/5s step 100ns)
        let fine = parse_interval(
            "yuyv422",
            720,
            480,
            FRMIVAL_STEPWISE,
            [166_666, 10_000_000, 2_000_000, 10_000_000, 1, 10_000_000],
        );
        assert_eq!(fine.len(), 2);
        assert!(fine.iter().all(|m| m.supported));

        // Coarse stepwise range 1/60s .. 1/15s step 1/60s hits 30/1 exactly and skips NTSC.
        let coarse = parse_interval("uyvy422", 720, 480, FRMIVAL_STEPWISE, [1, 60, 1, 15, 1, 60]);
        assert_eq!(coarse.len(), 1);
        assert_eq!(coarse[0].mode_id, "uyvy422-720x480-30-1");

        // PAL-only coarse stepwise 1/50s .. 1/25s step 1/50s stays refused.
        let pal_only = parse_interval("uyvy422", 720, 576, FRMIVAL_STEPWISE, [1, 50, 1, 25, 1, 50]);
        assert_eq!(pal_only.len(), 1);
        assert!(!pal_only[0].supported);
        assert_eq!(pal_only[0].fps_num, 50);
    }
}
