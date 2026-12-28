// Prevents additional console window on Windows in release
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cache;
mod capture;
mod clip_library;
mod commands;
mod delay;
mod diag_ipc;
mod edl;
mod global_shortcuts;
mod launcher;
mod log_paths;
mod mirror;
mod obs_automation;
mod obs_control;
mod obs_meter;
mod obs_session;
mod playback_plan;
mod project_commands;
mod project_ops;
mod protocol;
mod remote_share_ipc;
mod settings_scope;
mod spool;
mod storage;
mod take_media;
mod timeaxis;
mod transcription;
mod types;
mod updater_ipc;

use buffer::RingBuffer;
use retakeforge::{
    buffer, edit, marker_types, media_backend, rtmp, segment, settings, stitcher, video,
};
use rtmp::RtmpServer;
use settings::AppSettings;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use tauri::{Emitter, Manager};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};
use tracing_appender;
use tracing_subscriber::{fmt, prelude::*, EnvFilter};

// Re-export types from library crate
pub use retakeforge::Marker;
pub use retakeforge::StreamStats;

/// Application state shared across Tauri commands
pub struct AppState {
    /// Ring buffer storing video GOPs
    pub buffer: Arc<RingBuffer>,
    /// RTMP server receiving video from OBS
    pub rtmp_server: Arc<RtmpServer<RingBuffer>>,
    /// Real-time streaming stats
    pub stats: Arc<StreamStats>,
    /// Backend-driven camera mirror (live-monitor INPUT, Linux; never enters ingest).
    /// Held briefly for status/start/stop only — never across the capture read loop.
    pub mirror: std::sync::Mutex<Option<mirror::MirrorHandle>>,
    /// Whether buffer ingestion is paused (OBS keeps streaming, we stop buffering)
    pub is_paused: Arc<AtomicBool>,
    /// Whether assignment (buffer to takes) has been explicitly started. Streaming alone is
    /// ingest-only; the user presses "Start Recording" to begin growing takes. Defaults to false,
    /// set true by `start_recording`, and cleared on stream stop or project load.
    pub assignment_started: Arc<AtomicBool>,
    /// Sticky fail-closed signal for lossy event delivery or durable spool failures.
    pub recording_integrity_error: AtomicBool,
    /// One-shot latch: pause-to-resume (continue mode) arms this before un-pausing, and the
    /// first assigned GOP after resume consumes it via atomic swap so the recording take
    /// continues across the pause instead of auto-splitting on the resume PTS jump. Runtime only.
    pub resume_pending: Arc<AtomicBool>,
    /// Markers placed by the user during recording
    pub markers: std::sync::RwLock<Vec<Marker>>,
    /// Counter for generating unique marker IDs
    pub next_marker_id: AtomicU64,
    /// Edit decision list — non-destructive exclusions with undo/redo
    pub edit_state: std::sync::RwLock<edit::EditState>,
    /// Segment + Take metadata layer (pointers into the flat GOP buffer)
    pub session: Arc<std::sync::RwLock<segment::SessionMetadata>>,
    /// Thumbnail cache: GopId (pts_ms) -> base64 JPEG data URI
    pub thumbnail_cache: std::sync::RwLock<HashMap<(media_backend::MediaBackend, u64), String>>,
    /// User-configurable settings (persisted to disk)
    pub settings: std::sync::RwLock<AppSettings>,
    /// Path to the app's data directory (for settings persistence)
    pub data_dir: PathBuf,
    /// Saved clips and exported copies, or why they are unavailable. The same in both launchers.
    pub(crate) clip_folders: clip_library::ClipFolders,
    /// Project metadata backing `src/state/projectStore.tsx` (runs alongside legacy `session`).
    /// Seeded empty and populated by `storage.rs` or live recording.
    pub project: std::sync::RwLock<types::Project>,
    /// GOP disk spool for full-recording retention beyond the rolling ring window so
    /// `export_project` resolves older takes. Created lazily on first Start Recording and appended
    /// per assigned GOP.
    pub spool: std::sync::Mutex<Option<spool::GopSpool>>,
    /// Previous runs' spools opened read-only at startup so restored takes resolve their footage
    /// across app restarts (global seq continues from their high-water mark). Bounded by retention.
    pub archived_spools: std::sync::Mutex<Vec<spool::GopSpool>>,
    /// Wall-clock epoch (ms) of the last successful project autosave (0 if never), surfaced via
    /// `get_stream_stats` for the UI indicator.
    pub last_autosave_epoch_ms: AtomicU64,
    /// Pre-mutation snapshots of `Project` for undo/redo, pushed on user verbs (not per-GOP
    /// growth) and bounded in size.
    pub undo_stack: std::sync::Mutex<Vec<types::Project>>,
    pub redo_stack: std::sync::Mutex<Vec<types::Project>>,
    /// Active project's directory where autosave writes; `None` until opened/created (falls back
    /// to the legacy single autosave slot).
    pub current_project_dir: std::sync::Mutex<Option<PathBuf>>,
    /// Exclusive project-context mutation authority plus a lock-free sequence gate
    /// for transcript readers. It is distinct from Project/ring/spool/cache locks
    /// and may remain held across lifecycle waits and filesystem operations.
    pub project_lifecycle: project_commands::ProjectLifecycle,
    /// Shared OBS endpoint, runtime credential memory, connection factory, and mutation gate.
    /// It owns no persistent socket; monitor follow and metering retain their separate lifetimes.
    pub obs_session: Arc<obs_session::ObsSessionHub>,
    /// Manual read-only OBS integration inspection and ephemeral comparison baseline.
    pub obs_integration_report: obs_session::integration_report::IntegrationReportService,
    /// Live audio metering session (OBS WebSocket InputVolumeMeters → dBFS snapshots).
    pub obs_meter: obs_meter::SharedMeter,
    /// fMP4 segment cache: each GOP is muxed once at its canonical base and re-served with a
    /// patched `tfdt`. Locked briefly for get/put only, never held across resolve or mux.
    pub fmp4_cache: std::sync::Mutex<cache::Fmp4Cache>,
    /// Runtime-only OBS automation actor. It owns monitor-follow policy, its persistent OBS scene
    /// and output session, and effect verification. The shared session hub owns credentials and the
    /// mutation gate. Permit, credentials, generations, and holds never persist.
    pub obs_automation: Arc<obs_automation::monitor_follow::ObsAutomationService>,
    /// KDE Plasma 6 native-Wayland sensor service. It owns only KWin package lifecycle, the
    /// authenticated session D-Bus receiver, raw topology cache, and sensor ingress. It has no OBS
    /// credentials, scene names, mappings, permit, or scene-actuation authority.
    pub kwin_sensor: Arc<obs_automation::kwin_sensor::KwinSensorService>,
    /// Delay Loop session: `None` until started via `delay::delay_session_start`. Pure read-plan
    /// projection over the ring buffer/spool that never touches `is_paused` or `assignment_started`.
    pub delay_session: std::sync::Mutex<Option<delay::DelaySession>>,
    pub pilot: Option<delay::playhead::Pilot>,
    // Replay only. Never linked to the creator buffer, pause or project lifecycle.
    capture: Option<Arc<capture::CaptureService>>,
    /// Capture-safety hold registry for heavy transcript work. Every route that
    /// starts capture assignment or a Delay Loop session calls `begin_hold`, which latches a
    /// monotonic hold epoch and preempts any admitted extraction job. Extraction admission and
    /// publication observe `assignment_started` + `delay_session` through `hold_active()`.
    pub capture_hold: Arc<transcription::extraction::CaptureHoldRegistry>,
    /// Manual-transcription coordinator: one active plus at most one pending
    /// request, lifecycle/commit fences, and bounded model-operation ownership.
    /// It owns no AppHandle or worker handle, so shutdown has no ownership cycle.
    pub transcription: Arc<transcription::coordinator::TranscriptionCoordinator>,
    pub diag: Arc<retakeforge::diag::DiagRecorder>,
    pub log_dir: PathBuf,
    /// Single-writer lock serializing `recipients.json`, `remote_releases/`, and `audit.ndjson`.
    pub remote_share_lock: std::sync::Mutex<()>,
    /// Runtime-only commit-then-reveal pairing invites (never persisted to disk).
    pub pending_pairings:
        std::sync::Mutex<retakeforge::remote_share::identity::PendingPairingStore>,
    /// Unconfirmed previews expire in memory and never survive a restart.
    pub pending_remote_releases:
        std::sync::Mutex<retakeforge::remote_share::publish::PendingRemoteShareStore>,
    /// Session-only zeroized bearer token for optional HTTPS mailbox transport (never persisted).
    pub remote_share_mailbox_token: std::sync::Mutex<Option<zeroize::Zeroizing<String>>>,
    /// Shared bounded background governor for remote-share transfers (yields to practice and Save).
    pub remote_share_governor: retakeforge::remote_share::governor::BackgroundGovernor,
    /// Live practice interlock watch feed so in-flight remote transfers cancel immediately on activity.
    pub remote_share_interlock:
        tokio::sync::watch::Sender<retakeforge::updater::interlock::InterlockSnapshot>,
    #[cfg(feature = "remote-share-iroh")]
    pub iroh_share_server: Arc<retakeforge::remote_share::iroh_service::IrohShareServer>,
    /// Orders config writes, startup, direct publication and exit across async listener changes.
    #[cfg(feature = "remote-share-iroh")]
    iroh_transition: Arc<tokio::sync::Semaphore>,
}

fn transcription_sidecar_path() -> PathBuf {
    let executable = if cfg!(target_os = "windows") {
        "retakeforge-asr.exe"
    } else {
        "retakeforge-asr"
    };
    if cfg!(debug_assertions) {
        // Development consumes the same explicitly staged external-binary lane as
        // packaging, never a caller-provided executable or PATH lookup.
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            return PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("binaries")
                .join("retakeforge-asr-x86_64-unknown-linux-gnu");
        }
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        {
            return PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("binaries")
                .join(executable);
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|parent| parent.join(executable)))
        .unwrap_or_else(|| PathBuf::from(executable))
}

impl AppState {
    /// True while capture assignment is armed (including a paused recording take) or a Delay Loop
    /// session is active. Heavy transcript work must not run in either state.
    pub fn hold_active(&self) -> bool {
        if self
            .assignment_started
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return true;
        }
        if self.pilot.as_ref().is_some_and(|p| p.held()) {
            return true;
        }
        match self.delay_session.lock() {
            Ok(slot) => slot.is_some(),
            // A poisoned Delay Loop slot is treated as held: fail closed for heavy work.
            Err(_) => true,
        }
    }

    pub fn media_backend(&self) -> media_backend::MediaBackend {
        self.settings
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .media_backend
    }

    pub(crate) fn interlock_snapshot(
        &self,
        private_allowed: bool,
    ) -> retakeforge::updater::interlock::InterlockSnapshot {
        let now_us = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_micros() as u64)
            .unwrap_or(0);
        let rtmp_ingest_live = self.stats.ingest_is_live(now_us);
        let creator_recording_active = self.assignment_started.load(Ordering::SeqCst);
        let delay_loop_active = self
            .delay_session
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(true);
        let direct_capture_active = self.capture.as_ref().is_some_and(|svc| svc.is_active());
        let live_delay_playback_active = self.pilot.as_ref().is_some_and(|p| p.held());
        let capture_hold_active = self.hold_active();
        let mirrored_room_tv = self.pilot.is_some() && !private_allowed;

        retakeforge::updater::interlock::InterlockSnapshot {
            rtmp_ingest_live,
            creator_recording_active,
            delay_loop_active,
            direct_capture_active,
            live_delay_playback_active,
            capture_hold_active,
            mirrored_room_tv,
        }
    }

    /// May clips and everything about them leave this computer or show on this screen?
    pub(crate) fn clips_private(&self, screen: Option<&delay::playhead::VerifiedBinding>) -> bool {
        match &self.pilot {
            None => true,
            Some(pilot) => screen.is_some_and(|b| pilot.clips_private(b)),
        }
    }

    pub(crate) fn refresh_interlock_watch(&self, private_allowed: bool) {
        let snap = self.interlock_snapshot(private_allowed);
        let _ = self.remote_share_interlock.send_if_modified(|current| {
            if *current != snap {
                *current = snap;
                true
            } else {
                false
            }
        });
    }

    #[cfg(test)]
    pub fn new(data_dir: PathBuf) -> Self {
        Self::with_clip_folders(data_dir, clip_library::ClipFolders::none())
    }

    pub(crate) fn with_clip_folders(
        data_dir: PathBuf,
        clip_folders: clip_library::ClipFolders,
    ) -> Self {
        // Load settings first so the ring buffer honors `max_buffer_seconds`. Memory cap scales
        // with duration (~100 MB per 30s at 1080p30/8Mbps).
        let settings = AppSettings::load(&data_dir);
        // Media source identity: minted once per process from OS entropy and shared by the ring
        // and the spool sidecar created on first arm. No fallback id is allowed because reusing an
        // identity could authorize stale takes against new media; entropy failure aborts startup.
        let source_id = match buffer::SourceId::mint() {
            Ok(id) => id,
            Err(error) => {
                tracing::error!("Cannot start without a media source identity: {error}");
                panic!("media source identity unavailable: {error}");
            }
        };
        Self::assemble(data_dir, settings, source_id, None, clip_folders)
    }

    fn new_pilot(
        data_dir: PathBuf,
        clip_folders: clip_library::ClipFolders,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let boot = buffer::SourceId::mint()?;
        let pilot = delay::playhead::Pilot::new(
            boot,
            buffer::SourceId::mint()?,
            buffer::SourceId::mint()?,
            Arc::new(retakeforge::host_sleep::HostClock::start()),
        )
        .map_err(|_| "cannot initialize isolated DVR")?;
        pilot.configure_saves(clip_folders.clone());
        pilot.tv_clips.load(&data_dir);
        pilot.start_settings.load(&data_dir);
        let settings = AppSettings::load(&data_dir);
        Ok(Self::assemble(
            data_dir,
            settings,
            buffer::SourceId::mint()?,
            Some(pilot),
            clip_folders,
        ))
    }

    fn new_pilot_with(
        mut mint: impl FnMut() -> Result<buffer::SourceId, buffer::SourceIdError>,
        clock: Arc<dyn delay::fenced::Clock>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let boot = mint()?;
        let pilot = delay::playhead::Pilot::new(boot, mint()?, mint()?, clock)
            .map_err(|_| "cannot initialize isolated DVR")?;
        // Not created: no pilot path reads or writes this disposable namespace.
        let data_dir = std::env::temp_dir().join(format!("retakeforge-probe-{boot}"));
        Ok(Self::assemble(
            data_dir,
            AppSettings::default(),
            mint()?,
            Some(pilot),
            clip_library::ClipFolders::none(),
        ))
    }

    fn assemble(
        data_dir: PathBuf,
        settings: AppSettings,
        source_id: buffer::SourceId,
        pilot: Option<delay::playhead::Pilot>,
        clip_folders: clip_library::ClipFolders,
    ) -> Self {
        // RTMP port configurable via RETAKEFORGE_RTMP_PORT env var (default 1935)
        let rtmp_port: u16 = std::env::var("RETAKEFORGE_RTMP_PORT")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1935);

        let buf_secs = settings.max_buffer_seconds.clamp(10, 600);
        let buffer = Arc::new(RingBuffer::with_source(
            buffer::BufferConfig {
                max_duration: std::time::Duration::from_secs(buf_secs),
                max_memory_bytes: (buf_secs as usize * 100 * 1024 * 1024 / 30)
                    .max(100 * 1024 * 1024),
            },
            source_id,
        ));
        tracing::info!(
            "Ring buffer: {}s window (settings), media source {}",
            buf_secs,
            source_id
        );
        let stats = Arc::new(StreamStats::new());
        let is_paused = Arc::new(AtomicBool::new(false));
        let server = RtmpServer::new(
            rtmp_port,
            Arc::clone(&buffer),
            Arc::clone(&stats),
            Arc::clone(&is_paused),
        );
        let (rtmp_server, archived, current_dir, project, fmp4_cache) = if let Some(pilot) = &pilot
        {
            (
                Arc::new(server.with_dvr(pilot.feed.clone())),
                Vec::new(),
                None,
                project_commands::empty_project(),
                cache::Fmp4Cache::new(0),
            )
        } else {
            let (archived, current_dir, project) =
                Self::restore_creator(&data_dir, &buffer, &stats);
            (
                Arc::new(server),
                archived,
                current_dir,
                project,
                cache::Fmp4Cache::open(data_dir.join("cache").join("fmp4"), 64 * 1024 * 1024),
            )
        };

        let transcription = Arc::new(transcription::coordinator::TranscriptionCoordinator::new(
            transcription_sidecar_path(),
        ));

        let assignment_started = Arc::new(AtomicBool::new(false));
        let obs_session = Arc::new(obs_session::ObsSessionHub::new());
        let obs_automation = Arc::new(obs_automation::monitor_follow::ObsAutomationService::new(
            Arc::clone(&obs_session),
            Arc::clone(&assignment_started),
            rtmp_port,
        ));
        let kwin_sensor = Arc::new(obs_automation::kwin_sensor::KwinSensorService::new());
        let cwd = std::env::current_dir().unwrap_or_default();
        let (log_dir, _) = log_paths::resolve_log_root(&cwd, &log_paths::SystemLogEnv);
        let launcher = if pilot.is_some() {
            retakeforge::diag::schema::LauncherKind::Replay
        } else {
            retakeforge::diag::schema::LauncherKind::Studio
        };
        let diag = retakeforge::diag::DiagRecorder::start(launcher);
        retakeforge::diag::panic::attach_recorder(&diag);
        Self {
            buffer,
            rtmp_server,
            stats,
            is_paused,
            assignment_started,
            recording_integrity_error: AtomicBool::new(false),
            resume_pending: Arc::new(AtomicBool::new(false)),
            markers: std::sync::RwLock::new(Vec::new()),
            next_marker_id: AtomicU64::new(1),
            edit_state: std::sync::RwLock::new(edit::EditState::new()),
            session: Arc::new(std::sync::RwLock::new(segment::SessionMetadata::new())),
            thumbnail_cache: std::sync::RwLock::new(HashMap::new()),
            settings: std::sync::RwLock::new(settings),
            data_dir,
            clip_folders,
            project: std::sync::RwLock::new(project),
            spool: std::sync::Mutex::new(None),
            archived_spools: std::sync::Mutex::new(archived),
            last_autosave_epoch_ms: AtomicU64::new(0),
            undo_stack: std::sync::Mutex::new(Vec::new()),
            redo_stack: std::sync::Mutex::new(Vec::new()),
            current_project_dir: std::sync::Mutex::new(current_dir),
            project_lifecycle: project_commands::ProjectLifecycle::new(),
            obs_integration_report: obs_session::integration_report::IntegrationReportService::new(
                Arc::clone(&obs_session),
                rtmp_port,
            ),
            obs_session,
            obs_meter: std::sync::Arc::new(obs_meter::MeterState::default()),
            fmp4_cache: std::sync::Mutex::new(fmp4_cache),
            pilot,
            capture: None,
            obs_automation,
            kwin_sensor,
            delay_session: std::sync::Mutex::new(None),
            mirror: std::sync::Mutex::new(None),
            capture_hold: Arc::new(transcription::extraction::CaptureHoldRegistry::new()),
            transcription,
            diag,
            log_dir,
            remote_share_lock: std::sync::Mutex::new(()),
            pending_pairings: std::sync::Mutex::new(
                retakeforge::remote_share::identity::PendingPairingStore::default(),
            ),
            pending_remote_releases: Default::default(),
            remote_share_mailbox_token: std::sync::Mutex::new(None),
            #[cfg(feature = "remote-share-iroh")]
            iroh_share_server: Arc::default(),
            #[cfg(feature = "remote-share-iroh")]
            iroh_transition: Arc::new(tokio::sync::Semaphore::new(1)),
            remote_share_governor: retakeforge::remote_share::governor::BackgroundGovernor::new(),
            remote_share_interlock: tokio::sync::watch::channel(
                retakeforge::updater::interlock::InterlockSnapshot::default(),
            )
            .0,
        }
    }

    fn restore_creator(
        data_dir: &PathBuf,
        buffer: &RingBuffer,
        stats: &StreamStats,
    ) -> (Vec<spool::GopSpool>, Option<PathBuf>, types::Project) {
        // Retention-sweep previous runs' spools, open survivors read-only, and continue global
        // GOP seq numbering from their high-water mark so restored takes stay resolvable across
        // restarts without colliding with new GOPs.
        let archived: Vec<spool::GopSpool> = storage::sweep_spools_with_project_pins(data_dir, 5)
            .iter()
            .filter_map(|p| match spool::GopSpool::open(p) {
                Ok(sp) => Some(sp),
                Err(e) => {
                    tracing::warn!("Could not open archived spool {:?}: {}", p, e);
                    None
                }
            })
            .collect();
        let high_water = archived.iter().filter_map(|sp| sp.max_seq()).max();
        if let Some(hw) = high_water {
            let next_seq = buffer.reseed_next(hw.saturating_add(1));
            stats.gops_completed.store(next_seq, Ordering::SeqCst);
            tracing::info!(
                "Resuming global GOP seq at {} ({} archived spool(s), {} GOP(s) resolvable)",
                next_seq,
                archived.len(),
                archived.iter().map(|s| s.gop_count()).sum::<usize>()
            );
        }

        // Migrate the legacy single autosave slot into a project directory once, then load
        // the last-opened project (falling back to the legacy slot, then an empty project).
        project_commands::migrate_legacy_autosave(data_dir);
        let mut current_dir: Option<PathBuf> = None;
        let project = project_commands::read_last_project_id(data_dir)
            .and_then(|id| {
                let dir = project_commands::project_dir_for(data_dir, id);
                match storage::load_project(&dir) {
                    Ok(mut p) => {
                        project_commands::normalize_restored_project(&mut p);
                        if let Err(error) =
                            project_commands::normalize_and_persist_take_ownership_ids(&mut p, &dir)
                        {
                            tracing::warn!(
                                project_id = id,
                                error = %error,
                                "Project booted without complete transcript ownership; affected takes are not transcribable"
                            );
                        }
                        tracing::info!(
                            "Booted into project-{id} \"{}\": {} segment(s), {} take(s)",
                            p.name,
                            p.segments.len(),
                            p.segments.iter().map(|s| s.takes.len()).sum::<usize>()
                        );
                        current_dir = Some(dir);
                        Some(p)
                    }
                    Err(e) => {
                        tracing::warn!("Could not load last project-{id}: {e:?}");
                        None
                    }
                }
            })
            .or_else(|| {
                let legacy_dir = data_dir.join("autosave");
                storage::load_project(&legacy_dir).ok().map(|mut p| {
                    project_commands::normalize_restored_project(&mut p);
                    if let Err(error) = project_commands::normalize_and_persist_take_ownership_ids(
                        &mut p,
                        &legacy_dir,
                    ) {
                        tracing::warn!(
                            error = %error,
                            "Legacy project restored without complete transcript ownership; affected takes are not transcribable"
                        );
                    }
                    tracing::info!(
                            "Restored legacy autosave: {} segment(s), {} take(s)",
                            p.segments.len(),
                            p.segments.iter().map(|s| s.takes.len()).sum::<usize>()
                        );
                        p
                    })
            })
            .unwrap_or_else(project_commands::empty_project);

        // Startup recovery runs before any transcription attempt can exist. A readable
        // historical artifact remains authoritative; only abandoned advisory
        // pending status and provably owned temporary files are recovered.
        if let Some(project_dir) = current_dir.as_deref() {
            transcription::commands::recover_project_storage(project_dir);
        }
        (archived, current_dir, project)
    }
}

#[cfg(target_os = "linux")]
fn should_disable_nvidia_explicit_sync(
    session_type: Option<&str>,
    wayland_display: Option<&str>,
    gdk_backend: Option<&str>,
    override_value: Option<&str>,
    nvidia_driver_present: bool,
) -> bool {
    if override_value.is_some() || !nvidia_driver_present {
        return false;
    }

    let native_wayland = gdk_backend.is_none_or(|value| {
        value
            .split(',')
            .map(str::trim)
            .any(|backend| backend.eq_ignore_ascii_case("wayland"))
    });

    native_wayland
        && (session_type.is_some_and(|value| value.eq_ignore_ascii_case("wayland"))
            || wayland_display.is_some_and(|value| !value.is_empty()))
}

/// Ubuntu and Debian change WebKit to turn off accelerated drawing with NVIDIA's driver, and then Live
/// Delay gets no frames. Newer Ubuntu updates pass finished pictures through ordinary memory instead,
/// which works. These two settings give older versions the same behaviour.
///
/// Other WebKits do not need them, and passing pictures through memory would only slow them down.
#[cfg(target_os = "linux")]
fn webkit_nvidia_settings(
    nvidia_driver_present: bool,
    in_appimage: bool,
    os_release: &str,
    other_card_has_screen: bool,
    person_decided: bool,
) -> &'static [(&'static str, &'static str)] {
    let debian_family = os_release
        .lines()
        .filter_map(|line| line.strip_prefix("ID=").or(line.strip_prefix("ID_LIKE=")))
        .flat_map(|value| value.trim_matches(['"', '\'']).split_whitespace())
        .any(|id| id == "debian" || id == "ubuntu");
    // The AppImage always brings Ubuntu's older WebKit. With an installed package, a screen on another
    // card means that card most likely draws the window, and it does not have this problem.
    let affected = in_appimage || (debian_family && !other_card_has_screen);
    if nvidia_driver_present && affected && !person_decided {
        &[
            ("WEBKIT_FORCE_DMABUF_RENDERER", "1"),
            ("WEBKIT_DMABUF_RENDERER_FORCE_SHM", "1"),
        ]
    } else {
        &[]
    }
}

/// True when a graphics card that is not from NVIDIA has a screen connected. `drm` is /sys/class/drm.
#[cfg(target_os = "linux")]
fn other_card_has_screen(drm: &std::path::Path) -> bool {
    let read = |path| std::fs::read_to_string(path).unwrap_or_default();
    std::fs::read_dir(drm)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            // Connectors are called card1-DP-2 and belong to card1.
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some((card, _)) = name.split_once('-') else {
                return false;
            };
            let vendor = read(drm.join(card).join("device/vendor"));
            read(entry.path().join("status")).trim() == "connected"
                && !vendor.is_empty()
                && vendor.trim() != "0x10de"
        })
}

#[cfg(target_os = "linux")]
fn configure_linux_webview_environment() -> bool {
    use retakeforge::host_command;
    for (name, value) in webkit_nvidia_settings(
        std::path::Path::new("/proc/driver/nvidia/version").exists(),
        host_command::in_appimage(),
        &std::fs::read_to_string("/etc/os-release").unwrap_or_default(),
        other_card_has_screen(std::path::Path::new("/sys/class/drm")),
        std::env::var_os("WEBKIT_FORCE_DMABUF_RENDERER").is_some(),
    ) {
        // SAFETY: this runs on the main thread before Tauri, GTK, or WebKitGTK is
        // initialized and before this process starts any worker threads.
        unsafe { host_command::set_for_app_only(name, value) };
    }

    let nvidia_driver_present = std::path::Path::new("/proc/driver/nvidia/version").exists()
        || std::path::Path::new("/sys/module/nvidia_drm").exists();
    let session_type = std::env::var("XDG_SESSION_TYPE").ok();
    let wayland_display = std::env::var("WAYLAND_DISPLAY").ok();
    let gdk_backend = std::env::var("GDK_BACKEND").ok();
    let override_value = std::env::var("__NV_DISABLE_EXPLICIT_SYNC").ok();

    if should_disable_nvidia_explicit_sync(
        session_type.as_deref(),
        wayland_display.as_deref(),
        gdk_backend.as_deref(),
        override_value.as_deref(),
        nvidia_driver_present,
    ) {
        // SAFETY: this runs on the main thread before Tauri, GTK, or WebKitGTK is
        // initialized and before this process starts any worker threads.
        unsafe { std::env::set_var("__NV_DISABLE_EXPLICIT_SYNC", "1") };
        true
    } else {
        false
    }
}

#[cfg(not(target_os = "linux"))]
fn configure_linux_webview_environment() -> bool {
    false
}

fn spawn_interlock_watch(app_handle: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_millis(200));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            let has_subscribers = app_handle
                .state::<AppState>()
                .remote_share_interlock
                .receiver_count()
                > 0;
            if !has_subscribers {
                continue;
            }
            let handle = app_handle.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let state = handle.state::<AppState>();
                // Without a pilot nothing has to be asked.
                let screen = state.pilot.as_ref().and_then(|_| {
                    delay::playhead::VerifiedBinding::verify_review(
                        &handle.get_webview_window("main")?,
                    )
                });
                state.refresh_interlock_watch(state.clips_private(screen.as_ref()));
            })
            .await;
        }
    });
}

#[cfg(feature = "remote-share-iroh")]
async fn shutdown_iroh(state: &AppState) {
    if let Ok(_transition) = state.iroh_transition.acquire().await {
        state.iroh_transition.close();
        state.iroh_share_server.shutdown().await;
    }
}

const EXIT_RUNNING: u8 = 0;
const EXIT_DRAINING: u8 = 1;
const EXIT_ALLOWED: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExitRequestPolicy {
    PreventAndStartDrain,
    PreventWhileDraining,
    AllowControlledExit,
}

struct ExitLatch {
    state: AtomicU8,
}

impl ExitLatch {
    fn new() -> Self {
        Self {
            state: AtomicU8::new(EXIT_RUNNING),
        }
    }

    fn on_exit_requested(&self) -> ExitRequestPolicy {
        loop {
            match self.state.load(Ordering::SeqCst) {
                EXIT_RUNNING => {
                    if self
                        .state
                        .compare_exchange(
                            EXIT_RUNNING,
                            EXIT_DRAINING,
                            Ordering::SeqCst,
                            Ordering::SeqCst,
                        )
                        .is_ok()
                    {
                        return ExitRequestPolicy::PreventAndStartDrain;
                    }
                }
                EXIT_DRAINING => return ExitRequestPolicy::PreventWhileDraining,
                EXIT_ALLOWED => return ExitRequestPolicy::AllowControlledExit,
                _ => unreachable!("invalid exit latch state"),
            }
        }
    }

    fn allow_controlled_exit(&self) {
        self.state.store(EXIT_ALLOWED, Ordering::SeqCst);
    }
}

// A separate builder keeps creator commands, plugins, assignment, automation and exit
// recovery unreachable. Never use a dev server or fall through to Forge on failure.
fn run_pilot(mut context: tauri::Context<tauri::Wry>) -> Result<(), Box<dyn std::error::Error>> {
    if !cfg!(feature = "custom-protocol") {
        return Err("DVR pilot requires bundled assets".into());
    }
    launcher::configure_tauri_config(context.config_mut(), launcher::LauncherProfile::Replay)?;
    let [window] = context.config_mut().app.windows.as_mut_slice() else {
        return Err("expected one bundled window".into());
    };
    window.create = false;
    window.fullscreen = delay::should_start_fullscreen();
    window.resizable = true;
    let config = window.clone();
    // Only the pilot script sets this. `obs` leaves the cameras out, and `direct` is what everybody gets.
    let cameras = match std::env::var("RETAKEFORGE_DVR_SOURCE").as_deref() {
        Ok("direct") | Err(std::env::VarError::NotPresent) => true,
        Ok("obs") => false,
        _ => return Err("Unknown DVR source".into()),
    };
    // The window may load its page once, so nothing in the page can move it somewhere else.
    let may_load = Arc::new(AtomicBool::new(true));
    let load_once = may_load.clone();
    let builder = tauri::Builder::default()
        .plugin(launcher::single_instance_plugin(
            launcher::LauncherProfile::Replay,
        ))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .on_window_event(|window, event| {
            if window.label() == "main" && matches!(event, tauri::WindowEvent::Destroyed) {
                delay::physical_remote::shutdown(window.app_handle().clone());
                if let Some(capture) = &window.state::<AppState>().capture {
                    capture.close();
                }
                if let Some(pilot) = &window.state::<AppState>().pilot {
                    pilot.detach();
                    pilot.start_settings.finish();
                }
            }
        })
        .register_asynchronous_uri_scheme_protocol("rfcache", |ctx, request, responder| {
            protocol::pilot::handle(
                ctx.app_handle().clone(),
                ctx.webview_label(),
                request,
                responder,
            )
        })
        .invoke_handler(tauri::generate_handler![
            delay::delay_step,
            delay::save_step,
            delay::review_step,
            delay::meta::meta_step,
            delay::take_thumb::review_thumb_step,
            delay::packs::pack_step,
            delay::physical_remote::physical_remote_get_global_preference,
            delay::physical_remote::physical_remote_set_global_bindings,
            delay::physical_remote::physical_remote_configure_global_shortcuts,
            delay::remote::remote_control,
            delay::remote::remote_publish_state,
            delay::remote::remote_ack_command,
            delay::remote::remote_report_save_outcome,
            delay::pilot_window_fullscreen,
            delay::toggle_pilot_fullscreen,
            delay::wake::sleep_status,
            delay::tv_clips::tv_clips_step,
            delay::start_settings::start_settings_step,
            delay::awake::stage_running,
            capture::ipc::capture_step,
            diag_ipc::diag_clock,
            diag_ipc::diag_freeze_bundle,
            diag_ipc::diag_discard_bundle,
            diag_ipc::diag_export_bundle,
            launcher::launcher_info,
            updater_ipc::updater_status,
            updater_ipc::updater_set_config,
            updater_ipc::updater_check,
            updater_ipc::updater_stage,
            updater_ipc::updater_verify_local_bundle,
            updater_ipc::updater_set_defer_apply,
            updater_ipc::updater_apply_staged,
            updater_ipc::updater_discard_staged,
            remote_share_ipc::remote_share_status,
            remote_share_ipc::remote_share_begin_pairing,
            remote_share_ipc::remote_share_enroll_device,
            remote_share_ipc::remote_share_revoke_device,
            remote_share_ipc::remote_share_prepare_release,
            remote_share_ipc::remote_share_confirm_and_publish,
            remote_share_ipc::remote_share_retry_release,
            remote_share_ipc::remote_share_revoke_release,
            remote_share_ipc::remote_share_cleanup_release,
            remote_share_ipc::remote_share_audit_log,
            remote_share_ipc::remote_share_recipient_identity,
            remote_share_ipc::remote_share_compute_safety_code,
            remote_share_ipc::remote_share_pull_mailbox_release,
            remote_share_ipc::remote_share_direct_handoff,
            remote_share_ipc::remote_share_pull_direct_release,
            remote_share_ipc::remote_share_open_local_bundle,
            remote_share_ipc::remote_share_update_transport
        ])
        .setup(move |app| {
            let data_dir = app.path().app_data_dir().unwrap_or_else(|_| {
                std::env::current_dir()
                    .unwrap_or_default()
                    .join("retakeforge-replay-data")
            });
            let mut state =
                AppState::new_pilot(data_dir, clip_library::ClipFolders::for_app(app.path()))?;
            if cameras {
                let pilot = state.pilot.as_ref().ok_or("Missing pilot feed")?;
                state.capture = Some(Arc::new(capture::CaptureService::new(
                    pilot.feed.clone(),
                    state.rtmp_server.clone(),
                )));
            }
            if let Some(pilot) = &state.pilot {
                let awake = pilot.awake.clone();
                tauri::async_runtime::spawn(awake.run(delay::awake_system::Host));
            }
            app.manage(state);
            spawn_interlock_watch(app.handle().clone());
            #[cfg(feature = "remote-share-iroh")]
            remote_share_ipc::start_configured_listener(app.handle());

            tauri::WebviewWindowBuilder::from_config(app, &config)?
                .incognito(true)
                .on_navigation(move |url| {
                    delay::playhead::trusted_document(url)
                        && load_once.swap(false, Ordering::SeqCst)
                })
                .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
                .build()?;
            let sampler = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut ticks = tokio::time::interval(std::time::Duration::from_millis(8));
                ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    ticks.tick().await;
                    let state = sampler.state::<AppState>();
                    let Some(pilot) = &state.pilot else {
                        break;
                    };
                    pilot.sample_edge();
                }
            });
            if let Some(bind_override) = delay::remote::env_bind_override() {
                let remote_handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let state = remote_handle.state::<AppState>();
                    if let Some(pilot) = &state.pilot {
                        let sink = delay::remote::make_tauri_sink(remote_handle.clone());
                        if let Err(error) = pilot
                            .remote
                            .start_with_sink(Some(&bind_override), sink)
                            .await
                        {
                            eprintln!("Remote listener unavailable: {error}");
                        }
                    }
                });
            }
            // OBS can always connect. While a camera runs, the server keeps OBS waiting.
            let state = app.state::<AppState>();
            let (server, stats) = (state.rtmp_server.clone(), state.stats.clone());
            tauri::async_runtime::spawn(async move {
                // Another program can hold the port, for example Creator Mode. A camera works without it.
                while let Err(error) = server.start().await {
                    if !stats.rtmp_bind_failed.swap(true, Ordering::SeqCst) {
                        eprintln!("OBS cannot connect yet: {error}");
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                }
            });
            Ok(())
        });
    // macOS ends the page's process when memory runs out, which leaves the window blank. That page is gone, so
    // allow exactly one more load of the same address.
    #[cfg(target_os = "macos")]
    let builder = builder.on_web_content_process_terminate(move |webview| {
        may_load.store(true, Ordering::SeqCst);
        if let Err(error) = webview.reload() {
            eprintln!("The page could not be loaded again: {error}");
        }
    });
    #[cfg(not(target_os = "macos"))]
    drop(may_load);
    #[cfg(not(feature = "remote-share-iroh"))]
    builder.run(context)?;
    #[cfg(feature = "remote-share-iroh")]
    {
        let latch = Arc::new(ExitLatch::new());
        builder.build(context)?.run(move |handle, event| {
            if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
                match latch.on_exit_requested() {
                    ExitRequestPolicy::PreventAndStartDrain => {
                        api.prevent_exit();
                        let handle = handle.clone();
                        let latch = latch.clone();
                        tauri::async_runtime::spawn(async move {
                            shutdown_iroh(&handle.state::<AppState>()).await;
                            latch.allow_controlled_exit();
                            handle.exit(code.unwrap_or(0));
                        });
                    }
                    ExitRequestPolicy::PreventWhileDraining => api.prevent_exit(),
                    ExitRequestPolicy::AllowControlledExit => {}
                }
            }
        });
    }
    Ok(())
}

fn main() {
    // WebKitGTK can hit a fatal Wayland protocol error on NVIDIA explicit sync.
    // Apply the narrow measured workaround before GTK/WebKit initialization. An
    // explicit user value, including `0`, always wins as an opt-out/override.
    let applied_nvidia_explicit_sync_workaround = configure_linux_webview_environment();

    let profile = match launcher::resolve_from_env() {
        Ok(profile) => profile,
        Err(error) => {
            eprintln!("Invalid launcher arguments: {error}");
            std::process::exit(2);
        }
    };
    // Before GTK starts, which sends this name with every window.
    #[cfg(target_os = "linux")]
    webkit2gtk::glib::set_prgname(Some(profile.desktop_entry()));

    // Install for both launchers before Tauri or logging initialization can panic.
    let cwd = std::env::current_dir().unwrap_or_default();
    let (log_dir, log_root_kind) = log_paths::resolve_log_root(&cwd, &log_paths::SystemLogEnv);
    retakeforge::diag::panic::install(
        log_dir.clone(),
        if profile.is_replay() {
            retakeforge::diag::schema::LauncherKind::Replay
        } else {
            retakeforge::diag::schema::LauncherKind::Studio
        },
    );

    #[cfg(target_os = "macos")]
    {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let path = retakeforge::host_command::with_homebrew(&path);
        // SAFETY: no other thread has started yet.
        unsafe { std::env::set_var("PATH", path) };
    }

    let context = || tauri::generate_context!();
    if profile.is_replay() {
        if let Err(error) = run_pilot(context()) {
            eprintln!("RetakeForge Replay unavailable: {error}");
            std::process::exit(1);
        }
        return;
    }

    // Initialize logging with both console and file output.
    // The root is resolved explicitly (see `log_paths`): a repo-root launch logs INSIDE the repo,
    // a `src-tauri/` launch logs at the repo root, and an installed launch logs under the
    // platform's per-user app-data directory. There is no cwd-parent guess — that old rule sent a
    // repo-root launch's logs to the repo's PARENT, so `logs/log-filter` was never read and the
    // playback-refusal diagnostics stayed suppressed at the default `info` level.
    std::fs::create_dir_all(&log_dir).ok();

    // File appender — daily rotation with RETENTION so the log dir doesn't grow without bound
    // (it did: 11 GB of un-pruned dailies back to Feb). `max_log_files` keeps only the N most
    // recent daily files; older ones are deleted on rotation. Overridable via
    // RETAKEFORGE_LOG_KEEP_DAYS (default 14). NOTE: this bounds the FILE COUNT, not a single day's
    // size — at the default `info` level a day is tens of MB, but a `debug`/`trace` directive in
    // logs/log-filter or RUST_LOG on a hot path can still balloon one file (see the Feb GB files).
    let keep_days: usize = std::env::var("RETAKEFORGE_LOG_KEEP_DAYS")
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(14);
    let file_appender = tracing_appender::rolling::Builder::new()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("retakeforge.log")
        .max_log_files(keep_days)
        .build(&log_dir)
        .expect("failed to initialize rolling log appender");
    let (file_writer, _guard) = tracing_appender::non_blocking(file_appender);

    // Log-filter resolution (allows setting a targeted filter before a run without env vars,
    // for example tuning log verbosity for a debugging run):
    //   1. RUST_LOG env (highest priority)
    //   2. `logs/log-filter` file: one-line tracing EnvFilter directive (# comments allowed)
    //   3. default "info"
    // Example logs/log-filter: retakeforge::project=debug,frontend=debug,retakeforge::rtmp=info
    // (Default "info" avoids verbose per-frame debug output.)
    let filter_file = log_dir.join("log-filter");
    let (env_filter, filter_src) = if let Ok(f) = EnvFilter::try_from_default_env() {
        (f, "RUST_LOG env".to_string())
    } else if let Ok(contents) = std::fs::read_to_string(&filter_file) {
        let directive = contents
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#'))
            .unwrap_or("info")
            .to_string();
        (
            EnvFilter::new(directive.clone()),
            format!("logs/log-filter → {directive}"),
        )
    } else {
        (EnvFilter::new("info"), "default (info)".to_string())
    };

    // Console layer - pretty output with colors
    let console_layer = fmt::layer()
        .with_target(true)
        .with_level(true)
        .with_ansi(true)
        .compact();

    // File layer - full details, no colors
    let file_layer = fmt::layer()
        .with_target(true)
        .with_level(true)
        .with_ansi(false)
        .with_writer(file_writer);

    tracing_subscriber::registry()
        .with(env_filter)
        .with(console_layer)
        .with(file_layer)
        .init();

    tracing::info!(
        "Logs writing to: {} ({})",
        log_dir.display(),
        log_root_kind.as_str()
    );
    tracing::info!(target: "observability", "Log filter: {}", filter_src);
    if applied_nvidia_explicit_sync_workaround {
        tracing::warn!(
            target: "observability",
            "Applied __NV_DISABLE_EXPLICIT_SYNC=1 for NVIDIA WebKitGTK on Wayland"
        );
    }

    let mut studio_context = context();
    launcher::configure_tauri_config(studio_context.config_mut(), profile)
        .expect("valid studio window configuration");

    let app = tauri::Builder::default()
        .plugin(launcher::single_instance_plugin(profile))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        // rfcache custom protocol (P1): raw-byte transport for fMP4 fragments / inits /
        // thumbnails — http://rfcache.localhost/… on Windows. Registered on the Builder
        // (before webview creation, a wry requirement); AppState is managed in setup below,
        // which completes before any page loads (state routes try_state → 503 regardless).
        .register_asynchronous_uri_scheme_protocol("rfcache", |ctx, request, responder| {
            protocol::handle(ctx.app_handle().clone(), request, responder)
        })
        .setup(|app| {
            tracing::info!("RetakeForge starting...");

            // Resolve app data directory for settings persistence
            let data_dir = app.path().app_data_dir().unwrap_or_else(|_| {
                std::env::current_dir().unwrap_or_default().join("retakeforge-data")
            });
            tracing::info!("App data directory: {}", data_dir.display());

            // Create and manage app state with data_dir
            app.manage(AppState::with_clip_folders(
                data_dir,
                clip_library::ClipFolders::for_app(app.path()),
            ));
            spawn_interlock_watch(app.handle().clone());
            #[cfg(feature = "remote-share-iroh")]
            remote_share_ipc::start_configured_listener(app.handle());
            // The forge UI drives its own global-shortcut set dynamically via the
            // global_shortcuts::set_global_shortcuts command (registered below).

            // Get app state and start RTMP server
            let state = app.state::<AppState>();
            state.obs_automation.start(app.handle().clone());
            let bundled_kwin_package = app
                .path()
                .resource_dir()
                .ok()
                .map(|root| {
                    root.join("resources")
                        .join("kwin")
                        .join("retakeforge-monitor-follow")
                })
                .filter(|path| path.join("metadata.json").is_file())
                .unwrap_or_else(|| {
                    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                        .join("resources")
                        .join("kwin")
                        .join("retakeforge-monitor-follow")
                });
            match state.obs_automation.sensor_ingress() {
                Ok(ingress) => state.kwin_sensor.start(ingress, bundled_kwin_package),
                Err(error) => tracing::warn!(
                    target: "retakeforge::obs",
                    "KWin sensor did not start: {error}"
                ),
            }
            let mut kwin_status = state.kwin_sensor.subscribe();
            let obs_automation_for_sensor_status = Arc::clone(&state.obs_automation);
            tauri::async_runtime::spawn(async move {
                loop {
                    let status = kwin_status.borrow_and_update().clone();
                    let available = status.supported_session && status.package_installed;
                    if obs_automation_for_sensor_status
                        .set_platform_sensor_available(available)
                        .await
                        .is_err()
                    {
                        break;
                    }
                    if kwin_status.changed().await.is_err() {
                        break;
                    }
                }
            });
            let rtmp_server = Arc::clone(&state.rtmp_server);

            // Subscribe to RTMP events. Live capture writes into both the legacy `session`
            // metadata and the `Project` model rendered by the UI, emitting "project-updated"
            // so `projectIpcLive.subscribe` reconciles changes into the store.
            let mut gop_rx = state.rtmp_server.subscribe();
            let session_for_gop = Arc::clone(&state.session);
            let app_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                use std::sync::atomic::Ordering::SeqCst;
                // The recording take = the Active take of the LAST segment (see project_commands
                // live_ensure_recording_take). The GOP handler just grows whatever that is, so
                // Retry / +Take / New-Segment (which swap the last-segment Active take) steer the
                // live recording with no shared pointer.
                loop {
                    match gop_rx.recv().await {
                        Ok(rtmp::RtmpEvent::StreamStarted { .. }) => {
                            let st = app_handle.state::<AppState>();
                            st.diag.record(retakeforge::diag::schema::DiagEvent::new(
                                retakeforge::diag::schema::DiagCategory::RsGop,
                                retakeforge::diag::schema::DiagEventKind::StreamStarted,
                            ).with_lane(retakeforge::diag::schema::DiagLane::Sticky));
                            // Streaming is ingest-only: do not auto-create a segment or take until
                            // the user explicitly presses "Start Recording". The ring buffer still
                            // fills so rewind stays available.
                            tracing::info!(target: "retakeforge::project", "Live: stream started → ingest only (awaiting Start Recording)");
                        }
                        Ok(rtmp::RtmpEvent::GopPushed {
                            seq,
                            generation,
                            epoch_id,
                            pts_ms,
                            gop,
                            source_id,
                        }) => {
                            let st = app_handle.state::<AppState>();
                            let event_apply = st.rtmp_server.lock_event_apply_transaction().await;
                            use buffer::GopBuffer as _;
                            let current_generation = st.buffer.ingest_generation();
                            if !rtmp::gop_generation_is_current(generation, current_generation) {
                                tracing::warn!(
                                    "Dropping stale GOP event seq {} from generation {} (current {})",
                                    seq,
                                    generation,
                                    current_generation
                                );
                                continue;
                            }
                            // OLD session system (export/replay) — unchanged.
                            if let Ok(mut session) = session_for_gop.write() {
                                if session.segments.is_empty() {
                                    session.create_segment(None);
                                }
                                session.on_gop_pushed(pts_ms);
                            }
                            // Assign a GOP to a take only when recording is armed and not paused.
                            // Streaming without recording is ingest-only; pausing halts assignment.
                            // `seq` is assigned atomically at the push site to avoid event-queue races.
                            let armed = st.assignment_started.load(SeqCst);
                            let paused = st.is_paused.load(SeqCst);
                            st.diag.record(
                                retakeforge::diag::schema::DiagEvent::new(
                                    retakeforge::diag::schema::DiagCategory::RsGop,
                                    retakeforge::diag::schema::DiagEventKind::GopPushed,
                                )
                                .with_metrics(
                                    seq as i64,
                                    gop.duration.as_millis() as i64,
                                    gop.size().min(u32::MAX as usize) as u32,
                                )
                                .with_flags((u32::from(armed)) | (u32::from(paused) << 1)),
                            );
                            // Disk spool: a Project range is authoritative only after its GOP
                            // payload commits. Missing, poisoned, or failing spool state fails closed.
                            let spool_commit = if armed && !paused {
                                match st.spool.lock() {
                                    Err(error) => Err(format!("GOP spool lock poisoned: {error}")),
                                    Ok(mut slot) => match slot.as_mut() {
                                        None => Err("GOP spool is unavailable".to_string()),
                                        Some(spool) => match st.buffer.codec_epoch(epoch_id) {
                                            None => Err(format!(
                                                "codec epoch {epoch_id} is unavailable for seq {seq}"
                                            )),
                                            // F5: the spool refuses payloads whose source identity
                                            // differs from the identity in its sidecar, so a take can
                                            // never be extended by footage the spool cannot prove.
                                            Some(epoch) => spool
                                                .append_evidenced_from_source(
                                                    seq, epoch_id, &gop, &epoch, source_id,
                                                )
                                                .map_err(|error| error.to_string()),
                                        },
                                    },
                                }
                            } else {
                                Ok(())
                            };
                            let gated = project_commands::after_durable_gop_commit(
                                &st.assignment_started,
                                &st.recording_integrity_error,
                                armed,
                                paused,
                                spool_commit,
                                || {
                                    // CONTINUE-the-take latch is consumed only after durable gating.
                                    let resume_continue =
                                        !paused && st.resume_pending.swap(false, SeqCst);
                                    if let Ok(mut proj) = st.project.write() {
                                        let now = chrono::Utc::now().to_rfc3339();
                                        // F5: bind the take from the committed event's OWN
                                        // source id, never from whichever ring/spool is active
                                        // when this (possibly delayed) event is dequeued.
                                        match project_commands::live_apply_gop(
                                            &mut proj,
                                            !armed || paused,
                                            seq,
                                            pts_ms,
                                            gop.duration.as_millis() as u64,
                                            resume_continue,
                                            source_id,
                                            &now,
                                        ) {
                                            Ok(true) => Ok(Some(proj.clone())),
                                            Ok(false) => Ok(None),
                                            Err(bind) => Err(bind.to_string()),
                                        }
                                    } else {
                                        Ok(None)
                                    }
                                },
                            );
                            // A source-binding refusal is a recording integrity failure too:
                            // the Project stays untouched and assignment disarms fail closed.
                            let gated = match gated {
                                Ok(Ok(snap)) => Ok(snap),
                                Ok(Err(bind_error)) => {
                                    st.assignment_started.store(false, SeqCst);
                                    st.recording_integrity_error.store(true, SeqCst);
                                    Err(bind_error)
                                }
                                Err(error) => Err(error),
                            };
                            let (snap, integrity_failure) = match gated {
                                Ok(snap) => (snap, None),
                                Err(error) => {
                                    st.resume_pending.store(false, SeqCst);
                                    tracing::error!(
                                        "Recording integrity failure at GOP seq {}: {}. Assignment disarmed; ring ingest continues.",
                                        seq,
                                        error
                                    );
                                    (None, Some(error))
                                }
                            };
                            drop(event_apply);
                            if integrity_failure.is_some() {
                                if let Err(error) = st.obs_automation.assignment_changed(false).await {
                                    tracing::warn!(target: "retakeforge::obs", "assignment safety clear failed: {error}");
                                }
                            }
                            if let Some(p) = snap {
                                // Autosave per assigned GOP (~1/s) so a crash mid-recording
                                // preserves curation up to the latest GOP.
                                project_commands::autosave_project(&st, &p);
                                let _ = app_handle.emit("project-updated", &p);
                            }
                        }
                        Ok(rtmp::RtmpEvent::StreamStopped { last_pts_ms }) => {
                            if let Ok(mut session) = session_for_gop.write() {
                                session.end_current_take(last_pts_ms);
                                tracing::info!("Closed active take on stream stop (last_pts_ms={})", last_pts_ms);
                            }
                            // NEW model: the recorded take keeps its content + Active state (a
                            // good part); it's just no longer RECORDING. Clear recording_take_id so
                            // nothing is "growing" and the transport's recording indicator turns
                            // off. Status → Draft (not recording, has content to curate). Disarm
                            // assignment so a later stream start is ingest-only until Start Recording.
                            let st = app_handle.state::<AppState>();
                            st.diag.record(
                                retakeforge::diag::schema::DiagEvent::new(
                                    retakeforge::diag::schema::DiagCategory::RsGop,
                                    retakeforge::diag::schema::DiagEventKind::StreamStopped,
                                )
                                .with_lane(retakeforge::diag::schema::DiagLane::Sticky)
                                .with_metrics(last_pts_ms as i64, 0, 0),
                            );
                            // delayed terminal header and flushes the sub-checkpoint assignment tail.
                            let terminal_spool = match st.spool.lock() {
                                Err(error) => Err(format!("GOP spool lock poisoned: {error}")),
                                Ok(mut slot) => match slot.as_mut() {
                                    None => Ok(()),
                                    Some(spool) => spool
                                        .merge_codec_sidecar(&st.buffer.codec_epochs())
                                        .and_then(|()| spool.flush_codec_sidecar())
                                        .map_err(|error| error.to_string()),
                                },
                            };
                            if let Err(error) = terminal_spool {
                                st.recording_integrity_error.store(true, SeqCst);
                                tracing::error!(
                                    "Recording integrity failure while finalizing codec sidecar: {}",
                                    error
                                );
                            }
                            st.assignment_started.store(false, SeqCst);
                            if let Err(error) = st.obs_automation.assignment_changed(false).await {
                                tracing::warn!(target: "retakeforge::obs", "assignment safety clear failed: {error}");
                            }
                            let snap = if let Ok(mut proj) = st.project.write() {
                                // Drop any empty placeholder recording take (for example, created
                                // while paused without receiving a GOP) so it does not remain as a
                                // 00:00 row after stream stop.
                                project_commands::remove_empty_recording_take(&mut proj);
                                // Stamp the recording take with the stream's final pts (exact
                                // encoder stop time rather than a later stats poll), if it was not
                                // dropped as an empty placeholder above.
                                if let Some(tid) = proj.recording_take_id {
                                    if let Some(t) = proj
                                        .segments
                                        .iter_mut()
                                        .flat_map(|s| s.takes.iter_mut())
                                        .find(|t| t.id == tid)
                                    {
                                        if t.press_ended_ms.is_none() {
                                            t.press_ended_ms = Some(last_pts_ms);
                                        }
                                    }
                                }
                                proj.recording_take_id = None;
                                // Clear segment and take-level recording anchors so a previous
                                // session's anchor does not silently redirect the next Start Recording.
                                proj.recording_segment_id = None;
                                proj.recording_insert_after = None;
                                proj.status = crate::types::ProjectStatus::Draft;
                                proj.modified_at = chrono::Utc::now().to_rfc3339();
                                Some(proj.clone())
                            } else { None };
                            if let Some(p) = snap {
                                project_commands::autosave_project(&st, &p);
                                let _ = app_handle.emit("project-updated", &p);
                            }
                            tracing::info!(target: "retakeforge::project", "Live: stream stopped");
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            let st = app_handle.state::<AppState>();
                            st.diag.record(
                                retakeforge::diag::schema::DiagEvent::new(
                                    retakeforge::diag::schema::DiagCategory::RsGop,
                                    retakeforge::diag::schema::DiagEventKind::GopLag,
                                )
                                .with_outcome(retakeforge::diag::schema::DiagOutcome::Error)
                                .with_metrics(n as i64, 0, 0),
                            );
                            st.assignment_started.store(false, SeqCst);
                            st.resume_pending.store(false, SeqCst);
                            st.recording_integrity_error.store(true, SeqCst);
                            tracing::error!(
                                "Authoritative GOP receiver lagged by {} event(s). Assignment disarmed; recording integrity requires recovery.",
                                n
                            );
                            if let Err(error) = st.obs_automation.assignment_changed(false).await {
                                tracing::warn!(target: "retakeforge::obs", "assignment safety clear failed: {error}");
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        _ => {} // Skip other events
                    }
                }
            });

            // Start RTMP server in background. RETRY with backoff: when dev.bat relaunches while
            // the previous instance is still shutting down, the old process briefly holds port
            // 1935 — a single failed bind (os error 10048) used to permanently kill the listener
            // for the whole session (OBS: "stuck connecting" → "failed to connect"). Now we keep
            // retrying so the listener comes up as soon as the port frees.
            let stats_for_rtmp = Arc::clone(&state.stats);
            tauri::async_runtime::spawn(async move {
                use std::sync::atomic::Ordering::SeqCst;
                tracing::info!("Starting RTMP server on port 1935...");
                let mut attempt: u32 = 0;
                loop {
                    match rtmp_server.start().await {
                        Ok(()) => break, // clean shutdown (running flag cleared)
                        Err(e) => {
                            attempt += 1;
                            // Surface to the UI: "no stream" is otherwise silent + unexplained
                            // (the stream is hitting whichever instance DID bind the port).
                            stats_for_rtmp.rtmp_bind_failed.store(true, SeqCst);
                            let wait = std::cmp::min(2 * attempt as u64, 10);
                            // De-spam: loud on the FIRST failure, then only ~once a minute — the
                            // old code logged an identical ERROR every 10s (275 lines / 45 min,
                            // burying the rest of the log).
                            if attempt == 1 || attempt % 6 == 0 {
                                tracing::error!(
                                    "RTMP server can't bind port 1935 (attempt {}): {} — another RetakeForge instance is almost certainly still holding it. Close the other instance (or stale process). Retrying every {}s.",
                                    attempt, e, wait
                                );
                            }
                            tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                        }
                    }
                }
            });

            // Auto-save session periodically
            let session_for_save = Arc::clone(&state.session);
            let data_dir_for_save = state.data_dir.clone();
            let auto_save_interval = {
                let settings = state.settings.read().unwrap();
                settings.auto_save_interval_seconds
            };
            if auto_save_interval > 0 {
                tauri::async_runtime::spawn(async move {
                    let sessions_dir = data_dir_for_save.join("sessions");
                    let auto_save_path = sessions_dir.join("_autosave.json");
                    loop {
                        tokio::time::sleep(std::time::Duration::from_secs(auto_save_interval)).await;
                        if let Ok(session) = session_for_save.read() {
                            if !session.segments.is_empty() {
                                let mut file = segment::SessionFile::new(&session);
                                if let Err(e) = file.save(&auto_save_path) {
                                    tracing::warn!("Auto-save failed: {}", e);
                                } else {
                                    tracing::debug!("Auto-saved session ({} segments)", session.segments.len());
                                }
                            }
                        }
                    }
                });
                tracing::info!("Auto-save enabled: every {}s", auto_save_interval);
            }

            // Get main window for emitting events
            let main_window = app.get_webview_window("main").unwrap();

            // Linux/WebKitGTK only: `navigator.mediaDevices.getUserMedia` requires both
            // WebKitSettings `enable-media-stream` and a `permission-request` handler. wry 0.58 sets
            // up neither here (it only connects a handler that is given to the window builder).
            // Enable both scoped strictly to video-only requests for the opt-in virtual-camera
            // live monitor; deny all other requests fail-closed.
            #[cfg(target_os = "linux")]
            {
                // webkit2gtk re-exports glib (same version wry's tree uses); `Cast` supplies
                // `downcast_ref`, the Ext traits supply settings/permission access.
                use webkit2gtk::glib::prelude::Cast as _;
                use webkit2gtk::{
                    PermissionRequestExt, SettingsExt, UserMediaPermissionRequest,
                    UserMediaPermissionRequestExt, WebViewExt,
                };
                if let Err(error) = main_window.with_webview(|platform_webview| {
                    let webview = platform_webview.inner();
                    if let Some(settings) = webview.settings() {
                        settings.set_enable_media_stream(true);
                        // Plain crate target (NOT retakeforge::webview): this line must survive
                        // any logs/log-filter target allowlist, so a log read-back can always
                        // confirm the media-stream setting was applied.
                        tracing::info!(
                            "Webview media-stream setting applied (enable-media-stream=true)"
                        );
                        tracing::info!(
                            target: "retakeforge::webview",
                            "WebKitSettings enable-media-stream enabled (virtual-camera live monitor)"
                        );
                    } else {
                        tracing::warn!(
                            target: "retakeforge::webview",
                            "WebKitSettings unavailable; getUserMedia stays unavailable in this webview"
                        );
                    }
                    webview.connect_permission_request(move |_, request| {
                        let user_media = request.downcast_ref::<UserMediaPermissionRequest>();
                        let (is_user_media, wants_video, wants_audio) = match user_media {
                            Some(user_media) => {
                                (true, user_media.is_for_video_device(), user_media.is_for_audio_device())
                            }
                            None => (false, false, false),
                        };
                        if is_user_media && wants_video && !wants_audio {
                            tracing::info!(
                                target: "retakeforge::webview",
                                "User-media permission request allowed (video only)"
                            );
                            request.allow();
                            true
                        } else {
                            tracing::debug!(
                                target: "retakeforge::webview",
                                "Permission request denied (user_media={is_user_media}, video={wants_video}, audio={wants_audio})"
                            );
                            request.deny();
                            true
                        }
                    });
                }) {
                    tracing::warn!(
                        target: "retakeforge::webview",
                        "Failed to configure webview media settings: {error}"
                    );
                }
            }

            // Register global shortcuts
            // Ctrl+Shift+R: Trigger default rewind (configurable amount)
            let rewind_shortcut = Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyR);
            let window_for_rewind = main_window.clone();

            app.global_shortcut().on_shortcut(rewind_shortcut, move |_app, shortcut, event| {
                if event.state == ShortcutState::Pressed {
                    tracing::info!("Global shortcut triggered: {:?}", shortcut);
                    // Emit event to frontend to trigger rewind
                    if let Err(e) = window_for_rewind.emit("global-rewind", ()) {
                        tracing::error!("Failed to emit rewind event: {}", e);
                    }
                }
            })?;

            tracing::info!("Registered global shortcut: Ctrl+Shift+R for rewind");

            // Ctrl+Shift+M: Set a marker at current buffer position
            let marker_shortcut = Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyM);
            let window_for_marker = main_window.clone();

            app.global_shortcut().on_shortcut(marker_shortcut, move |_app, shortcut, event| {
                if event.state == ShortcutState::Pressed {
                    tracing::info!("Global shortcut triggered: {:?}", shortcut);
                    if let Err(e) = window_for_marker.emit("global-marker", ()) {
                        tracing::error!("Failed to emit marker event: {}", e);
                    }
                }
            })?;

            tracing::info!("Registered global shortcut: Ctrl+Shift+M for marker");

            // Ctrl+Z and Ctrl+Shift+Z are intentionally not registered as OS-global shortcuts:
            // Win32 RegisterHotKey is exclusive, so grabbing them globally hijacks undo/redo
            // from other apps and prevents the webview's in-app undo/redo handler from firing.

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::connect_obs,
            commands::disconnect_obs,
            commands::get_status,
            commands::rewind,
            commands::get_buffer_info,
            commands::export_recording,
            commands::export_project,
            commands::clear_buffer,
            commands::get_stream_stats,
            commands::pause_buffer,
            commands::resume_buffer,
            commands::get_gop_list,
            commands::rewind_to_position,
            commands::add_marker,
            commands::execute_marker,
            commands::remove_marker,
            commands::get_markers,
            commands::rewind_to_marker,
            commands::log_frontend,
            commands::exclude_range,
            commands::include_range,
            commands::undo_edit,
            commands::redo_edit,
            commands::get_edit_state,
            commands::clear_edit_history,
            commands::get_gop_thumbnail,
            commands::get_seq_thumbnail,
            commands::mirror_status,
            commands::mirror_start,
            commands::mirror_stop,
            commands::get_mirror_frame,
            commands::get_latest_thumbnail,
            commands::get_settings,
            commands::get_data_dir,
            commands::update_settings,
            commands::media_backend_registry,
            commands::set_media_backend,
            commands::get_session,
            commands::create_segment,
            commands::retry_take,
            commands::set_take_state,
            commands::reorder_segments,
            commands::move_take,
            commands::rename_segment,
            commands::get_export_preview,
            commands::get_fmp4_init_segment,
            commands::get_fmp4_media_segment,
            commands::get_fmp4_audio_init_segment,
            commands::get_gop_durations,
            commands::get_playback_plan_evidence,
            commands::get_fmp4_audio_segment,
            #[cfg(debug_assertions)]
            commands::debug_dump_fmp4,
            commands::save_session,
            commands::list_sessions,
            commands::load_session,
            project_commands::project_get,
            #[cfg(debug_assertions)]
            project_commands::project_seed_demo,
            project_commands::project_set_take_state,
            project_commands::project_move_segment,
            project_commands::project_rename_segment,
            project_commands::project_abandon_active,
            project_commands::project_toggle_promote,
            project_commands::project_set_marker_label,
            project_commands::project_move_take_to,
            project_commands::project_delete_take,
            project_commands::project_delete_segment,
            project_commands::project_create_segment,
            project_commands::project_start_recording,
            project_commands::project_retry,
            project_commands::project_new_take,
            project_commands::project_record_into_segment,
            project_commands::project_set_anchor,
            project_commands::project_set_anchor_take,
            project_commands::project_record_after_take,
            project_commands::project_undo,
            project_commands::project_redo,
            project_commands::project_new,
            project_commands::project_move_segment_to,
            project_commands::projects_list,
            project_commands::project_create,
            project_commands::project_open,
            project_commands::project_rename_file,
            project_commands::project_delete,
            project_commands::archived_projects_list,
            project_commands::project_restore,
            project_commands::archived_project_delete,
            project_commands::project_add_marker,
            project_commands::project_execute_marker,
            global_shortcuts::set_global_shortcuts,
            global_shortcuts::configure_global_shortcuts,
            obs_session::integration_report::obs_integration_report,
            obs_control::obs_status,
            obs_control::obs_launch,
            obs_control::obs_get_custom_path,
            obs_control::obs_pick_custom_path,
            obs_control::obs_clear_custom_path,
            obs_control::obs_start_stream,
            obs_control::obs_stop_stream,
            obs_control::obs_start_record,
            obs_control::obs_stop_record,
            obs_control::obs_start_virtual_cam,
            obs_control::obs_stop_virtual_cam,
            obs_control::obs_list_scenes,
            obs_control::obs_switch_scene,
            obs_control::obs_point_stream_to_local,
            obs_automation::obs_automation_probe,
            obs_automation::obs_automation_execute,
            obs_automation::monitor_follow::obs_automation_state,
            obs_automation::monitor_follow::obs_automation_set_monitor_switching_allowed,
            obs_automation::monitor_follow::obs_automation_resume_follow,
            obs_automation::kwin_sensor::monitor_follow_setup_state,
            obs_automation::kwin_sensor::monitor_follow_create_scenes,
            obs_automation::kwin_sensor::monitor_follow_verify_bindings,
            obs_automation::kwin_sensor::monitor_follow_invalidate_bindings,
            obs_automation::kwin_sensor::kwin_sensor_status,
            obs_automation::kwin_sensor::kwin_sensor_setup,
            obs_automation::kwin_sensor::kwin_sensor_disable,
            obs_automation::kwin_sensor::kwin_sensor_remove,
            obs_meter::obs_meter_start,
            obs_meter::obs_meter_stop,
            obs_meter::get_audio_levels,
            delay::delay_step,
            delay::save_step,
            delay::review_step,
            delay::meta::meta_step,
            delay::take_thumb::review_thumb_step,
            delay::packs::pack_step,
            capture::ipc::capture_step,
            delay::get_delay_target_seq,
            delay::delay_session_start,
            delay::delay_session_stop,
            delay::delay_session_query,
            transcription::commands::transcription_start,
            transcription::commands::transcription_cancel,
            transcription::commands::transcription_status,
            transcription::commands::transcript_load,
            transcription::commands::transcription_model_status,
            transcription::commands::transcription_model_import,
            diag_ipc::diag_clock,
            diag_ipc::diag_freeze_bundle,
            diag_ipc::diag_discard_bundle,
            diag_ipc::diag_export_bundle,
            launcher::launcher_info,
            updater_ipc::updater_status,
            updater_ipc::updater_set_config,
            updater_ipc::updater_check,
            updater_ipc::updater_stage,
            updater_ipc::updater_verify_local_bundle,
            updater_ipc::updater_set_defer_apply,
            updater_ipc::updater_apply_staged,
            updater_ipc::updater_discard_staged,
            remote_share_ipc::remote_share_status,
            remote_share_ipc::remote_share_begin_pairing,
            remote_share_ipc::remote_share_enroll_device,
            remote_share_ipc::remote_share_revoke_device,
            remote_share_ipc::remote_share_prepare_release,
            remote_share_ipc::remote_share_confirm_and_publish,
            remote_share_ipc::remote_share_retry_release,
            remote_share_ipc::remote_share_revoke_release,
            remote_share_ipc::remote_share_cleanup_release,
            remote_share_ipc::remote_share_audit_log,
            remote_share_ipc::remote_share_recipient_identity,
            remote_share_ipc::remote_share_compute_safety_code,
            remote_share_ipc::remote_share_pull_mailbox_release,
            remote_share_ipc::remote_share_direct_handoff,
            remote_share_ipc::remote_share_pull_direct_release,
            remote_share_ipc::remote_share_open_local_bundle,
            remote_share_ipc::remote_share_update_transport,
        ])
        .build(studio_context)
        .expect("error while building tauri application");

    let exit_latch = Arc::new(ExitLatch::new());
    app.run(move |app_handle, event| {
        if let tauri::RunEvent::ExitRequested { api, .. } = event {
            match exit_latch.on_exit_requested() {
                ExitRequestPolicy::PreventAndStartDrain => {
                    api.prevent_exit();
                    let app_handle = app_handle.clone();
                    let exit_latch = Arc::clone(&exit_latch);
                    tauri::async_runtime::spawn(async move {
                        transcription::commands::shutdown_and_wait(&app_handle).await;
                        let state = app_handle.state::<AppState>();
                        #[cfg(feature = "remote-share-iroh")]
                        shutdown_iroh(&state).await;
                        state.kwin_sensor.shutdown().await;
                        state.obs_automation.shutdown().await;
                        state.diag.shutdown();
                        // Flush the active spool's codec sidecar before exit. Periodic checkpoints
                        // run every 64 GOPs / 30 s, so quitting a short session without a terminal
                        // flush would leave empty `ranges` on disk and break codec provenance on
                        // restart. Uses the same terminal merge as StreamStopped.
                        let terminal_flush = match state.spool.lock() {
                            Err(error) => Err(format!("GOP spool lock poisoned: {error}")),
                            Ok(mut slot) => match slot.as_mut() {
                                None => Ok(()),
                                Some(spool) => spool
                                    .merge_codec_sidecar(&state.buffer.codec_epochs())
                                    .and_then(|()| spool.flush_codec_sidecar())
                                    .map_err(|error| error.to_string()),
                            },
                        };
                        if let Err(error) = terminal_flush {
                            tracing::error!(
                                "Recording integrity failure while finalizing codec sidecar at exit: {}",
                                error
                            );
                        }
                        exit_latch.allow_controlled_exit();
                        app_handle.exit(0);
                    });
                }
                ExitRequestPolicy::PreventWhileDraining => api.prevent_exit(),
                ExitRequestPolicy::AllowControlledExit => {}
            }
        }
    });
}

#[cfg(test)]
mod exit_latch_tests {
    use super::{ExitLatch, ExitRequestPolicy};

    #[test]
    fn every_exit_is_prevented_until_the_controlled_exit_is_armed() {
        let latch = ExitLatch::new();
        assert_eq!(
            latch.on_exit_requested(),
            ExitRequestPolicy::PreventAndStartDrain
        );
        assert_eq!(
            latch.on_exit_requested(),
            ExitRequestPolicy::PreventWhileDraining
        );
        assert_eq!(
            latch.on_exit_requested(),
            ExitRequestPolicy::PreventWhileDraining
        );
        latch.allow_controlled_exit();
        assert_eq!(
            latch.on_exit_requested(),
            ExitRequestPolicy::AllowControlledExit
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod startup_environment_tests {
    use super::{
        other_card_has_screen, should_disable_nvidia_explicit_sync, webkit_nvidia_settings,
    };

    const UBUNTU: &str = "NAME=\"Ubuntu\"\nID=ubuntu\nID_LIKE=debian\n";
    const FEDORA: &str = "ID=fedora\nVARIANT_ID=ubuntu\n";

    #[test]
    fn ubuntu_webkit_gets_its_drawing_back_with_nvidia() {
        let names = |settings: &[(&'static str, &str)]| -> Vec<_> {
            settings.iter().map(|(name, _)| *name).collect()
        };
        for system in [
            UBUNTU,
            "ID=debian",
            "ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n",
        ] {
            assert_eq!(
                names(webkit_nvidia_settings(true, false, system, false, false)),
                [
                    "WEBKIT_FORCE_DMABUF_RENDERER",
                    "WEBKIT_DMABUF_RENDERER_FORCE_SHM"
                ],
                "{system}"
            );
        }
        // The AppImage brings Ubuntu's WebKit to every system and every set of cards.
        assert_eq!(
            names(webkit_nvidia_settings(true, true, FEDORA, true, false)).len(),
            2
        );
    }

    #[test]
    fn webkit_is_left_alone_when_it_does_not_need_help() {
        let none: &[(&str, &str)] = &[];
        // No NVIDIA driver.
        assert_eq!(
            webkit_nvidia_settings(false, false, UBUNTU, false, false),
            none
        );
        assert_eq!(
            webkit_nvidia_settings(false, true, UBUNTU, false, false),
            none
        );
        // Fedora does not change WebKit. An unreadable system name is not a reason to guess.
        assert_eq!(
            webkit_nvidia_settings(true, false, FEDORA, false, false),
            none
        );
        assert_eq!(webkit_nvidia_settings(true, false, "", false, false), none);
        // Another card draws.
        assert_eq!(
            webkit_nvidia_settings(true, false, UBUNTU, true, false),
            none
        );
        // The person decided.
        assert_eq!(
            webkit_nvidia_settings(true, false, UBUNTU, false, true),
            none
        );
        assert_eq!(
            webkit_nvidia_settings(true, true, UBUNTU, false, true),
            none
        );
    }

    #[test]
    fn only_a_connected_screen_on_another_card_counts() {
        let drm = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = drm.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        assert!(!other_card_has_screen(&drm.path().join("missing")));
        write("card0/device/vendor", "0x8086\n");
        write("card0-eDP-1/status", "disconnected\n");
        write("card1/device/vendor", "0x10de\n");
        write("card1-DP-1/status", "connected\n");
        // A USB display adapter has no vendor and does not draw.
        write("card2-DVI-I-1/status", "connected\n");
        assert!(!other_card_has_screen(drm.path()));
        write("card0-eDP-1/status", "connected\n");
        assert!(other_card_has_screen(drm.path()));
    }

    #[test]
    fn applies_only_to_nvidia_wayland_without_an_override() {
        assert!(should_disable_nvidia_explicit_sync(
            Some("wayland"),
            None,
            None,
            None,
            true,
        ));
        assert!(should_disable_nvidia_explicit_sync(
            None,
            Some("wayland-0"),
            Some("wayland,x11"),
            None,
            true,
        ));
        assert!(!should_disable_nvidia_explicit_sync(
            Some("wayland"),
            Some("wayland-0"),
            Some("x11"),
            None,
            true,
        ));
        assert!(!should_disable_nvidia_explicit_sync(
            Some("x11"),
            None,
            None,
            None,
            true,
        ));
        assert!(!should_disable_nvidia_explicit_sync(
            Some("wayland"),
            None,
            None,
            None,
            false,
        ));
    }

    #[test]
    fn explicit_user_value_always_wins() {
        assert!(!should_disable_nvidia_explicit_sync(
            Some("wayland"),
            Some("wayland-0"),
            None,
            Some("0"),
            true,
        ));
        assert!(!should_disable_nvidia_explicit_sync(
            Some("wayland"),
            Some("wayland-0"),
            None,
            Some("1"),
            true,
        ));
    }
}

#[cfg(test)]
mod release_command_surface_tests {
    fn studio_handler_lines() -> Vec<String> {
        let src = include_str!("main.rs");
        let after_marker = src
            .split(".invoke_handler(tauri::generate_handler![")
            .nth(2)
            .expect("Studio invoke_handler block");
        let body = after_marker
            .split("])")
            .next()
            .expect("Studio invoke_handler closing bracket");
        body.lines().map(|l| l.trim().to_string()).collect()
    }

    fn replay_handler_body() -> &'static str {
        let src = include_str!("main.rs");
        let after_marker = src
            .split(".invoke_handler(tauri::generate_handler![")
            .nth(1)
            .expect("Replay invoke_handler block");
        after_marker
            .split("])")
            .next()
            .expect("Replay invoke_handler closing bracket")
    }

    #[test]
    fn debug_only_commands_are_gated_out_of_release_builds() {
        let studio = studio_handler_lines();
        let replay = replay_handler_body();

        for cmd in [
            "commands::debug_dump_fmp4,",
            "project_commands::project_seed_demo,",
        ] {
            let idx = studio
                .iter()
                .position(|line| line == cmd)
                .unwrap_or_else(|| panic!("expected {cmd} in Studio handler"));
            assert!(
                idx > 0 && studio[idx - 1] == "#[cfg(debug_assertions)]",
                "{cmd} must be gated immediately with #[cfg(debug_assertions)]"
            );
            assert!(
                !replay.contains(cmd.trim_end_matches(',')),
                "{cmd} must never be registered in Replay"
            );
        }

        for normal in [
            "commands::get_status,",
            "commands::load_session,",
            "obs_control::obs_launch,",
            "obs_control::obs_get_custom_path,",
            "obs_control::obs_pick_custom_path,",
            "obs_control::obs_clear_custom_path,",
        ] {
            let idx = studio
                .iter()
                .position(|line| line == normal)
                .unwrap_or_else(|| panic!("expected normal command {normal} in Studio handler"));
            assert!(
                idx == 0 || studio[idx - 1] != "#[cfg(debug_assertions)]",
                "normal command {normal} must remain registered in release builds"
            );
        }
    }

    #[test]
    fn unused_shell_plugin_is_not_registered() {
        let prod_src = include_str!("main.rs")
            .split("#[cfg(test)]")
            .next()
            .expect("production main.rs source");
        assert!(
            !prod_src.contains("tauri_plugin_shell::init"),
            "unused tauri_plugin_shell must not be initialized"
        );
    }

    #[test]
    fn tauri_config_disables_global_tauri_and_sets_strict_csp() {
        let config: tauri::Config =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert!(!config.app.with_global_tauri);
        let csp = config
            .app
            .security
            .csp
            .expect("production CSP must not be null")
            .to_string();
        assert!(csp.contains("script-src 'self'"), "CSP: {csp}");
        assert!(!csp.contains("unsafe-eval"), "CSP: {csp}");
    }
}
