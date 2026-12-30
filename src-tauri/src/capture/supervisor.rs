//! One run, one camera. The camera cannot outlive a source switch.
#[cfg(not(target_os = "linux"))]
pub(crate) use super::portable::Pipe;
use super::{
    flv::{FlvReader, Tag},
    ipc::*,
    platform, recipe,
    silence::SilenceInjector,
    unique, Device,
};
use crate::{
    buffer::SourceId,
    rtmp::{
        dvr::{slept_since, ReadError},
        CameraTurn, DvrFeed,
    },
};
#[cfg(target_os = "linux")]
use std::{
    fs::File,
    io::{self, Read},
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Child, Command, Stdio},
};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct Control {
    stop: AtomicBool,
    status: Mutex<Status>,
}
impl Control {
    pub fn new(status: Status) -> Self {
        Self {
            status: Mutex::new(status),
            ..Default::default()
        }
    }
    pub fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
    }
    pub(super) fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
    pub fn update(
        &self,
        state: Phase,
        encoder: Option<&'static str>,
        detail: Option<&'static str>,
    ) {
        if let Ok(mut s) = self.status.lock() {
            // Clearing the status text after a stop is not a second camera stop.
            if s.state != state || (state != Phase::Stopped && s.detail.as_deref() != detail) {
                if state == Phase::Stopped && !self.stopped() && detail.is_some() {
                    let code = if detail == Some(SELECT_AGAIN) {
                        "choose_again"
                    } else {
                        "reconnect_failed"
                    };
                    tracing::warn!(name: "rf.camera_state", phase=?state, code);
                } else {
                    tracing::info!(name: "rf.camera_state", phase=?state, encoder=?encoder, stopped=self.stopped());
                }
            }
            s.state = state;
            s.encoder = encoder.map(Into::into);
            s.detail = detail.map(Into::into);
        }
    }
    pub fn status(&self) -> Result<CaptureReply, Reject> {
        self.status
            .lock()
            .map(|s| CaptureReply::Status(s.clone()))
            .map_err(|_| Reject::Unavailable)
    }
}

pub(super) struct Camera {
    pub device: Device,
    pub mode: CaptureModeDto,
    pub reconnect: bool,
    pub deinterlace: bool,
}

/// `turn` keeps the video from OBS out of the feed for as long as this camera runs. The camera needs its first
/// second to prove itself, so a connection from OBS has long ended when it takes the feed.
pub(super) fn spawn(
    camera: Camera,
    turn: CameraTurn,
    control: Arc<Control>,
    feed: Arc<DvrFeed>,
) -> Result<JoinHandle<()>, Reject> {
    thread::Builder::new()
        .name("pilot-producer".into())
        .spawn(move || {
            let _turn = turn;
            tracing::info!(name: "rf.camera_start", reconnect=camera.reconnect, deinterlace=camera.deinterlace);
            direct(
                camera.device,
                camera.mode,
                camera.reconnect,
                camera.deinterlace,
                &feed,
                &control,
            );
            if control.stopped() {
                control.update(Phase::Stopped, None, None);
            }
            tracing::info!(name: "rf.camera_end", cancelled=control.stopped());
            crate::local_log::CAMERA.store(0, Ordering::Relaxed);
        })
        .map_err(|_| Reject::Unavailable)
}

const SELECT_AGAIN: &str = "Could not confirm the same camera. Choose your camera again.";

fn direct(
    device: Device,
    mode: CaptureModeDto,
    reconnect: bool,
    deinterlace: bool,
    feed: &Arc<DvrFeed>,
    control: &Control,
) {
    'attempts: for delay in [0, 1, 2, 4] {
        if delay != 0 {
            if !reconnect {
                control.update(Phase::Stopped, None, Some(SELECT_AGAIN));
                return;
            }
            if !control.stopped() {
                tracing::warn!(name: "rf.camera_restart", delay_s=delay);
            }
            control.update(
                Phase::Lost,
                None,
                Some("Camera disconnected. Retrying the same camera."),
            );
            for _ in 0..delay * 50 {
                if control.stopped() {
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
        let mut admitted = false;
        for encoder in recipe::candidates(&mode, deinterlace) {
            if control.stopped() {
                return;
            }
            let Ok(list) = platform::inventory(Some(&device)) else {
                break;
            };
            let current = if delay == 0 {
                let Ok(current) = unique(&list, &device.dto.device_id) else {
                    break;
                };
                if current != &device || (reconnect && !platform::can_reconnect(current, &list)) {
                    control.update(Phase::Stopped, None, Some(SELECT_AGAIN));
                    return;
                }
                current
            } else {
                match platform::retry_device(&device, &list) {
                    Ok(Some(current)) => current,
                    Ok(None) => break,
                    Err(_) => {
                        control.update(Phase::Stopped, None, Some(SELECT_AGAIN));
                        return;
                    }
                }
            };
            if !current.dto.modes.contains(&mode) {
                break 'attempts;
            }
            if delay == 0 {
                control.update(Phase::Opening, None, Some("Checking camera timing"));
            }
            tracing::info!(name: "rf.encoder_try", encoder);
            let mut pipe = match Pipe::camera(current, &mode, encoder, false, deinterlace)
                .inspect_err(
                    |reason| tracing::warn!(name: "rf.encoder_open", encoder, code=?reason),
                ) {
                Ok(pipe) => pipe,
                Err(Reject::Unavailable) => continue,
                Err(_) => break,
            };
            let result = pipe.stream(control, feed, encoder, &mut admitted, || {
                platform::verify(current)
            });
            tracing::info!(name: "rf.encoder_end", encoder, admitted, cancelled=control.stopped(), code=?result.err());
            drop(pipe);
            if admitted {
                break;
            }
        }
    }
    control.update(
        Phase::Stopped,
        None,
        Some(
            "Could not reconnect at the selected frame rate. Check the camera and choose it again.",
        ),
    );
}

#[cfg(target_os = "linux")]
pub(crate) struct Pipe(Child, Option<File>, &'static str);

// Never copy bytes from stderr. Even the last line can contain a device serial or credentials.
#[cfg(target_os = "linux")]
pub(crate) fn ffmpeg_code(bytes: &[u8]) -> &'static str {
    let text = String::from_utf8_lossy(bytes);
    // A trailing "Conversion failed" is less useful than the cause above it.
    [
        "Permission denied",
        "Device or resource busy",
        "No such device",
        "No such file or directory",
        "Input/output error",
        "Unknown encoder",
        "Cannot load libcuda",
        "Invalid argument",
        "Conversion failed",
    ]
    .into_iter()
    .find(|reason| text.contains(reason))
    .unwrap_or("other")
}
#[cfg(target_os = "linux")]
impl Pipe {
    pub(super) fn camera(
        device: &Device,
        mode: &CaptureModeDto,
        encoder: &'static str,
        probe: bool,
        deinterlace: bool,
    ) -> Result<Self, Reject> {
        let pin = platform::pin(device)?;
        let build = if probe {
            recipe::probe_command
        } else {
            recipe::command
        };
        let mut cmd = build(mode, pin.as_raw_fd(), encoder, deinterlace);
        let mut pipe = Self::spawn(&mut cmd, Some(&pin)).map_err(|_| Reject::Unavailable)?;
        pipe.1 = Some(pin);
        Ok(pipe)
    }

    pub fn spawn(cmd: &mut Command, pin: Option<&File>) -> io::Result<Self> {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let parent = std::process::id() as libc::pid_t;
        let fd = pin.map(AsRawFd::as_raw_fd);
        // SAFETY: only async-signal-safe syscalls, no allocation or locks after fork.
        // The parent keeps the verified V4L2 descriptor alive through spawn.
        unsafe {
            cmd.pre_exec(move || {
                if libc::setpgid(0, 0) != 0
                    || libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0
                {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(io::Error::from_raw_os_error(libc::ESRCH));
                }
                if let Some(fd) = fd {
                    if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let pipe = Self(
            cmd.spawn()
                .inspect_err(|e| tracing::warn!(name: "rf.ffmpeg_spawn", code=?e.kind()))?,
            None,
            "none",
        );
        for fd in [
            pipe.0.stdout.as_ref().map(AsRawFd::as_raw_fd),
            pipe.0.stderr.as_ref().map(AsRawFd::as_raw_fd),
        ]
        .into_iter()
        .flatten()
        {
            // SAFETY: these are our live pipe descriptors, never shared with another reader.
            if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(pipe)
    }
}

impl Pipe {
    pub(crate) fn stream(
        &mut self,
        control: &Control,
        feed: &Arc<DvrFeed>,
        encoder: &'static str,
        admitted: &mut bool,
        verify: impl Fn() -> bool,
    ) -> Result<(), ReadError> {
        use ReadError::*;
        let probe = Arc::new(DvrFeed::new(
            SourceId::mint().map_err(|_| Unavailable)?,
            Arc::new(Instant::now()),
        )?);
        let mut sink = SilenceInjector::new(probe.clone(), AudioMode::SilentSynthetic)?;
        let mut probe = Some(probe);
        let mut reader = FlvReader::video_only();
        let mut avc = Vec::new();
        let start = Instant::now();
        let last = std::cell::Cell::new(start);
        let mut streaming = false;
        let mut total = 0usize;
        // After a sleep the pipe still holds video from before it. Open the camera again instead.
        let slept = feed.slept();
        let slept = || slept_since(slept, feed.slept());
        self.pump(
            control,
            |bytes| {
                if slept() || last.get().elapsed() > Duration::from_secs(3) {
                    return Err(SignalLost);
                }
                if !*admitted {
                    total += bytes.len();
                    if start.elapsed() > Duration::from_secs(5) || total > 12 << 20 {
                        return Err(Limit);
                    }
                }
                if bytes.is_empty() {
                    reader.finish()?;
                    return Err(SignalLost);
                }
                reader.push(bytes, |tag| {
                    if control.stopped() {
                        return Err(SignalLost);
                    }
                    sink.packet(tag)?;
                    if tag.data[1] == 0 {
                        avc = tag.data.to_vec();
                        return Ok(());
                    }
                    // A stream of non-IDRs must not renew the warm-up deadline forever.
                    if streaming || !*admitted || feed.view()?.edge().is_some() {
                        last.set(Instant::now());
                    }
                    if let Some(candidate) = &probe {
                        if !recipe::probe(candidate)? {
                            return Ok(());
                        }
                        // Verify the selected mapping again after FFmpeg opened the input.
                        if !verify() || control.stopped() {
                            return Err(SignalLost);
                        }
                        sink = SilenceInjector::new(feed.clone(), AudioMode::SilentSynthetic)?;
                        sink.packet(Tag {
                            video: true,
                            dts: tag.dts,
                            data: &avc,
                        })?;
                        probe = None;
                        *admitted = true;
                        control.update(Phase::Warming, Some(encoder), Some("No camera audio"));
                    } else if *admitted && !streaming && !feed.view()?.snapshot()?.is_empty() {
                        streaming = true;
                        control.update(Phase::Streaming, Some(encoder), Some("No camera audio"));
                    }
                    Ok(())
                })
            },
            || !slept() && last.get().elapsed() < Duration::from_secs(3),
        )
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn pump(
        &mut self,
        control: &Control,
        mut consume: impl FnMut(&[u8]) -> Result<(), ReadError>,
        mut healthy: impl FnMut() -> bool,
    ) -> Result<(), ReadError> {
        use ReadError::SignalLost;
        let stdout = self.0.stdout.as_mut().ok_or(SignalLost)?;
        let stderr = self.0.stderr.as_mut().ok_or(SignalLost)?;
        let mut poll = [stdout.as_raw_fd(), stderr.as_raw_fd()].map(|fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        });
        let mut bytes = [0; 32768];
        while !control.stopped() && healthy() {
            // SAFETY: fixed two-element fd array remains live across this bounded poll.
            let n = unsafe { libc::poll(poll.as_mut_ptr(), 2, 15) };
            if n < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(SignalLost);
            }
            if control.stopped() {
                break;
            }
            if poll[1].revents != 0 {
                match stderr.read(&mut bytes[..4096]) {
                    Ok(n @ 1..) => self.2 = ffmpeg_code(&bytes[..n]),
                    _ => poll[1].fd = -1,
                }
            }
            if poll[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                // Do not flush buffered tail bytes on a dead pipe.
                return consume(&[]);
            }
            if poll[0].revents & libc::POLLIN != 0 {
                let count = stdout.read(&mut bytes).map_err(|_| SignalLost)?;
                consume(&bytes[..count])?;
                if count == 0 {
                    break;
                }
            }
        }
        Err(SignalLost)
    }
}
#[cfg(target_os = "linux")]
impl Drop for Pipe {
    fn drop(&mut self) {
        // stream() owns the publisher and has already dropped it on EVERY return path.
        // SAFETY: the unreaped child was made leader of its own group before exec.
        unsafe {
            libc::kill(-(self.0.id() as libc::pid_t), libc::SIGKILL);
        }
        let _ = self.0.kill();
        use std::os::unix::process::ExitStatusExt;
        let status = self.0.wait().ok();
        tracing::info!(name: "rf.ffmpeg_exit", exit=status.and_then(|s| s.code()), signal=status.and_then(|s| s.signal()), last=self.2);
    }
}
