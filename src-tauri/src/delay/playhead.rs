//! One public reader, probe, Stage or temporary Look-Back. Lock order is registry -> DVR head -> private ring.
use super::fenced::{
    Clock, Decoder, History, LiveHistory, NoPreview, PreviewSink, ReadBudget, ScopedReadPlan,
    StreamAxis,
};
use super::look_back::{ReplayCursor, Window};
use super::thumb::{LiveStillState, ThumbSession};
use super::wire::{self, Mode, ReadError, Reject, Reply, Request, State};
use super::{buffer_sufficient, required_buffer_seconds_for_delay, trace::Trace, DelaySession};
use crate::buffer::SourceId;
use crate::rtmp::{
    dvr::{MAX_MS, MAX_PENDING},
    DvrFeed,
};
use crate::transcription::extraction::CaptureHoldRegistry;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::Semaphore;
use Reject::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayheadId {
    pub boot: SourceId,
    pub serial: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct Target {
    #[serde(deserialize_with = "wire::station")]
    pub station_id: String,
    #[serde(deserialize_with = "wire::session")]
    pub session_id: String,
    #[serde(with = "wire::decimal")]
    pub binding_epoch: u64,
    #[serde(deserialize_with = "wire::nullable")]
    pub reader: Option<PlayheadId>,
    #[serde(with = "wire::decimal")]
    pub revision: u64,
}
wire::object_only!(Target);

const STATION: &str = "local-program";
#[cfg(target_os = "windows")]
pub(crate) const ORIGIN: &str = "http://tauri.localhost";
#[cfg(not(target_os = "windows"))]
pub(crate) const ORIGIN: &str = "tauri://localhost";
pub fn trusted_document(url: &tauri::Url) -> bool {
    matches!(
        url.as_str().strip_prefix(ORIGIN),
        Some("" | "/" | "/index.html")
    )
}
/// Evidence is minted by the native host, never accepted from the IPC payload.
/// The numbered slate is an operator check; it cannot grant Watch rights.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedBinding {
    webview: String,
    document: String,
    output: Option<String>,
    hdmi_mirror: bool,
    private_review_allowed: bool,
    only_tv: bool,
    audience: String,
    station: String,
    epoch: u64,
    watch: bool,
}
impl VerifiedBinding {
    pub(super) fn main() -> Self {
        Self {
            webview: "main".into(),
            document: ORIGIN.into(),
            output: None,
            hdmi_mirror: false,
            private_review_allowed: false,
            only_tv: false,
            audience: "public".into(),
            station: STATION.into(),
            epoch: 1,
            watch: true,
        }
    }
    pub(crate) fn verify(window: &tauri::WebviewWindow) -> Option<Self> {
        if window.label() != "main" || !trusted_document(&window.url().ok()?) {
            return None;
        }
        #[cfg(target_os = "linux")]
        let (output, hdmi_mirror) = super::mirror::resolve_output(window, super::require_mirror());
        #[cfg(target_os = "windows")]
        let (output, hdmi_mirror) =
            super::mirror_windows::resolve_output(window, super::require_mirror());
        #[cfg(target_os = "macos")]
        let (output, hdmi_mirror) =
            super::mirror_macos::resolve_output(window, super::require_mirror());
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        let (output, hdmi_mirror) = (None, false);
        Some(Self {
            output,
            hdmi_mirror,
            ..Self::main()
        })
    }
    // Do not add private probes to the shared reader's binding or hot path.
    pub(crate) fn verify_review(window: &tauri::WebviewWindow) -> Option<Self> {
        if window.label() != "main" || !trusted_document(&window.url().ok()?) {
            return None;
        }
        #[cfg(target_os = "linux")]
        let privacy = super::mirror::private_output(window);
        #[cfg(target_os = "windows")]
        let privacy = super::mirror_windows::private_output(window);
        #[cfg(target_os = "macos")]
        let privacy = super::mirror_macos::private_output(window);
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        let (private_review_allowed, only_tv) = {
            use super::tv_screen::Privacy;
            (privacy != Privacy::Shared, privacy == Privacy::OnlyTv)
        };
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        let (private_review_allowed, only_tv) = (false, false);
        crate::local_log::screen(private_review_allowed, only_tv);
        Some(Self {
            private_review_allowed,
            only_tv,
            ..Self::main()
        })
    }
    /// This screen is not mirrored, but it is a TV and the computer has no other screen. Settings,
    /// updates and pairing still work there. Saved clips and Remote sharing need `Pilot::tv_clips`.
    pub(crate) fn only_tv(&self) -> bool {
        self.only_tv
    }
    /// Nothing mirrors this screen, as far as the computer can tell.
    pub(crate) fn private_review_allowed(&self) -> bool {
        self.private_review_allowed && self.trusted() && !self.hdmi_mirror
    }
    pub(super) fn output(&self) -> Option<&str> {
        self.output.as_deref()
    }
    pub(super) fn is_hdmi_mirror(&self) -> bool {
        self.hdmi_mirror
    }
    pub(super) fn epoch(&self) -> u64 {
        self.epoch
    }
    #[cfg(test)]
    pub(super) fn desk_private() -> Self {
        Self {
            private_review_allowed: true,
            ..Self::main()
        }
    }
    #[cfg(test)]
    pub(super) fn lone_tv() -> Self {
        Self {
            only_tv: true,
            ..Self::desk_private()
        }
    }
    #[cfg(test)]
    pub(super) fn desk_stage() -> Self {
        Self {
            output: Some("desk-window:main".into()),
            private_review_allowed: true,
            ..Self::main()
        }
    }
    pub(crate) fn hdmi_mirror_ready(&self) -> Option<bool> {
        cfg!(any(
            target_os = "linux",
            target_os = "windows",
            target_os = "macos"
        ))
        .then_some(self.hdmi_mirror)
    }
    pub(super) fn trusted(&self) -> bool {
        self.watch
            && self.webview == "main"
            && self.station == STATION
            && self.document == ORIGIN
            && self.audience == "public"
    }
    #[cfg(test)]
    pub(super) fn stage() -> Self {
        Self {
            output: Some("fixture-mirror".into()),
            hdmi_mirror: true,
            ..Self::main()
        }
    }
    #[cfg(test)]
    pub(super) fn replacement() -> Self {
        Self {
            output: Some("different-mirror".into()),
            hdmi_mirror: true,
            ..Self::main()
        }
    }
    #[cfg(test)]
    pub(super) fn denied() -> Self {
        Self {
            watch: false,
            ..Self::main()
        }
    }
}

#[cfg(all(
    test,
    any(target_os = "linux", target_os = "windows", target_os = "macos")
))]
mod binding_tests {
    use super::*;

    fn desk() -> VerifiedBinding {
        VerifiedBinding {
            output: Some("desk-window:main".into()),
            ..VerifiedBinding::main()
        }
    }

    #[test]
    fn desktop_admission_is_not_hdmi_evidence() {
        assert_eq!(VerifiedBinding::main().hdmi_mirror_ready(), Some(false));
        assert_eq!(desk().hdmi_mirror_ready(), Some(false));
        assert_eq!(VerifiedBinding::stage().hdmi_mirror_ready(), Some(true));
        assert_eq!(
            VerifiedBinding::replacement().hdmi_mirror_ready(),
            Some(true)
        );
    }

    #[test]
    fn either_delay_keeps_a_stable_reader_but_output_changes_revoke_it() {
        let id = |digit: &str| SourceId::parse_hex(&digit.repeat(32)).unwrap();
        let pilot = Pilot::new(
            id("1"),
            id("2"),
            id("3"),
            Arc::new(std::time::Instant::now()),
        )
        .unwrap();
        let hold = CaptureHoldRegistry::new();
        for (delay_ms, before, after) in [
            (12000, desk(), VerifiedBinding::main()),
            (45000, desk(), VerifiedBinding::stage()),
            (12000, VerifiedBinding::stage(), desk()),
        ] {
            let target = pilot.lock(&before, None).unwrap().target.clone();
            let start = Request::Start {
                from: None,
                anchor: Default::default(),
                target,
                mode: Mode::Stage,
                delay_ms,
            };
            let Reply::Snapshot { target, .. } =
                pilot.step(start, || Some(before.clone()), &hold, || {})
            else {
                panic!("visible display should admit Stage");
            };
            assert!(target.reader.is_some());
            assert!(pilot.lock(&before, Some(&target)).is_ok());
            assert!(matches!(pilot.lock(&after, Some(&target)), Err(Denied)));
            assert!(!pilot.held());
            assert!(matches!(pilot.lock(&before, Some(&target)), Err(StaleView)));
        }
    }
}

pub(super) enum ReaderMode {
    Probe,
    Stage,
    LookBack(ReplayCursor),
}
#[derive(Clone, Copy)]
pub(super) struct AnchorRow {
    pub(super) seq: u64,
    pub(super) start_ms: u64,
    pub(super) end_ms: u64,
}
impl AnchorRow {
    fn from_row(row: &super::fenced::RowEvidence) -> Self {
        Self {
            seq: row.row.seq,
            start_ms: row.video_ms[0],
            end_ms: row.next_video_ms,
        }
    }
}
#[derive(Clone, Copy)]
pub(super) enum Floor {
    None,
    Held {
        ceiling: u64,
        row: Option<AnchorRow>,
        locked: bool,
    },
}
impl Floor {
    pub(super) fn row(self) -> Option<AnchorRow> {
        match self {
            Self::Held { row, .. } => row,
            Self::None => None,
        }
    }
    pub(super) fn is_held(self) -> bool {
        matches!(self, Self::Held { .. })
    }
}
pub(super) struct Playhead {
    pub(super) floor: Floor,
    pub(super) binding: VerifiedBinding,
    pub(super) mode: ReaderMode,
    pub(super) delay: DelaySession,
    pub(super) frames_generation: u64,
    last_generation: Option<u64>,
    pub(super) plans: VecDeque<ScopedReadPlan>,
    broken: Option<ReadError>,
    plan_id: u64,
    pub(super) decoder: Option<Decoder>,
    pub(super) trace: Trace,
}
pub struct PlayheadRegistry {
    pub(super) target: Target,
    pub(super) active: Option<Playhead>,
    boot: SourceId,
    serial: u64,
    entered_by: Option<(Target, SourceId)>,
}
pub struct Pilot {
    pub(super) review: super::review::Service,
    pub(crate) tv_clips: super::tv_clips::TvClips,
    pub(crate) start_settings: super::start_settings::StartSettings,
    pub(crate) remote: super::remote::Service,
    pub(crate) tv_satellite: super::tv_satellite::Service,
    pub(super) pack_permit: Arc<Semaphore>,
    pub(super) meta_permit: Arc<Semaphore>,
    pub(super) review_thumb_permit: Arc<Semaphore>,
    #[cfg(test)]
    pub(super) review_thumb_decodes: std::sync::atomic::AtomicU32,
    pub(super) saves: super::save::Service,
    pub feed: Arc<DvrFeed>,
    pub(crate) awake: Arc<super::awake::Awake>,
    pub(super) registry: Arc<Mutex<PlayheadRegistry>>,
    metadata: Semaphore,
    pub(super) media: Arc<Semaphore>,
    pub(super) thumb: Mutex<Option<ThumbSession>>,
    pub(super) live_still: Mutex<LiveStillState>,
    pub(super) live_pass: super::live::Pass,
    pub(super) live_permit: Arc<Semaphore>,
    pub(crate) health_permit: Arc<Semaphore>,
    pub(super) thumb_permit: Arc<Semaphore>,
    pub(super) live_still_permit: Arc<Semaphore>,
    pub(super) media_interrupt: AtomicU64,
    pub(super) thumb_cancel: AtomicU64,
    pub(super) live_still_cancel: AtomicU64,
}
impl Pilot {
    pub fn new(
        boot: SourceId,
        session: SourceId,
        source: SourceId,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, Reject> {
        if [boot, session, source].contains(&SourceId::UNPROVEN)
            || boot == session
            || boot == source
            || session == source
        {
            return Err(Unavailable);
        }
        let target = Target {
            station_id: STATION.into(),
            session_id: session.to_hex(),
            binding_epoch: 1,
            reader: None,
            revision: 0,
        };
        // Thumbnails are pull-only. No per-seal preview callback on ingest.
        let awake = Arc::new(super::awake::Awake::new(clock.clone()));
        let feed = DvrFeed::new(source, clock).map_err(|_| Unavailable)?;
        Ok(Self {
            review: super::review::Service::new(),
            tv_clips: Default::default(),
            start_settings: Default::default(),
            remote: super::remote::Service::new(),
            tv_satellite: super::tv_satellite::Service::new(),
            pack_permit: Arc::new(Semaphore::new(1)),
            meta_permit: Arc::new(Semaphore::new(1)),
            review_thumb_permit: Arc::new(Semaphore::new(1)),
            #[cfg(test)]
            review_thumb_decodes: std::sync::atomic::AtomicU32::new(0),
            saves: super::save::Service::new(),
            feed: Arc::new(feed),
            awake,
            registry: Arc::new(Mutex::new(PlayheadRegistry {
                target,
                active: None,
                boot,
                serial: 0,
                entered_by: None,
            })),
            metadata: Semaphore::new(1),
            media: Arc::new(Semaphore::new(1)),
            thumb: Mutex::new(None),
            live_still: Mutex::default(),
            live_pass: Default::default(),
            live_permit: Arc::new(Semaphore::new(1)),
            health_permit: Arc::new(Semaphore::new(1)),
            thumb_permit: Arc::new(Semaphore::new(1)),
            live_still_permit: Arc::new(Semaphore::new(1)),
            media_interrupt: AtomicU64::new(0),
            thumb_cancel: AtomicU64::new(0),
            live_still_cancel: AtomicU64::new(0),
        })
    }
    pub(super) fn tv_core_context(&self) -> super::tv_satellite::TvCoreContext {
        super::tv_satellite::TvCoreContext::new(
            Arc::clone(&self.feed),
            Arc::clone(&self.registry),
            self.saves.shared_handle(),
        )
    }

    pub fn detach(&self) {
        self.awake.close();
        self.remote.shutdown();
        self.tv_satellite.shutdown();
        if let Ok(mut reg) = self.registry.lock() {
            self.review.revoke();
            // This pilot has no reattach operation: only a new boot can mint a binding.
            reg.target.binding_epoch = 0;
            reg.target.session_id.clear();
            self.clear_thumb();
            self.clear_live_still();
            reg.entered_by = None;
            let retired = reg.active.take();
            drop(reg);
            revoke(retired);
        }
    }
    // Poll only a live reader. Use the producer's arrival timestamp, never the
    // poll time, and never wait behind an in-flight metadata transaction.
    pub fn sample_edge(&self) {
        let Ok(mut reg) = self.registry.try_lock() else {
            return;
        };
        let Some(active) = reg.active.as_mut().filter(|p| {
            (matches!(p.mode, ReaderMode::LookBack(_)) || p.decoder.is_some()) && p.broken.is_none()
        }) else {
            return;
        };
        let Ok(view) = self.feed.view() else {
            self.clear_thumb();
            self.clear_live_still();
            active.invalidate(ReadError::Unavailable);
            return;
        };
        if Some(view.generation()) != active.last_generation {
            self.clear_thumb();
            self.clear_live_still();
            active.invalidate(view.last_break().unwrap_or(ReadError::Cleared));
            return;
        }
        match view.edge() {
            Some(edge) if view.now.saturating_sub(edge.1) <= 250 => {
                self.expire_thumb(view.now);
                if matches!(active.mode, ReaderMode::Stage) {
                    active.trace.edge(view.now, edge);
                }
            }
            _ => {
                self.clear_thumb();
                self.clear_live_still();
                active.invalidate(ReadError::SignalLost);
            }
        }
    }
    pub fn held(&self) -> bool {
        self.registry
            .lock()
            .map(|r| r.active.is_some())
            .unwrap_or(true)
    }
    // Unlike lock_owned, an observer cannot revoke a different binding or
    // invalidate a reader. Only immutable references escape into the callback.
    pub(super) fn inspect_for_save<T>(
        &self,
        binding: &VerifiedBinding,
        intent: &super::save_wire::Intent,
        inspect: impl FnOnce(&ScopedReadPlan, &Playhead) -> Result<T, super::save_wire::Reply>,
    ) -> Result<T, super::save_wire::Reply> {
        use super::save_wire::Code::{Busy, StaleSession};
        let registry = self.registry.try_lock().map_err(|_| Busy.reject())?;
        let active = registry
            .active
            .as_ref()
            .ok_or_else(|| StaleSession.reject())?;
        if !binding.trusted()
            || binding.epoch != registry.target.binding_epoch
            || active.binding != *binding
            || active.broken.is_some()
            || registry.target.station_id != intent.station_id
            || registry.target.session_id != intent.session_id
            || registry.target.revision != intent.revision
        {
            return Err(StaleSession.reject());
        }
        // A poll can renew the reader while Save is in flight. Only grants
        // retained by this exact reader qualify; pin checks expiry on its clock.
        let id = u64::from_str_radix(&intent.plan_id, 16).map_err(|_| StaleSession.reject())?;
        let plan = active
            .plans
            .iter()
            .find(|plan| plan.target == registry.target && plan.dto.plan_id == id)
            .ok_or_else(|| StaleSession.reject())?;
        inspect(plan, active)
    }
    pub(super) fn lock(
        &self,
        binding: &VerifiedBinding,
        target: Option<&Target>,
    ) -> Result<MutexGuard<'_, PlayheadRegistry>, Reject> {
        self.lock_if(binding, |current| target.is_none_or(|t| t == current))
    }
    pub(super) fn lock_if(
        &self,
        binding: &VerifiedBinding,
        owns: impl FnOnce(&Target) -> bool,
    ) -> Result<MutexGuard<'_, PlayheadRegistry>, Reject> {
        self.lock_owned(binding, |reg| owns(&reg.target))
    }
    fn lock_owned(
        &self,
        binding: &VerifiedBinding,
        owns: impl FnOnce(&PlayheadRegistry) -> bool,
    ) -> Result<MutexGuard<'_, PlayheadRegistry>, Reject> {
        let mut reg = self.registry.lock().map_err(|_| Unavailable)?;
        if !binding.trusted() || binding.epoch != reg.target.binding_epoch {
            return Err(Denied);
        }
        if !owns(&reg) {
            return Err(StaleView);
        }
        if reg.active.as_ref().is_some_and(|active| {
            !matches!(active.mode, ReaderMode::Probe) && active.binding != *binding
        }) {
            // Revoke before returning. A fresh describe and slate can now bind a
            // replacement; neither a stale stop nor reconnect revives the reader.
            reg.target.revision = reg.target.revision.checked_add(1).ok_or(Unavailable)?;
            reg.target.reader = None;
            self.clear_thumb();
            self.clear_live_still();
            reg.entered_by = None;
            let retired = reg.active.take();
            drop(reg);
            revoke(retired);
            return Err(Denied);
        }
        Ok(reg)
    }
    pub(super) fn step(
        &self,
        request: Request,
        caller: impl Fn() -> Option<VerifiedBinding>,
        hold: &CaptureHoldRegistry,
        preempt: impl FnOnce(),
    ) -> Reply {
        self.execute(request, caller, hold, preempt, || {})
            .unwrap_or_else(|reason| Reply::Rejected { reason })
    }
    // A synchronous, bounded probe needs no worker queue. The test hook interleaves
    // replacement, expiry or eviction in the unlocked validation window.
    pub(super) fn execute(
        &self,
        request: Request,
        caller: impl Fn() -> Option<VerifiedBinding>,
        hold: &CaptureHoldRegistry,
        preempt: impl FnOnce(),
        after_acquire: impl FnOnce(),
    ) -> Result<Reply, Reject> {
        let binding = caller().ok_or(Denied)?;
        let target = match &request {
            Request::Describe {} | Request::Clock {} => None,
            Request::ReplayBounds { target }
            | Request::LookBack { target, .. }
            | Request::ReturnLive { target, .. }
            | Request::ReplayWindow { target, .. }
            | Request::CancelSwitch { target, .. }
            | Request::Frames { target, .. }
            | Request::Feedback { target, .. }
            | Request::Start { target, .. }
            | Request::Play { target }
            | Request::Stop { target }
            | Request::Read { target, .. }
            | Request::Query { target } => Some(target),
        };
        if !binding.trusted() {
            return Err(Denied);
        }
        // A simultaneous poll must not wait behind another metadata walk. Stop and
        // replacement are still serialized with publication by the registry mutex.
        let _poll = if matches!(
            request,
            Request::Query { .. } | Request::Play { .. } | Request::ReplayWindow { .. }
        ) {
            Some(self.metadata.try_acquire().map_err(|_| Busy)?)
        } else {
            None
        };
        let mut reg = self.lock_owned(&binding, |reg| {
            target.is_none_or(|t| *t == reg.target) || matches!(&request, Request::CancelSwitch { target, switch_id }
                if reg.entered_by.as_ref().is_some_and(|(from, id)| from == target && id == switch_id))
        })?;
        match request {
            Request::Clock {} => Ok(Reply::Clocked {
                node_ms: self.feed.view().map_err(|_| Unavailable)?.now,
            }),
            Request::Feedback {
                target,
                presented,
                events,
            } => {
                let active = reg.active.as_mut().ok_or(StaleView)?;
                if !matches!(active.mode, ReaderMode::Stage) {
                    return Err(InvalidMode);
                }
                let h = self.history(&target)?;
                let plan = active.plans.back().ok_or(StalePlan)?;
                if h.check(&plan.dto.range.axis).is_err() || h.fresh_edge().is_err() {
                    self.clear_thumb();
                    self.clear_live_still();
                    active.invalidate(ReadError::SignalLost);
                    return Err(StalePlan);
                }
                let node_ms = h.view.now;
                if let Some(edge) = h.view.edge() {
                    active.trace.edge(node_ms, edge);
                }
                let shown = presented.is_some();
                let drift_ms =
                    active
                        .trace
                        .feedback(&mut active.delay, node_ms, presented, &events)?;
                if shown {
                    self.awake.picture();
                }
                Ok(Reply::Accepted {
                    target: target.clone(),
                    node_ms,
                    drift_ms,
                })
            }
            Request::Describe {} => Ok(Reply::Described {
                target: reg.target.clone(),
            }),
            Request::CancelSwitch { .. } | Request::Stop { .. } => {
                if reg.active.is_none() {
                    return Err(StaleView);
                }
                reg.target.revision = reg.target.revision.checked_add(1).ok_or(Unavailable)?;
                reg.target.reader = None;
                self.clear_thumb();
                self.clear_live_still();
                reg.entered_by = None;
                let retired = reg.active.take();
                let target = reg.target.clone();
                drop(reg);
                revoke(retired);
                Ok(Reply::Stopped { target })
            }
            Request::Play { target } => {
                let active = reg.active.as_mut().ok_or(InvalidMode)?;
                let Floor::Held {
                    ceiling,
                    row,
                    locked,
                } = &mut active.floor
                else {
                    return Err(InvalidMode);
                };
                if !matches!(active.mode, ReaderMode::Stage)
                    || *locked
                    || active.decoder.is_some()
                    || active.broken.is_some()
                {
                    return Err(InvalidMode);
                }
                let h = self.history(&target)?;
                let elapsed = h
                    .fresh_edge()
                    .map_err(|_| StalePlan)?
                    .saturating_sub(row.ok_or(InvalidDelay)?.end_ms);
                if elapsed < super::MIN_PLAY_MS {
                    return Err(InvalidDelay);
                }
                active.delay.lock(elapsed.min(*ceiling));
                *locked = true;
                Ok(active.tick(&h))
            }
            Request::Start {
                mode,
                delay_ms,
                anchor,
                from,
                ..
            } => {
                self.review.revoke();
                if mode == Mode::Stage && binding.output.is_none() {
                    return Err(InvalidMode);
                }
                if from.is_some() && (mode != Mode::Stage || anchor != wire::Anchor::Held) {
                    return Err(InvalidMode);
                }
                if !(1..=MAX_MS).contains(&delay_ms)
                    || (mode == Mode::Stage
                        && !(super::MIN_PLAY_MS..=super::MAX_PLAY_MS).contains(&delay_ms))
                {
                    return Err(InvalidDelay);
                }
                let _permit = self.metadata.try_acquire().map_err(|_| Busy)?;
                let (serial, target) = reg.successor()?;
                let mode = match mode {
                    Mode::Probe => ReaderMode::Probe,
                    Mode::Stage => ReaderMode::Stage,
                };
                let mut active = Playhead::new(binding, mode, delay_ms);
                let history = self.history(&target)?;
                // Also on a mirrored screen. What plays from the held moment is late, and `serve_live` and
                // `serve_live_still` refuse everything that is not.
                if anchor == wire::Anchor::Held && matches!(active.mode, ReaderMode::Stage) {
                    active.floor = match &from {
                        Some(moment) => history.go_on(moment, delay_ms).ok_or(StalePlan)?,
                        None => Floor::Held {
                            ceiling: delay_ms,
                            row: history
                                .coverage(&history.axis())
                                .ok()
                                .and_then(|c| c.rows.last().map(|r| AnchorRow::from_row(r))),
                            locked: false,
                        },
                    };
                }
                let reply = active.tick(&history);
                hold.begin_hold("delay_step");
                self.clear_thumb();
                self.clear_live_still();
                reg.entered_by = None;
                reg.serial = serial;
                reg.target = target.clone();
                let retired = reg.active.replace(active);
                drop(history);
                drop(reg);
                drop(_permit);
                revoke(retired);
                preempt();
                Ok(reply)
            }
            Request::Frames {
                target,
                basis_plan_id,
                generation,
                visible,
            } => {
                let active = reg.active.as_mut().ok_or(StaleView)?;
                self.set_frames(active, target, basis_plan_id, generation, visible)
            }
            Request::ReplayBounds { target } => {
                let active = reg.active.as_ref().ok_or(StaleView)?;
                if active.floor.is_held() && active.floor.row().is_none() {
                    return Err(StalePlan);
                }
                let axis = active.axis()?;
                let h = self.history(&target)?;
                let window = h
                    .window(axis, active.delay.configured_delay_ms())
                    .and_then(|w| w.clamp(active.floor.row().map(|r| r.start_ms)))
                    .map_err(|_| {
                        self.clear_thumb();
                        StalePlan
                    })?;
                // Optional peeks never own Stage's mandatory poll permit.
                let node_ms = h.view.now;
                drop(h);
                drop(reg);
                after_acquire();
                Ok(Reply::ReplayBounds {
                    target,
                    node_ms,
                    bounds: window.bounds,
                })
            }
            Request::LookBack {
                ref target,
                switch_id,
                ..
            }
            | Request::ReturnLive {
                ref target,
                switch_id,
            } => {
                let (serial, next) = reg.successor()?;
                let old = reg.active.as_ref().ok_or(StaleView)?;
                let delay = old.delay.configured_delay_ms();
                let h = self.history(&next)?;
                let (candidate, reply) = if let Request::LookBack {
                    ref axis,
                    cursor_ms,
                    ..
                } = request
                {
                    if !matches!(old.mode, ReaderMode::Stage) {
                        return Err(InvalidMode);
                    }
                    if old.axis()? != axis {
                        return Err(StalePlan);
                    }
                    if old.floor.is_held() && old.floor.row().is_none() {
                        return Err(StalePlan);
                    }
                    let window = h
                        .window(axis, delay)
                        .and_then(|w| w.clamp(old.floor.row().map(|r| r.start_ms)))
                        .map_err(|_| {
                            self.clear_thumb();
                            StalePlan
                        })?;
                    if !(window.bounds.oldest_ms..=window.bounds.wall_ms).contains(&cursor_ms) {
                        return Err(StalePlan);
                    }
                    let cursor = window.cursor().map_err(|_| StalePlan)?;
                    let mut candidate = Playhead::new(binding, ReaderMode::LookBack(cursor), delay);
                    candidate.floor = old.floor;
                    candidate.last_generation = Some(h.view.generation());
                    let reply = candidate
                        .replay(&h, window, cursor_ms, true)
                        .map_err(|_| StalePlan)?;
                    (candidate, reply)
                } else {
                    if !matches!(old.mode, ReaderMode::LookBack(_)) {
                        return Err(InvalidMode);
                    }
                    let mut candidate = Playhead::new(binding, ReaderMode::Stage, delay);
                    candidate.floor = old.floor;
                    if candidate.floor.row().is_some() {
                        candidate.last_generation = old.last_generation;
                    }
                    let reply = candidate.tick(&h);
                    (candidate, reply)
                };
                // Commit only after constructing the candidate. Never release the capture hold.
                self.clear_thumb();
                self.clear_live_still();
                reg.serial = serial;
                reg.entered_by = Some((target.clone(), switch_id));
                reg.target = next.clone();
                let retired = reg.active.replace(candidate);
                drop(h);
                drop(reg);
                revoke(retired);
                Ok(reply)
            }
            Request::ReplayWindow {
                target,
                cursor_ms,
                visible_ms,
                seek,
            } => {
                let active = reg.active.as_mut().ok_or(StaleView)?;
                let ReaderMode::LookBack(cursor) = &active.mode else {
                    return Err(InvalidMode);
                };
                let h = self.history(&target)?;
                let window = match active.broken {
                    Some(reason) => Err(reason),
                    None if active.floor.is_held() && active.floor.row().is_none() => {
                        Err(ReadError::Gap)
                    }
                    None => h
                        .window(&cursor.axis, active.delay.configured_delay_ms())
                        .and_then(|w| w.clamp(active.floor.row().map(|r| r.start_ms))),
                };
                if window.as_ref().is_ok_and(|w| {
                    active.floor.row().is_some_and(|r| cursor_ms < r.start_ms)
                        || cursor_ms > w.bounds.wall_ms
                        || visible_ms.is_some_and(|v| v > w.bounds.wall_ms)
                }) {
                    return Err(StalePlan);
                }
                let result = window.and_then(|w| {
                    if visible_ms.is_some_and(|v| v < w.bounds.oldest_ms) {
                        return Err(ReadError::Evicted);
                    }
                    active.replay(&h, w, cursor_ms, seek)
                });
                if visible_ms.is_some() && result.is_ok() {
                    self.awake.picture();
                }
                if seek || active.plans.is_empty() || result.is_err() {
                    self.clear_thumb();
                }
                Ok(result.unwrap_or_else(|reason| {
                    active.invalidate(reason);
                    Reply::ReplayLost {
                        target: target.clone(),
                        reason,
                    }
                }))
            }
            Request::Query { target } => {
                let active = reg.active.as_mut().ok_or(StaleView)?;
                let history = self.history(&target)?;
                if matches!(active.mode, ReaderMode::LookBack(_)) {
                    return Err(InvalidMode);
                }
                let retired = if matches!(active.mode, ReaderMode::Probe) || active.plans.len() >= 2
                {
                    active.plans.pop_front()
                } else {
                    None
                };
                let reply = active.tick(&history);
                if active.broken.is_some() {
                    self.clear_thumb();
                    self.clear_live_still();
                }
                drop(history);
                drop(reg);
                invalidate(retired);
                Ok(reply)
            }
            Request::Read { target, plan_id } => {
                if reg
                    .active
                    .as_ref()
                    .is_some_and(|p| !matches!(p.mode, ReaderMode::Probe))
                {
                    return Err(InvalidMode);
                }
                let plan = reg.current(plan_id)?.clone();
                let seq = plan.dto.target_seq;
                if self.media.available_permits() == 0 {
                    return Err(Busy);
                }
                let acquired = self.feed.view().and_then(|view| {
                    LiveHistory {
                        view,
                        target: &target,
                        media: &self.media,
                    }
                    .try_acquire(
                        &plan,
                        ReadBudget {
                            seq,
                            max_bytes: MAX_PENDING,
                        },
                    )
                });
                drop(reg);
                after_acquire();
                let validated = match &acquired {
                    Ok(batch) => batch.validate(&plan),
                    Err(reason) => Err(*reason),
                };
                let caller = caller().ok_or(Denied)?;
                let mut reg = self.lock(&caller, Some(&target))?;
                reg.current(plan_id)?;
                let active = reg.active.as_mut().ok_or(StaleView)?;
                let view = self.feed.view().map(|view| LiveHistory {
                    view,
                    target: &target,
                    media: &self.media,
                });
                let outcome = validated.and_then(|_| match &view {
                    Ok(history) => history.confirm(&plan, seq),
                    Err(reason) => Err(*reason),
                });
                let retired = active.plans.pop_front();
                let reply = match outcome {
                    Ok(()) => {
                        active.delay.record_fetch_ok();
                        Reply::ReadOk {
                            target: target.clone(),
                            plan_id,
                            seq,
                        }
                    }
                    Err(reason) => {
                        active.delay.record_underrun();
                        Reply::ReadFailed {
                            target: target.clone(),
                            plan_id,
                            reason,
                        }
                    }
                };
                drop(view);
                drop(reg);
                drop(acquired);
                invalidate(retired);
                Ok(reply)
            }
        }
    }
    pub(super) fn history<'a>(&'a self, target: &'a Target) -> Result<LiveHistory<'a>, Reject> {
        Ok(LiveHistory {
            view: self.feed.view().map_err(|_| Unavailable)?,
            target,
            media: &self.media,
        })
    }
}
impl LiveHistory<'_> {
    /// The held moment as it was, or `None` if this video is gone or too much time has passed.
    fn go_on(&self, moment: &wire::Moment, delay_ms: u64) -> Option<Floor> {
        let coverage = self.coverage(&moment.axis).ok()?;
        let held = coverage.rows.iter().find(|r| r.row.seq == moment.seq);
        // Once it plays, its start may leave the buffer. What is left is newer.
        let left = coverage
            .rows
            .first()
            .filter(|r| moment.play && r.row.seq > moment.seq);
        let row = AnchorRow::from_row(held.or(left)?);
        let elapsed = self.fresh_edge().ok()?.checked_sub(row.end_ms)?;
        // A moment that is still held would start by itself at once, somewhere else.
        (moment.play == (elapsed >= delay_ms)).then_some(Floor::Held {
            ceiling: delay_ms,
            row: Some(row),
            locked: moment.play,
        })
    }
}
fn invalidate(plan: Option<ScopedReadPlan>) {
    if let Some(plan) = plan {
        NoPreview.invalidate(&plan.dto.range.axis, plan.target.revision);
    }
}
fn revoke(active: Option<Playhead>) {
    if let Some(active) = active {
        for plan in active.plans {
            invalidate(Some(plan));
        }
    }
}
impl PlayheadRegistry {
    fn successor(&self) -> Result<(u64, Target), Reject> {
        let serial = self.serial.checked_add(1).ok_or(Unavailable)?;
        Ok((
            serial,
            Target {
                reader: Some(PlayheadId {
                    boot: self.boot,
                    serial,
                }),
                revision: self.target.revision.checked_add(1).ok_or(Unavailable)?,
                ..self.target.clone()
            },
        ))
    }
    fn current(&self, id: u64) -> Result<&ScopedReadPlan, Reject> {
        self.active
            .as_ref()
            .ok_or(StaleView)?
            .plans
            .front()
            .filter(|p| p.target == self.target && p.dto.plan_id == id)
            .ok_or(StalePlan)
    }
}
impl Playhead {
    fn new(binding: VerifiedBinding, mode: ReaderMode, delay_ms: u64) -> Self {
        Self {
            binding,
            mode,
            floor: Floor::None,
            delay: DelaySession::new(delay_ms),
            frames_generation: 0,
            last_generation: None,
            plans: VecDeque::new(),
            broken: None,
            plan_id: 0,
            decoder: None,
            trace: Trace::default(),
        }
    }
    fn axis(&self) -> Result<&StreamAxis, Reject> {
        if self.broken.is_some() {
            return Err(StalePlan);
        }
        match &self.mode {
            ReaderMode::Probe => Err(InvalidMode),
            ReaderMode::Stage => self
                .plans
                .back()
                .map(|p| &p.dto.range.axis)
                .ok_or(StalePlan),
            ReaderMode::LookBack(cursor) => Ok(&cursor.axis),
        }
    }
    fn replay(
        &mut self,
        h: &LiveHistory<'_>,
        window: Window,
        cursor_ms: u64,
        seek: bool,
    ) -> Result<Reply, ReadError> {
        let ReaderMode::LookBack(cursor) = &mut self.mode else {
            return Err(ReadError::Unavailable);
        };
        let id = self.plan_id.checked_add(1).ok_or(ReadError::Limit)?;
        let plan = window.plan(h, cursor, id, cursor_ms, seek)?;
        if seek || plan.is_none() {
            self.plans.clear();
        }
        let plan = plan.map(|plan| {
            self.plan_id = id;
            self.plans.retain(|p| p.dto.expires_node_ms > h.view.now);
            // One second of overlapping grants at the 250 ms renewal cadence.
            if self.plans.len() >= 4 {
                self.plans.pop_front();
            }
            let dto = plan.dto.clone();
            self.plans.push_back(plan);
            dto
        });
        Ok(Reply::ReplayWindow {
            target: h.target.clone(),
            node_ms: h.view.now,
            configured_delay_ms: self.delay.configured_delay_ms(),
            cursor_ms,
            bounds: window.bounds,
            plan,
        })
    }
    pub(super) fn failed_get(&mut self, seq: Option<u64>, reason: ReadError) {
        if let (Some(seq), Some(base)) = (seq, self.decoder) {
            if self.trace.failed_get(base.first_seq, seq) {
                self.delay.record_underrun();
            }
        }
        if !matches!(reason, ReadError::Expired | ReadError::Evicted) {
            self.invalidate(reason);
        }
    }
    fn invalidate(&mut self, reason: ReadError) {
        self.broken = Some(reason);
        self.plans.clear();
        self.trace = Trace::default();
    }
    fn tick(&mut self, h: &LiveHistory<'_>) -> Reply {
        let generation = h.view.generation();
        let previous = self.last_generation.replace(generation);
        let delay_ms = self.delay.configured_delay_ms();
        let mut completed_start_ms = None;
        let mut edge = h.view.edge();
        let stage = matches!(self.mode, ReaderMode::Stage);
        let required_ms = if stage {
            (required_buffer_seconds_for_delay(delay_ms) + 1) * 1000
        } else {
            delay_ms
        };
        let mut sufficient = !stage && buffer_sufficient(MAX_MS / 1000, delay_ms);
        let result = (|| {
            if let Some(reason) = self.broken {
                return Err(reason);
            }
            let mut coverage = h.coverage(&h.axis())?;
            completed_start_ms = coverage.completed_start_ms;
            edge = coverage.edge;
            // Generation zero is pre-attach. A first publish is not a reconnect.
            if previous.is_some_and(|old| old != generation && !(old == 0 && generation == 1)) {
                return Err(h.view.last_break().unwrap_or(ReadError::Cleared));
            }
            if edge.is_none() {
                return Ok(State::WaitingForSource {});
            }
            let id = self.plan_id.checked_add(1).ok_or(ReadError::Limit)?;
            let plan = if stage {
                let fresh = h.fresh_edge()?;
                if let Floor::Held {
                    ceiling,
                    row,
                    locked,
                } = &mut self.floor
                {
                    if row.is_none() {
                        *row = coverage.rows.first().map(|r| AnchorRow::from_row(r));
                    }
                    let Some(mut anchor) = *row else {
                        return Ok(State::Warming {
                            buffered_ms: 0,
                            required_ms: *ceiling,
                        });
                    };
                    // Once the delay is set, its start may leave the buffer. What is left is newer.
                    let first = |c: &super::fenced::Coverage| c.rows.first().map(|r| r.row.seq);
                    if !(*locked && first(&coverage) > Some(anchor.seq)) {
                        coverage = coverage.since(anchor.seq)?;
                    }
                    let mut needed = if *locked { delay_ms } else { *ceiling };
                    let from = first(&coverage);
                    let steady = coverage.after_fault(needed)?;
                    // A player cannot cross the bad video. It starts again after it.
                    if self.decoder.is_some() && steady.as_ref().and_then(first) != from {
                        return Err(ReadError::Gap);
                    }
                    let Some(steady) = steady else {
                        return Ok(State::Warming {
                            buffered_ms: fresh.saturating_sub(anchor.end_ms).min(needed),
                            required_ms: needed,
                        });
                    };
                    coverage = steady;
                    if first(&coverage) != from {
                        anchor = AnchorRow::from_row(coverage.rows.first().ok_or(ReadError::Gap)?);
                        *row = Some(anchor);
                    }
                    let elapsed = fresh.checked_sub(anchor.end_ms).ok_or(ReadError::Gap)?;
                    if *locked {
                        if !coverage.delay_fits(needed) {
                            return Err(ReadError::Limit);
                        }
                    } else {
                        // At a high bitrate the buffer holds less, so it starts by itself earlier. Then it still
                        // begins with the held moment: the delay is the time waited, also if the bitrate has just
                        // risen so much that this is over already.
                        needed = match coverage.longest_delay(*ceiling) {
                            Some(longest) if elapsed < longest => longest,
                            _ if elapsed >= super::MIN_PLAY_MS && coverage.delay_fits(elapsed) => {
                                elapsed.min(*ceiling)
                            }
                            Some(longest) => longest,
                            None if coverage.delay_fits(super::MIN_PLAY_MS) => super::MIN_PLAY_MS,
                            None => return Err(ReadError::Limit),
                        };
                    }
                    if elapsed < needed {
                        return Ok(State::Warming {
                            buffered_ms: elapsed,
                            required_ms: needed,
                        });
                    }
                    if !*locked {
                        self.delay.lock(needed);
                        *locked = true;
                    }
                    coverage.stage_timing()?;
                } else {
                    let mut buffered_ms = coverage.duration_ms;
                    let steady = match coverage.after_fault(required_ms)? {
                        Some(steady) => {
                            buffered_ms = steady.duration_ms;
                            steady.stage_admitted(required_ms)?.then_some(steady)
                        }
                        None => None,
                    };
                    let Some(steady) = steady else {
                        if self.decoder.is_some() {
                            return Err(ReadError::Gap);
                        }
                        return Ok(State::Warming {
                            buffered_ms,
                            required_ms,
                        });
                    };
                    coverage = steady;
                }
                sufficient = true;
                if let Some(edge) = edge {
                    self.trace.edge(h.view.now, edge);
                }
                let plan = h.stage_plan(id, &coverage, &mut self.delay, &mut self.decoder)?;
                let cursor = self
                    .trace
                    .cursor(self.decoder.ok_or(ReadError::Gap)?.first_seq);
                // The surviving grant may bridge the cursor into this plan. A
                // fully consumed window needs no bytes until the edge advances.
                if cursor < plan.dto.first_seq {
                    let bridge = self.plans.back().ok_or(ReadError::Gap)?;
                    if bridge.dto.last_seq.saturating_add(1) < plan.dto.first_seq
                        || h.confirm(bridge, cursor).is_err()
                    {
                        return Err(ReadError::Gap);
                    }
                }
                plan
            } else {
                let Some(row) = coverage.select(&mut self.delay)? else {
                    return Ok(State::Warming {
                        buffered_ms: coverage.depth_ms,
                        required_ms,
                    });
                };
                h.plan(id, row)?
            };
            let dto = plan.dto.clone();
            self.plan_id = id;
            self.plans.push_back(plan);
            Ok(State::Ready { plan: dto })
        })();
        let state = result.unwrap_or_else(|reason| {
            if stage {
                self.invalidate(reason);
            }
            State::Discontinuity { reason }
        });
        Reply::Snapshot {
            target: h.target.clone(),
            mode: if stage { Mode::Stage } else { Mode::Probe },
            anchor_seq: self.floor.row().map(|row| row.seq),
            anchor_axis: self.floor.row().map(|_| h.axis()),
            configured_delay_ms: self.delay.configured_delay_ms(),
            buffer_sufficient: sufficient,
            completed_start_ms,
            edge_pts_ms: edge.map(|e| e.0),
            edge_arrival_ms: edge.map(|e| e.1),
            node_ms: h.view.now,
            state,
            consecutive_underruns: self.delay.consecutive_underruns(),
        }
    }
}
