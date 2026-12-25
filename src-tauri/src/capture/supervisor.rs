//! One run, one producer. Neither a camera nor an OBS client can outlive a source switch.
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
    buffer::{RingBuffer, SourceId},
    rtmp::{
        dvr::{slept_since, ReadError},
        DvrFeed, RtmpServer,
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

pub(super) enum Source {
    Direct {
        device: Device,
        mode: CaptureModeDto,
        reconnect: bool,
    },
    Obs(Arc<RtmpServer<RingBuffer>>),
}

pub(super) fn spawn(
    source: Source,
    control: Arc<Control>,
    feed: Arc<DvrFeed>,
) -> Result<JoinHandle<()>, Reject> {
    thread::Builder::new()
        .name("pilot-producer".into())
        .spawn(move || {
            match source {
                Source::Obs(server) => obs(server, &feed, &control),
                Source::Direct {
                    device,
                    mode,
                    reconnect,
                } => direct(device, mode, reconnect, &feed, &control),
            }
            if control.stopped() {
                control.update(Phase::Stopped, None, None);
            }
        })
        .map_err(|_| Reject::Unavailable)
}

fn obs(server: Arc<RtmpServer<RingBuffer>>, feed: &DvrFeed, control: &Control) {
    // RtmpServer::stop alone does not close accepted connections. Own their entire
    // executor here so dropping it also drops the listener and every publisher lease.
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        control.update(Phase::Stopped, None, Some("OBS receiver unavailable"));
        return;
    };
    runtime.block_on(async {
        let listen = server.start();
        tokio::pin!(listen);
        let mut had_video = false;
        loop {
            tokio::select! {
                _ = &mut listen => { control.update(Phase::Stopped, None, Some("OBS receiver unavailable")); break; }
                _ = tokio::time::sleep(Duration::from_millis(50)) => {
                    if control.stopped() { break; }
                    let live = feed.view().is_ok_and(|v| v.edge().is_some());
                    had_video |= live;
                    let state = if live { Phase::Streaming } else if had_video { Phase::Lost } else { Phase::Warming };
                    control.update(state, None, (!live).then_some("Waiting for OBS"));
                }
            }
        }
    });
    server.stop();
    drop(runtime);
}

fn direct(
    device: Device,
    mode: CaptureModeDto,
    reconnect: bool,
    feed: &Arc<DvrFeed>,
    control: &Control,
) {
    const SELECT_AGAIN: &str = "Could not confirm the same camera. Choose your camera again.";
    'attempts: for delay in [0, 1, 2, 4] {
        if delay != 0 {
            if !reconnect {
                control.update(Phase::Stopped, None, Some(SELECT_AGAIN));
                return;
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
        for encoder in recipe::candidates(&mode) {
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
            let mut pipe = match Pipe::camera(current, &mode, encoder, false) {
                Ok(pipe) => pipe,
                Err(Reject::Unavailable) => continue,
                Err(_) => break,
            };
            let _ = pipe.stream(control, feed, encoder, &mut admitted, || {
                platform::verify(current)
            });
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
pub(crate) struct Pipe(Child, Option<File>);
#[cfg(target_os = "linux")]
impl Pipe {
    pub(super) fn camera(
        device: &Device,
        mode: &CaptureModeDto,
        encoder: &'static str,
        probe: bool,
    ) -> Result<Self, Reject> {
        let pin = platform::pin(device)?;
        let build = if probe {
            recipe::probe_command
        } else {
            recipe::command
        };
        let mut cmd = build(mode, pin.as_raw_fd(), encoder);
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
        let pipe = Self(cmd.spawn()?, None);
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
            if poll[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                // Do not flush buffered tail bytes on a dead pipe.
                return consume(&[]);
            }
            if poll[1].revents != 0 {
                // Redact completely: stderr can include device names, paths and argv.
                if !matches!(stderr.read(&mut bytes[..4096]), Ok(1..)) {
                    poll[1].fd = -1;
                }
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
        let _ = self.0.wait();
    }
}
