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
mod history;
mod launcher;
mod local_log;
mod log_paths;
mod log_redact;
mod marks;
mod mirror;
mod obs_automation;
mod obs_control;
mod obs_meter;
mod obs_session;
mod playback_plan;
mod project_commands;
mod project_ops;
mod protocol;
mod recording;
mod remote_share_ipc;
mod rewind;
mod saver;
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
    /// Tracks queued pre-pause groups draining to disk after Pause is pressed.
    pub pause_barrier: recording::PauseBarrier,
    /// Whether assignment (buffer to takes) has been explicitly started. Streaming alone is
    /// ingest-only; the user presses "Start Recording" to begin growing takes. Defaults to false,
    /// set true by `start_recording`, and cleared on stream stop or project load.
    pub assignment_started: Arc<AtomicBool>,
    /// Sticky fail-closed signal for lossy event delivery or durable spool failures.
    pub recording_integrity_error: AtomicBool,
    /// Why the last recording ended, for the page. Stays until Start Recording, another project or
    /// the person closes the message. Runtime only.
    pub recording_stop: std::sync::Mutex<Option<recording::RecordingStop>>,
    /// Seconds of footage that still fit on the disk at the bitrate of the stream, from the last
    /// saved group. `recording::SPACE_UNKNOWN` while nothing is recorded.
    pub recording_space_left_s: AtomicU64,
    /// Asks the system for the free bytes on the disk of a path. A field so that tests can fill it.
    pub free_space: fn(&std::path::Path) -> Option<u64>,
    pub disk: Arc<recording::DiskWatch>,
    /// Takes of the open project whose footage is not on the disk as a whole.
    pub takes_missing_footage: std::sync::atomic::AtomicU32,
    /// Marks set while recording whose group is not saved yet, and where the last group ended on the
    /// clock of the stream. Runtime only.
    pub open_marks: std::sync::Mutex<Vec<marks::OpenMark>>,
    pub last_group_end_ms: AtomicU64,
    /// Counts the streams since launch. Group numbers go on across a reconnect, so this is what
    /// tells the page that a new stream began.
    pub stream_session: AtomicU64,
    /// Pause-epoch latch (`0` = idle, `> 0` = pause epoch of the pending continue-mode resume).
    /// Cleared only by the first assigned GOP of the matching pause epoch so an earlier Resume's
    /// queued GOP cannot clear a later Resume's latch. Runtime only.
    pub resume_pending: Arc<AtomicU64>,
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
    /// The last autosave failed, so the file on disk is older than the project in memory.
    pub autosave_failed: AtomicBool,
    /// Writes the project while recording goes on, away from the task that receives the groups.
    pub saver: saver::Saver,
    /// Tests: how long a save takes on a slow disk, and how many there were.
    #[cfg(test)]
    pub slow_save_ms: AtomicU64,
    #[cfg(test)]
    pub saves: AtomicU64,
    /// Pre-mutation snapshots of `Project` for undo/redo, pushed on user verbs (not per-GOP
    /// growth) and bounded in size.
    pub undo_stack: std::sync::Mutex<Vec<history::Step>>,
    pub redo_stack: std::sync::Mutex<Vec<history::Step>>,
    /// Times of the groups saved since launch, for Rewind and for undoing it. Pause, Resume, clearing
    /// the buffer and a new recording leave it alone: the steps above can still name these groups.
    pub saved_groups: std::sync::Mutex<rewind::SavedGroups>,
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
        let (log_dir, _) = local_log::root();
        let launcher = if pilot.is_some() {
            retakeforge::diag::schema::LauncherKind::Replay
        } else {
            retakeforge::diag::schema::LauncherKind::Studio
        };
        let diag = retakeforge::diag::DiagRecorder::start(launcher);
        tracing::info!(name: "rf.clock_sync", node_us=diag.now_us());
        retakeforge::diag::panic::attach_recorder(&diag);
        let app = Self {
            buffer,
            rtmp_server,
            stats,
            is_paused,
            pause_barrier: Default::default(),
            assignment_started,
            recording_integrity_error: AtomicBool::new(false),
            recording_stop: std::sync::Mutex::new(None),
            recording_space_left_s: AtomicU64::new(recording::SPACE_UNKNOWN),
            free_space: recording::free_space,
            disk: Default::default(),
            takes_missing_footage: std::sync::atomic::AtomicU32::new(0),
            open_marks: std::sync::Mutex::new(Vec::new()),
            last_group_end_ms: AtomicU64::new(0),
            stream_session: AtomicU64::new(0),
            resume_pending: Arc::new(AtomicU64::new(0)),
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
            autosave_failed: AtomicBool::new(false),
            saver: Default::default(),
            #[cfg(test)]
            slow_save_ms: AtomicU64::new(0),
            #[cfg(test)]
            saves: AtomicU64::new(0),
            undo_stack: std::sync::Mutex::new(Vec::new()),
            redo_stack: std::sync::Mutex::new(Vec::new()),
            saved_groups: Default::default(),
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
        };
        recording::check_footage(&app);
        app
    }

    fn restore_creator(
        data_dir: &PathBuf,
        buffer: &RingBuffer,
        stats: &StreamStats,
    ) -> (Vec<spool::GopSpool>, Option<PathBuf>, types::Project) {
        // Retention-sweep previous runs' spools, open survivors read-only, and continue global
        // GOP seq numbering from their high-water mark so restored takes stay resolvable across
        // restarts without colliding with new GOPs.
        let paths = storage::sweep_spools_with_project_pins(data_dir, 5);
        let archived: Vec<spool::GopSpool> = paths
            .iter()
            .filter_map(|p| match spool::GopSpool::open(p) {
                Ok(sp) => Some(sp),
                Err(e) => {
                    tracing::warn!(
                        spool = %local_log::path_hint(p),
                        error = ?e.kind(),
                        "Archived spool not opened"
                    );
                    None
                }
            })
            .collect();
        // Behind everything that a file, its index or a project names. Footage can be damaged or gone,
        // and its numbers must not come back with other pictures.
        let high_water = archived
            .iter()
            .filter_map(|sp| sp.highest_known())
            .chain(
                paths
                    .iter()
                    .filter_map(|path| spool::highest_assigned(path)),
            )
            .chain(storage::highest_project_group(data_dir))
            .max();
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
                            project = id,
                            segments = p.segments.len(),
                            takes = p.segments.iter().map(|s| s.takes.len()).sum::<usize>(),
                            "Booted into project-{id}"
                        );
                        current_dir = Some(dir);
                        Some(p)
                    }
                    Err(e) => {
                        tracing::warn!(
                            command = "startup_load_project",
                            project = id,
                            error = %e.log_summary(),
                            "Last project not loaded on startup"
                        );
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

/// Both the live preview in Capture and the live corner in Replay take and free many blocks of video memory for
/// hours. glibc keeps more and more of them for later, unless its limits are fixed. Fixed limits give large blocks
/// back to the system at once.
///
/// Only WebKit gets these, because glibc reads them when a program starts. Whoever sets one of the two variables,
/// even to nothing, turns this off.
#[cfg(target_os = "linux")]
fn webview_memory_settings(
    is_set: impl Fn(&str) -> bool,
) -> &'static [(&'static str, &'static str)] {
    const FIXED: &[(&str, &str)] = &[
        ("MALLOC_MMAP_THRESHOLD_", "131072"),
        ("MALLOC_TRIM_THRESHOLD_", "131072"),
    ];
    if !FIXED.iter().any(|(name, _)| is_set(name)) {
        FIXED
    } else {
        &[]
    }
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
            delay::screen_events::on_window(window, event);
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
            commands::log_frontend,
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
                .build()
                .map(|window| delay::screen_events::watch(&window))?;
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
                            tracing::warn!(name: "rf.remote_failed", code="listener");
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
                        tracing::warn!(name: "rf.obs_unavailable", code="bind_failed");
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
            tracing::error!(name: "rf.reload_failed", code="webview");
            eprintln!("The page could not be loaded again: {error}");
        }
    });
    #[cfg(not(target_os = "macos"))]
    drop(may_load);
    #[cfg(not(feature = "remote-share-iroh"))]
    builder.build(context)?.run(|_, event| {
        if matches!(event, tauri::RunEvent::Exit) {
            local_log::finish("exit");
        }
    });
    #[cfg(feature = "remote-share-iroh")]
    {
        let latch = Arc::new(ExitLatch::new());
        builder.build(context)?.run(move |handle, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                local_log::finish("exit");
            }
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
    #[cfg(target_os = "windows")]
    launcher::set_windows_app_user_model_id(profile);
    #[cfg(target_os = "linux")]
    for (name, value) in webview_memory_settings(|name| std::env::var_os(name).is_some()) {
        // SAFETY: no other thread has started yet.
        unsafe { retakeforge::host_command::set_for_app_only(name, value) };
    }

    #[cfg(target_os = "macos")]
    {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let path = retakeforge::host_command::with_homebrew(&path);
        // SAFETY: no other thread has started yet.
        unsafe { std::env::set_var("PATH", path) };
    }

    // Install for both launchers before Tauri or logging initialization can panic.
    let (log_dir, log_root_kind) = local_log::root();
    retakeforge::diag::panic::install(
        log_dir.clone(),
        if profile.is_replay() {
            retakeforge::diag::schema::LauncherKind::Replay
        } else {
            retakeforge::diag::schema::LauncherKind::Studio
        },
    );

    local_log::start(log_dir.clone(), profile.is_replay());
    let context = || {
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut context: tauri::Context<tauri::Wry> = tauri::generate_context!();
        // A small gap in real pixels, because Tauri does not count the window borders on Windows.
        // `minHeight` has to stay below the free height at 200% scaling, or the window grows past the taskbar again.
        #[cfg(windows)]
        for window in &mut context.config_mut().app.windows {
            use tauri::utils::config::{PreventOverflowConfig, PreventOverflowMargin};
            window.prevent_overflow = Some(PreventOverflowConfig::Margin(PreventOverflowMargin {
                width: 40,
                height: 64,
            }));
        }
        context
    };
    if profile.is_replay() {
        if let Err(error) = run_pilot(context()) {
            tracing::error!(name: "rf.launch_failed", code="pilot_setup");
            local_log::finish("launch_failed");
            eprintln!("RetakeForge Replay unavailable: {error}");
            std::process::exit(1);
        }
        return;
    }

    tracing::info!(
        log_root = log_root_kind.as_str(),
        "Logs writing to app log directory"
    );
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
        .plugin(tauri_plugin_global_shortcut::Builder::new().build());
    #[cfg(target_os = "macos")]
    let app = app
        .menu(launcher::build_macos_studio_menu)
        .on_menu_event(|_app, event| {
            if event.id().as_ref() == launcher::OPEN_REPLAY_MENU_ID {
                if let Err(error) = launcher::launch_replay_process() {
                    tracing::warn!(error = %error, "Could not open RetakeForge Replay");
                }
            }
        });
    let app = app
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
            tracing::info!("App data directory resolved");

            commands::remove_export_leftovers(data_dir.clone());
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

            let saving = app.handle().clone();
            std::thread::Builder::new()
                .name("rf-project-saver".into())
                .spawn(move || saver::run(&saving.state::<AppState>()))?;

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
                            st.stream_session.fetch_add(1, SeqCst);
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
                            after_pause_epoch,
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
                            // Every GOP in the queue was built while unpaused; commit by armed state
                            // so pre-pause groups still waiting on a slow disk stay in the Take.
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
                            // A Project range is authoritative only after its GOP payload commits.
                            // If it does not, recording ends here and ring ingest continues.
                            let committed = recording::commit(
                                &st,
                                recording::IncomingGop {
                                    seq,
                                    epoch_id,
                                    source_id,
                                    pts_ms,
                                    from_queue: true,
                                    after_pause_epoch,
                                    gop: &gop,
                                },
                            );
                            drop(event_apply);
                            if committed.stopped {
                                if let Err(error) = st.obs_automation.assignment_changed().await {
                                    tracing::warn!(target: "retakeforge::obs", "assignment safety clear failed: {error}");
                                }
                            }
                            if let Some(p) = committed.project {
                                // A crash mid-recording keeps the project up to about the last second.
                                st.saver.ask();
                                let _ = app_handle.emit("project-updated", &p);
                            }
                        }
                        Ok(rtmp::RtmpEvent::PauseReached { epoch, ticket }) => {
                            let st = app_handle.state::<AppState>();
                            let event_apply = st.rtmp_server.lock_event_apply_transaction().await;
                            let snap = recording::pause_reached(&st, epoch, ticket);
                            drop(event_apply);
                            let _ = tokio::time::timeout(
                                project_commands::PAUSE_WAIT_LIMIT,
                                st.pause_barrier.yield_to_commands(),
                            )
                            .await;
                            if let Some(p) = snap {
                                st.saver.ask();
                                let _ = app_handle.emit("project-updated", &p);
                            }
                        }
                        Ok(rtmp::RtmpEvent::ResumeReached {
                            new_segment,
                            press_ms,
                            ticket,
                            recording_run,
                        }) => {
                            let st = app_handle.state::<AppState>();
                            let event_apply = st.rtmp_server.lock_event_apply_transaction().await;
                            let snap = recording::resume_reached(
                                &st,
                                new_segment,
                                press_ms,
                                ticket,
                                recording_run,
                            );
                            drop(event_apply);
                            let _ = tokio::time::timeout(
                                project_commands::PAUSE_WAIT_LIMIT,
                                st.pause_barrier.yield_to_commands(),
                            )
                            .await;
                            if let Some(p) = snap {
                                st.saver.ask();
                                let _ = app_handle.emit("project-updated", &p);
                            }
                        }
                        Ok(rtmp::RtmpEvent::StreamStopped { last_pts_ms }) => {
                            if let Ok(mut session) = session_for_gop.write() {
                                session.end_current_take(last_pts_ms);
                                tracing::info!("Closed active take on stream stop (last_pts_ms={})", last_pts_ms);
                            }
                            let st = app_handle.state::<AppState>();
                            st.diag.record(
                                retakeforge::diag::schema::DiagEvent::new(
                                    retakeforge::diag::schema::DiagCategory::RsGop,
                                    retakeforge::diag::schema::DiagEventKind::StreamStopped,
                                )
                                .with_lane(retakeforge::diag::schema::DiagLane::Sticky)
                                .with_metrics(last_pts_ms as i64, 0, 0),
                            );
                            // The take keeps its content and its Active state (a good part), but it is
                            // no longer recording, and a later stream start is ingest-only until
                            // Start Recording. The delayed terminal codec header and the tail of the
                            // assignments go to disk here.
                            let snap = recording::stream_stopped(&st, last_pts_ms);
                            if let Err(error) = st.obs_automation.assignment_changed().await {
                                tracing::warn!(target: "retakeforge::obs", "assignment safety clear failed: {error}");
                            }
                            if let Some(p) = snap {
                                st.saver.ask();
                                let _ = app_handle.emit("project-updated", &p);
                            }
                            tracing::info!(target: "retakeforge::project", "Live: stream stopped");
                        }
                        lost @ (Err(tokio::sync::broadcast::error::RecvError::Lagged(_))
                        | Ok(rtmp::RtmpEvent::GroupLost)) => {
                            let n = match lost {
                                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => n,
                                _ => 1,
                            };
                            let st = app_handle.state::<AppState>();
                            st.diag.record(
                                retakeforge::diag::schema::DiagEvent::new(
                                    retakeforge::diag::schema::DiagCategory::RsGop,
                                    retakeforge::diag::schema::DiagEventKind::GopLag,
                                )
                                .with_outcome(retakeforge::diag::schema::DiagOutcome::Error)
                                .with_metrics(n as i64, 0, 0),
                            );
                            tracing::error!("Authoritative GOP receiver lagged by {n} event(s)");
                            let (stopped, snap) = recording::events_lost(&st);
                            if stopped {
                                if let Err(error) = st.obs_automation.assignment_changed().await {
                                    tracing::warn!(target: "retakeforge::obs", "assignment safety clear failed: {error}");
                                }
                            }
                            if let Some(p) = snap {
                                st.saver.ask();
                                let _ = app_handle.emit("project-updated", &p);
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
            commands::project_take_durations,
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
            rewind::project_rewind,
            project_commands::project_toggle_promote,
            project_commands::project_set_marker_label,
            project_commands::project_set_take_note,
            project_commands::project_move_take_to,
            project_commands::project_delete_take,
            project_commands::project_delete_segment,
            project_commands::project_create_segment,
            project_commands::project_start_recording,
            recording::recording_stop_dismiss,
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
            project_commands::unreadable_projects_list,
            project_commands::project_create,
            project_commands::project_open,
            project_commands::project_open_backup,
            project_commands::project_rename_file,
            project_commands::project_delete,
            project_commands::archived_projects_list,
            project_commands::project_restore,
            project_commands::archived_project_delete,
            project_commands::project_add_marker,
            project_commands::project_mark_recording,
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
        if matches!(event, tauri::RunEvent::Exit) { local_log::finish("exit"); }
        if let tauri::RunEvent::ExitRequested { api, .. } = event {
            match exit_latch.on_exit_requested() {
                ExitRequestPolicy::PreventAndStartDrain => {
                    api.prevent_exit();
                    // An export ends with the app, as a recording does. It stops FFmpeg and removes
                    // its unfinished files, also those beside the video.
                    media_backend::stop::EXPORTS.stop();
                    let app_handle = app_handle.clone();
                    let exit_latch = Arc::clone(&exit_latch);
                    tauri::async_runtime::spawn(async move {
                        // First of all, a recording ends as it does when OBS stops, and the newest
                        // project is written. Nothing below may come before that.
                        let deadline = std::time::Instant::now() + recording::EXIT_LIMIT;
                        let recorder = app_handle.clone();
                        let _no_new_stream =
                            recording::end_the_stream(&recorder.state(), deadline).await;
                        let left = deadline
                            .saturating_duration_since(std::time::Instant::now())
                            .max(std::time::Duration::from_secs(2));
                        let last = app_handle.clone();
                        let saved = recording::in_time(left, move || {
                            recording::finish(&last.state())
                        });
                        if !saved.await {
                            tracing::error!(name: "rf.exit_unsaved", "The disk did not take the last save in time");
                        }
                        transcription::commands::shutdown_and_wait(&app_handle).await;
                        let state = app_handle.state::<AppState>();
                        #[cfg(feature = "remote-share-iroh")]
                        shutdown_iroh(&state).await;
                        state.kwin_sensor.shutdown().await;
                        state.obs_automation.shutdown().await;
                        let removed = tauri::async_runtime::spawn_blocking(|| {
                            media_backend::stop::EXPORTS.wait(std::time::Duration::from_secs(5))
                        });
                        if !removed.await.unwrap_or(false) {
                            tracing::warn!(name: "rf.exit_export", "An export did not end in time");
                        }
                        state.diag.shutdown();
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
        webview_memory_settings,
    };

    const UBUNTU: &str = "NAME=\"Ubuntu\"\nID=ubuntu\nID_LIKE=debian\n";
    const FEDORA: &str = "ID=fedora\nVARIANT_ID=ubuntu\n";

    #[test]
    fn webview_fixes_the_memory_limits_and_a_person_can_turn_it_off() {
        let names = |set: &str| {
            webview_memory_settings(|name| name == set)
                .iter()
                .map(|(name, _)| *name)
                .collect::<Vec<_>>()
        };
        let both = ["MALLOC_MMAP_THRESHOLD_", "MALLOC_TRIM_THRESHOLD_"];
        assert_eq!(names(""), both);
        for name in both {
            assert!(names(name).is_empty());
        }
    }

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
