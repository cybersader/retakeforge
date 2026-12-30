//! The cameras of Replay. Creator Mode never creates this service. The video from OBS does not go through it: the
//! RTMP server always listens, and only makes room while a camera runs.
#[cfg(test)]
mod adapter_tests;
mod ffmpeg;
pub(crate) mod flv;
pub(crate) mod ipc;
#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(any(test, target_os = "macos"))]
mod macos;
#[cfg(any(test, not(target_os = "linux")))]
mod portable;
#[cfg(any(test, target_os = "windows"))]
mod windows;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(not(target_os = "linux"))]
use portable as platform;
mod probe;
pub(crate) mod recipe;
pub(crate) mod silence;
pub(crate) mod supervisor;

use crate::{
    buffer::RingBuffer,
    rtmp::{DvrFeed, RtmpServer},
};
use ipc::*;
use std::sync::Arc;
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        Mutex, MutexGuard,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Device<B = platform::Binding> {
    pub dto: CaptureDeviceDto,
    pub binding: B,
}
pub(crate) fn unique<'a, B>(devices: &'a [Device<B>], id: &str) -> Result<&'a Device<B>, Reject> {
    let mut matches = devices.iter().filter(|d| d.dto.device_id == id);
    let first = matches.next().ok_or(Reject::DeviceUnavailable)?;
    if matches.next().is_some() {
        return Err(Reject::DeviceUnavailable);
    }
    Ok(first)
}

pub(crate) struct Catalog<B = platform::Binding> {
    epoch: u64,
    devices: Vec<Device<B>>,
}
impl<B> Default for Catalog<B> {
    fn default() -> Self {
        Self {
            epoch: 0,
            devices: Vec::new(),
        }
    }
}
impl<B: Eq> Catalog<B> {
    pub fn refresh(
        &mut self,
        devices: Vec<Device<B>>,
        expected: Option<u64>,
    ) -> Result<u64, Reject> {
        if self.epoch == 0 || devices != self.devices {
            self.epoch = self.epoch.checked_add(1).ok_or(Reject::Unavailable)?;
            self.devices = devices;
            // Even a correctly guessed new epoch is not evidence of having listed it.
            if expected.is_some() {
                return Err(Reject::StaleCatalog);
            }
        }
        if expected.is_some_and(|e| e != self.epoch) {
            return Err(Reject::StaleCatalog);
        }
        Ok(self.epoch)
    }

    #[cfg(any(test, target_os = "windows"))]
    fn revalidate_selected(
        &mut self,
        expected: u64,
        id: &str,
        inventory: impl FnOnce(Option<&Device<B>>) -> Result<Vec<Device<B>>, Reject>,
    ) -> Result<(), Reject> {
        if self.epoch == 0 || expected != self.epoch {
            return Err(Reject::StaleCatalog);
        }
        let selected = unique(&self.devices, id)?;
        if inventory(Some(selected))? != std::slice::from_ref(selected) {
            // A partial inventory cannot replace the picker. Invalidate the old
            // epoch and require a fresh List before accepting another selection.
            self.refresh(Vec::new(), Some(expected))?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Session {
    serial: u64,
    control: Arc<supervisor::Control>,
    worker: Option<JoinHandle<()>>,
    probe: probe::Slot,
    reaping: bool,
}

impl Session {
    // The start gate permits exactly one worker across both slots.
    fn take_worker(&mut self) -> Option<JoinHandle<()>> {
        self.worker.take().or_else(|| self.probe.worker.take())
    }
}

pub(crate) struct CaptureService {
    feed: Arc<DvrFeed>,
    server: Arc<RtmpServer<RingBuffer>>,
    catalog: Mutex<Catalog>,
    session: Mutex<Session>,
    closed: AtomicBool,
    ffmpeg_ready: AtomicBool,
    bwdif_state: AtomicU8,
}
impl CaptureService {
    pub fn new(feed: Arc<DvrFeed>, server: Arc<RtmpServer<RingBuffer>>) -> Self {
        Self {
            feed,
            server,
            catalog: Mutex::default(),
            session: Mutex::default(),
            closed: AtomicBool::new(false),
            ffmpeg_ready: AtomicBool::new(false),
            bwdif_state: AtomicU8::new(0),
        }
    }
    pub fn is_active(&self) -> bool {
        if self.closed.load(Ordering::Acquire) {
            return false;
        }
        let Ok(session) = self.session.lock() else {
            return true;
        };
        session.reaping
            || session.worker.as_ref().is_some_and(|w| !w.is_finished())
            || session
                .probe
                .worker
                .as_ref()
                .is_some_and(|w| !w.is_finished())
    }
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        let Ok(mut session) = self.session.lock() else {
            return;
        };
        session.control.cancel();
        session.probe.close();
        // A closed service cannot reopen. Window destruction must not wait on a driver.
        let worker = session.take_worker();
        drop(session);
        if let Some(worker) = worker {
            let _ = std::thread::Builder::new()
                .name("camera-close".into())
                .spawn(move || {
                    let _ = worker.join();
                });
        }
    }
    // Reserve ownership across the unlocked wait and join. A timed-out worker
    // returns to its slot, so a successor cannot open the camera prematurely.
    fn reap<'a>(
        &'a self,
        mut session: MutexGuard<'a, Session>,
        wait: bool,
    ) -> Result<MutexGuard<'a, Session>, Reject> {
        let current = session.worker.as_ref().or(session.probe.worker.as_ref());
        if session.reaping || (!wait && current.is_some_and(|worker| !worker.is_finished())) {
            return Err(Reject::Busy);
        }
        let capture = session.worker.is_some();
        let Some(worker) = session.take_worker() else {
            return Ok(session);
        };
        session.reaping = true;
        drop(session);
        let deadline = Instant::now() + Duration::from_secs(2);
        while wait && !worker.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let result = if worker.is_finished() {
            Ok(worker.join())
        } else {
            Err(worker)
        };
        let mut session = self.session.lock().map_err(|_| Reject::Unavailable)?;
        session.reaping = false;
        match result {
            Ok(Ok(())) => Ok(session),
            Ok(Err(_)) => Err(Reject::Unavailable),
            Err(worker) => {
                if capture {
                    session.worker = Some(worker);
                } else {
                    session.probe.worker = Some(worker);
                }
                Err(Reject::Busy)
            }
        }
    }
    fn stop(&self, request: CaptureRequest) -> Result<CaptureReply, Reject> {
        let session = self.session.lock().map_err(|_| Reject::Unavailable)?;
        match request {
            CaptureRequest::ProbeCancel { probe_id } => {
                session.probe.cancel(probe_id)?;
                self.reap(session, true)?.probe.status(None)
            }
            CaptureRequest::Stop { run_id } if run_id != 0 && session.serial == run_id => {
                session.control.cancel();
                // A repeat stop of a prior capture must never reap a later probe.
                let session = if session.worker.is_some() || session.reaping {
                    self.reap(session, true)?
                } else {
                    session
                };
                session.control.update(Phase::Stopped, None, None);
                session.control.status()
            }
            _ => Err(Reject::StaleRun),
        }
    }
    /// A program that was found stays found. One that is missing may be installed while Replay is open.
    fn ffmpeg(&self) -> ffmpeg::Ffmpeg {
        if self.ffmpeg_ready.load(Ordering::Relaxed) {
            return ffmpeg::Ffmpeg::Ready;
        }
        let answer = ffmpeg::check();
        self.ffmpeg_ready
            .store(answer == Some(ffmpeg::Ffmpeg::Ready), Ordering::Relaxed);
        // It is there but slow. Starting the camera will tell, and the next list asks again.
        answer.unwrap_or(ffmpeg::Ffmpeg::Ready)
    }
    fn deinterlace_available(&self, ffmpeg: ffmpeg::Ffmpeg) -> bool {
        if cfg!(target_os = "macos") || ffmpeg != ffmpeg::Ffmpeg::Ready {
            return false;
        }
        match self.bwdif_state.load(Ordering::Relaxed) {
            2 => true,
            1 => false,
            _ => match ffmpeg::check_bwdif() {
                Some(true) => {
                    self.bwdif_state.store(2, Ordering::Relaxed);
                    true
                }
                Some(false) => {
                    self.bwdif_state.store(1, Ordering::Relaxed);
                    false
                }
                None => false,
            },
        }
    }
    fn available(&self) -> Result<MutexGuard<'_, Session>, Reject> {
        let session = self.session.try_lock().map_err(|_| Reject::Busy)?;
        let session = self.reap(session, false)?;
        if self.closed.load(Ordering::Acquire) {
            return Err(Reject::Denied);
        }
        Ok(session)
    }
    pub fn step_with_mirror(
        &self,
        request: CaptureRequest,
        mirror: Option<bool>,
    ) -> Result<CaptureReply, Reject> {
        if !cfg!(any(
            target_os = "linux",
            target_os = "windows",
            target_os = "macos"
        )) {
            return Err(Reject::UnsupportedPlatform);
        }
        self.dispatch_with_mirror(request, platform::inventory, mirror)
    }
    #[cfg(test)]
    pub fn step(&self, request: CaptureRequest) -> Result<CaptureReply, Reject> {
        self.step_with_mirror(request, None)
    }
    #[cfg(test)]
    pub(crate) fn dispatch(
        &self,
        request: CaptureRequest,
        inventory: impl FnOnce() -> Result<Vec<Device>, Reject>,
    ) -> Result<CaptureReply, Reject> {
        self.dispatch_with_mirror(request, |_| inventory(), None)
    }
    fn dispatch_with_mirror(
        &self,
        request: CaptureRequest,
        inventory: impl FnOnce(Option<&Device>) -> Result<Vec<Device>, Reject>,
        mirror: Option<bool>,
    ) -> Result<CaptureReply, Reject> {
        if self.closed.load(Ordering::Acquire) {
            return Err(Reject::Denied);
        }
        // Check while holding the catalog gate, so another start cannot slip
        // between this check and DirectShow option discovery (which opens drivers).
        // Never hold the session lock across discovery or block cancellation.
        let needs_idle = cfg!(target_os = "windows") || !matches!(request, CaptureRequest::List {});
        let refresh = |catalog: &mut Catalog, selection: Option<(u64, &str)>| {
            if needs_idle {
                drop(self.available()?);
            }
            #[cfg(target_os = "windows")]
            if let Some((epoch, id)) = selection {
                catalog.revalidate_selected(epoch, id, inventory)?;
                return Ok(catalog.epoch);
            }
            catalog.refresh(inventory(None)?, selection.map(|(epoch, _)| epoch))
        };
        match request {
            CaptureRequest::Look {} => Ok(CaptureReply::Seen {
                obs: if self.server.obs_is_here() {
                    ObsVideo::Arriving
                } else if self.server.port_busy() {
                    ObsVideo::PortBusy
                } else {
                    ObsVideo::None
                },
                cameras: platform::plugged_in(),
            }),
            CaptureRequest::ProbeStatus {} => self
                .session
                .lock()
                .map_err(|_| Reject::Unavailable)?
                .probe
                .status(mirror),
            CaptureRequest::ProbeCancel { .. } | CaptureRequest::Stop { .. } => self.stop(request),
            CaptureRequest::ProbeStart {
                catalog_epoch,
                device_id,
                mode_id,
                duration_secs,
                deinterlace,
            } => {
                let mut catalog = self.catalog.try_lock().map_err(|_| Reject::Busy)?;
                refresh(&mut catalog, Some((catalog_epoch, &device_id)))?;
                let mut session = self.available()?;
                let device = unique(&catalog.devices, &device_id)?;
                let mode = device
                    .dto
                    .modes
                    .iter()
                    .find(|m| m.mode_id == mode_id && m.supported)
                    .ok_or(Reject::UnsupportedMode)?;
                if !(5..=60).contains(&duration_secs) {
                    return Err(Reject::UnsupportedMode);
                }
                let deinterlace = deinterlace && self.deinterlace_available(self.ffmpeg());
                session.probe.start(
                    device.clone(),
                    mode.clone(),
                    duration_secs,
                    mirror,
                    move |device, mode, run, status| {
                        probe::camera(device, mode, deinterlace, run, status)
                    },
                )
            }
            CaptureRequest::Status {} => self
                .session
                .try_lock()
                .map_err(|_| Reject::Busy)?
                .control
                .status(),
            CaptureRequest::List {} => {
                let mut catalog = self.catalog.try_lock().map_err(|_| Reject::Busy)?;
                let catalog_epoch = refresh(&mut catalog, None)?;
                let ffmpeg = self.ffmpeg();
                let deinterlace_available = self.deinterlace_available(ffmpeg);
                tracing::debug!(name: "rf.camera_catalog", epoch=catalog_epoch);
                let devices: Vec<_> = catalog
                    .devices
                    .iter()
                    .filter(|d| unique(&catalog.devices, &d.dto.device_id).is_ok())
                    .map(|d| d.dto.clone())
                    .collect();
                let usable = devices
                    .iter()
                    .filter(|d| d.modes.iter().any(|m| m.supported))
                    .count();
                if ffmpeg == ffmpeg::Ffmpeg::Ready && usable == devices.len() {
                    tracing::info!(name: "rf.camera_list", count=devices.len(), usable, ffmpeg=?ffmpeg, deinterlace_available);
                } else {
                    tracing::warn!(name: "rf.camera_list", count=devices.len(), usable, ffmpeg=?ffmpeg, deinterlace_available);
                }
                Ok(CaptureReply::Devices {
                    catalog_epoch,
                    devices,
                    ffmpeg,
                    system: ffmpeg::system(),
                    deinterlace_available,
                })
            }
            CaptureRequest::Start {
                catalog_epoch,
                device_id,
                mode_id,
                audio_mode,
                source_kind,
                deinterlace,
            } => {
                let mut catalog = self.catalog.try_lock().map_err(|_| Reject::Busy)?;
                refresh(&mut catalog, Some((catalog_epoch, &device_id)))?;
                let mut session = self.available()?;
                let serial = session.serial.checked_add(1).ok_or(Reject::Unavailable)?;
                if audio_mode != AudioMode::SilentSynthetic {
                    return Err(Reject::UnsupportedMode);
                }
                let device = unique(&catalog.devices, &device_id)?;
                let mode = device
                    .dto
                    .modes
                    .iter()
                    .find(|m| m.mode_id == mode_id && m.supported)
                    .ok_or(Reject::UnsupportedMode)?;
                let deinterlace = deinterlace && self.deinterlace_available(self.ffmpeg());
                let control = Arc::new(supervisor::Control::new(Status {
                    run_id: Some(serial.to_string()),
                    state: Phase::Opening,
                    source_kind: Some(source_kind),
                    audio_provenance: Some(audio_mode),
                    device_name: Some(device.dto.name.clone()),
                    mode_label: Some(mode.label.clone()),
                    detail: Some("No camera audio".into()),
                    ..Default::default()
                }));
                crate::local_log::CAMERA.store(serial, Ordering::Relaxed);
                tracing::info!(name: "rf.source", kind="camera", width=mode.width, height=mode.height, fps_num=mode.fps_num, fps_den=mode.fps_den, deinterlace);
                let worker = supervisor::spawn(
                    supervisor::Camera {
                        device: device.clone(),
                        mode: mode.clone(),
                        reconnect: platform::can_reconnect(device, &catalog.devices),
                        deinterlace,
                    },
                    self.server.camera_turn(),
                    control.clone(),
                    self.feed.clone(),
                )
                .inspect_err(|_| crate::local_log::CAMERA.store(0, Ordering::Relaxed))?;
                session.serial = serial;
                session.control = control;
                session.worker = Some(worker);
                session.control.status()
            }
        }
    }
}
impl Drop for CaptureService {
    fn drop(&mut self) {
        self.close();
    }
}
