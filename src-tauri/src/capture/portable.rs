//! FFmpeg device discovery and cancellable pipes for desktop systems without V4L2.
use super::{ipc::*, recipe, supervisor::Control, Device};
use crate::rtmp::dvr::ReadError;
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read},
    process::{Child, Command, Stdio},
    sync::mpsc::{sync_channel, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Binding {
    #[cfg(any(test, target_os = "windows"))]
    DirectShow(String),
    #[cfg(any(test, target_os = "macos"))]
    AvFoundation(u32),
}

pub(super) type Camera = Device<Binding>;

pub(super) fn camera(name: &str, binding: Binding, modes: Vec<CaptureModeDto>) -> Camera {
    let mut hash = Sha256::new();
    match &binding {
        #[cfg(any(test, target_os = "windows"))]
        Binding::DirectShow(selector) => {
            hash.update(b"dshow\0");
            hash.update(selector);
        }
        #[cfg(any(test, target_os = "macos"))]
        Binding::AvFoundation(index) => {
            hash.update(b"avfoundation\0");
            hash.update(index.to_be_bytes());
            hash.update(name);
        }
        #[cfg(not(any(test, target_os = "macos", target_os = "windows")))]
        _ => unreachable!(),
    }
    Camera {
        binding,
        dto: CaptureDeviceDto {
            device_id: format!("{:x}", hash.finalize()),
            name: name.into(),
            subtitle: "No camera audio".into(),
            modes,
        },
    }
}

pub(super) fn safe_label(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 256
        && name.trim() == name
        && !name.starts_with(['-', '@'])
        && !name.contains(['/', '\\', '"'])
        && !name.chars().any(char::is_control)
}

#[cfg(not(target_os = "linux"))]
pub(super) fn inventory(_selected: Option<&Camera>) -> Result<Vec<Camera>, Reject> {
    // An absent FFmpeg or denied device must not disable the OBS picker.
    #[cfg(target_os = "windows")]
    return Ok(super::windows::inventory(_selected, listing));
    #[cfg(target_os = "macos")]
    return Ok(super::macos::devices(listing));
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    Err(Reject::UnsupportedPlatform)
}

/// Asking costs a program start here, and on Windows it opens the drivers. So nobody asks every second.
#[cfg(not(target_os = "linux"))]
pub(super) fn plugged_in() -> Option<String> {
    None
}

#[cfg(not(target_os = "linux"))]
pub(super) fn can_reconnect(_: &Camera, _: &[Camera]) -> bool {
    false
}

#[cfg(not(target_os = "linux"))]
pub(super) fn retry_device<'a>(_: &Camera, _: &'a [Camera]) -> Result<Option<&'a Camera>, Reject> {
    Err(Reject::DeviceUnavailable)
}

#[cfg(not(target_os = "linux"))]
pub(super) fn verify(device: &Camera) -> bool {
    // Recheck only the device list, never open an input for options while streaming.
    #[cfg(target_os = "windows")]
    let list = super::windows::devices(listing);
    #[cfg(target_os = "macos")]
    let list = super::macos::devices(listing);
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let list: Vec<Camera> = vec![];
    still_listed(device, &list)
}

pub(super) fn still_listed(device: &Camera, list: &[Camera]) -> bool {
    let mut matches = list
        .iter()
        .filter(|c| c.dto.device_id == device.dto.device_id);
    matches
        .next()
        .is_some_and(|c| c.binding == device.binding && c.dto.name == device.dto.name)
        && matches.next().is_none()
}

fn ffmpeg() -> Command {
    let mut cmd = retakeforge::host_command::host_command("ffmpeg");
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    cmd.args(["-hide_banner", "-nostdin", "-nostats"]);
    cmd
}

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let exit = self.0.wait().ok().and_then(|s| s.code());
        tracing::info!(name: "rf.ffmpeg_exit", exit);
    }
}

// Listing intentionally exits nonzero. Only consume bounded, complete diagnostics
// locally; never forward a child error, stderr, selector or command line.
#[cfg(not(target_os = "linux"))]
pub(super) fn listing(args: &[&str], deadline: Instant) -> Option<String> {
    let mut cmd = ffmpeg();
    read_listing(cmd.args(args), deadline)
}

fn read_listing(cmd: &mut Command, deadline: Instant) -> Option<String> {
    const LIMIT: u64 = 256 * 1024;
    if Instant::now() >= deadline {
        return None;
    }
    let mut child = Process(
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .ok()?,
    );
    let stderr = child.0.stderr.take()?;
    let read = thread::Builder::new()
        .name("camera-list".into())
        .spawn(move || {
            let mut text = String::new();
            stderr.take(LIMIT + 1).read_to_string(&mut text).ok()?;
            (text.len() <= LIMIT as usize).then_some(text)
        })
        .ok()?;
    let complete = loop {
        match child.0.try_wait() {
            Ok(Some(_)) => break true,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            _ => break false,
        }
    };
    drop(child);
    let text = read.join().ok()?;
    if complete {
        text
    } else {
        None
    }
}

pub(super) fn command(
    format: &str,
    options: &[&str],
    input: &str,
    mode: &CaptureModeDto,
    encoder: &'static str,
    probe: bool,
    deinterlace: bool,
) -> Result<Command, Reject> {
    if !mode.supported
        || !matches!((mode.fps_num, mode.fps_den), (30, 1) | recipe::NTSC)
        || (encoder == "copy" && (mode.pixel_format != "h264" || deinterlace))
        || mode.width == 0
        || mode.height == 0
        || mode.width > 1920
        || mode.height > 1080
        || mode.width % 2 != 0
        || mode.height % 2 != 0
    {
        return Err(Reject::UnsupportedMode);
    }
    let mut cmd = ffmpeg();
    cmd.args(["-loglevel", "error", "-f", format])
        .args(options)
        .args([
            "-video_size",
            &format!("{}x{}", mode.width, mode.height),
            "-framerate",
            &recipe::rate(mode),
            "-i",
            input,
        ]);
    if probe {
        recipe::probe_output(&mut cmd, encoder, deinterlace);
    } else {
        recipe::output(&mut cmd, encoder, mode, deinterlace);
    }
    Ok(cmd)
}

pub(crate) struct Pipe {
    process: Process,
}
impl Pipe {
    pub(super) fn camera(
        device: &Camera,
        mode: &CaptureModeDto,
        encoder: &'static str,
        probe: bool,
        deinterlace: bool,
    ) -> Result<Self, Reject> {
        if !device.dto.modes.contains(mode) {
            return Err(Reject::UnsupportedMode);
        }
        let mut cmd: Command = match &device.binding {
            #[cfg(any(test, target_os = "windows"))]
            Binding::DirectShow(selector) => super::windows::build_dshow_ffmpeg_args(
                selector,
                mode,
                encoder,
                probe,
                deinterlace,
            )?,
            #[cfg(any(test, target_os = "macos"))]
            Binding::AvFoundation(index) => {
                super::macos::build_avfoundation_ffmpeg_args(*index, mode, encoder, probe)?
            }
            #[cfg(not(any(test, target_os = "macos", target_os = "windows")))]
            _ => return Err(Reject::UnsupportedPlatform),
        };
        Self::spawn(&mut cmd).map_err(|_| Reject::Unavailable)
    }

    fn spawn(cmd: &mut Command) -> io::Result<Self> {
        // Discard stderr at the OS boundary, including permission errors and driver paths.
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        Ok(Self {
            process: Process(cmd.spawn()?),
        })
    }

    pub(super) fn pump(
        &mut self,
        control: &Control,
        mut consume: impl FnMut(&[u8]) -> Result<(), ReadError>,
        mut healthy: impl FnMut() -> bool,
    ) -> Result<(), ReadError> {
        use ReadError::SignalLost;
        let mut stdout = self.process.0.stdout.take().ok_or(SignalLost)?;
        let (tx, rx) = sync_channel(2);
        let reader = thread::Builder::new()
            .name("camera-pipe".into())
            .spawn(move || loop {
                let mut bytes = vec![0; 32768];
                let n = match stdout.read(&mut bytes) {
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                bytes.truncate(n);
                if tx.send(bytes).is_err() || n == 0 {
                    break;
                }
            })
            .map_err(|_| SignalLost)?;
        let result = loop {
            if control.stopped() || !healthy() {
                break Err(SignalLost);
            }
            match rx.recv_timeout(Duration::from_millis(15)) {
                Ok(bytes) => {
                    if control.stopped() {
                        break Err(SignalLost);
                    }
                    let result = consume(&bytes);
                    if result.is_err() || bytes.is_empty() {
                        break result;
                    }
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break Err(SignalLost),
            }
        };
        // Release both a blocked send and a blocked read before joining the only reader.
        drop(rx);
        let _ = self.process.0.kill();
        let _ = reader.join();
        result
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn listing_only_consumes_complete_bounded_diagnostics_even_on_nonzero_exit() {
        let deadline = || Instant::now() + Duration::from_secs(2);
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "printf ignored; printf list >&2; exit 1"]);
        assert_eq!(read_listing(&mut cmd, deadline()).as_deref(), Some("list"));
        let mut oversized = Command::new("sh");
        oversized.args(["-c", "printf '%300000s' x >&2"]);
        assert!(read_listing(&mut oversized, deadline()).is_none());
        let mut wedged = Command::new("sleep");
        wedged.arg("30");
        assert!(read_listing(&mut wedged, Instant::now() + Duration::from_millis(50)).is_none());
    }

    #[test]
    fn portable_pump_discards_stderr_and_ends_at_eof() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "printf private-serial >&2; printf video"]);
        let mut bytes = Vec::new();
        let mut pipe = Pipe::spawn(&mut cmd).unwrap();
        pipe.pump(
            &Control::default(),
            |chunk| {
                bytes.extend_from_slice(chunk);
                Ok(())
            },
            || true,
        )
        .unwrap();
        assert_eq!(bytes, b"video");
    }

    #[test]
    fn portable_shutdown_unblocks_a_silent_child_without_camera_traffic() {
        let mut pipe = Pipe::spawn(Command::new("sleep").arg("30")).unwrap();
        let started = Instant::now();
        let outcome = pipe.pump(
            &Control::default(),
            |_| panic!("unexpected data"),
            || started.elapsed() < Duration::from_millis(50),
        );
        drop(pipe);
        assert_eq!(outcome, Err(ReadError::SignalLost));
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
