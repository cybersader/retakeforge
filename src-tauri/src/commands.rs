//! Tauri IPC Commands
//!
//! These commands are called from the frontend via Tauri's invoke system.

use crate::buffer::GopBuffer;
use crate::media_backend::{self, MediaBackend};
use crate::stitcher::{GopOrigin, GopTimes, RecordedIn};
use crate::AppState;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock, RwLock};
use tauri::{AppHandle, Emitter, Manager, State};

/// Sequence-keyed thumbnails live in a separate cache from the legacy PTS-keyed timeline cache.
/// Equal numeric values in the two coordinate systems must never alias to the same frame.
static SEQ_THUMBNAIL_CACHE: OnceLock<RwLock<HashMap<(MediaBackend, u64), String>>> =
    OnceLock::new();

fn seq_thumbnail_cache() -> &'static RwLock<HashMap<(MediaBackend, u64), String>> {
    SEQ_THUMBNAIL_CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Status of the OBS connection
#[derive(Debug, Serialize, Deserialize)]
pub struct ConnectionStatus {
    pub connected: bool,
    pub recording: bool,
    pub buffer_seconds: f32,
}

/// Buffer information for UI display
#[derive(Debug, Serialize, Deserialize)]
pub struct BufferInfo {
    pub duration_seconds: f32,
    pub max_duration_seconds: f32,
    pub gop_count: usize,
    pub memory_bytes: usize,
}

/// Connect to OBS WebSocket server
#[tauri::command]
pub async fn connect_obs(
    host: String,
    port: u16,
    _password: Option<String>,
) -> Result<bool, String> {
    tracing::info!("Connecting to OBS at {}:{}", host, port);

    // Legacy no-op preserved until its frontend callers are removed in one coordinated change.

    Ok(true)
}

/// Disconnect from OBS
#[tauri::command]
pub async fn disconnect_obs() -> Result<(), String> {
    tracing::info!("Disconnecting from OBS");

    // TODO: Implement disconnection

    Ok(())
}

/// Get current status
#[tauri::command]
pub async fn get_status(state: State<'_, AppState>) -> Result<ConnectionStatus, String> {
    let buffer = &state.buffer;
    let duration = buffer.duration();
    let is_receiving = buffer.len() > 0;

    Ok(ConnectionStatus {
        connected: is_receiving, // Show as "connected" if we have data in buffer
        recording: is_receiving,
        buffer_seconds: duration.as_secs_f32(),
    })
}

/// Rewind result with detailed information
#[derive(Debug, Serialize, Deserialize)]
pub struct RewindResult {
    /// Seconds requested to rewind
    pub requested_seconds: f32,
    /// Actual seconds removed (may be more due to GOP boundaries)
    pub actual_seconds: f32,
    /// Number of GOPs removed
    pub gops_removed: usize,
    /// Remaining buffer duration after rewind
    pub remaining_seconds: f32,
    /// Warning message if actual differs significantly from requested
    pub warning: Option<String>,
}

/// Rewind by specified seconds
/// Auto-segments: ends the current take and creates a retry take in the same segment.
#[tauri::command]
pub async fn rewind(seconds: f32, state: State<'_, AppState>) -> Result<RewindResult, String> {
    tracing::info!("Rewind requested: {} seconds", seconds);

    if seconds <= 0.0 {
        return Err("Rewind seconds must be positive".to_string());
    }

    let buffer = &state.buffer;
    let stats = &state.stats;
    let gops_before = buffer.len();

    // Check rewind mode from settings
    let is_destructive = {
        let settings = state.settings.read().map_err(|e| e.to_string())?;
        settings.rewind_mode == "destructive"
    };

    // End the current take at the rewind point
    let rewind_pts_ms = {
        let summaries = buffer.get_gop_summaries();
        summaries.last().map(|s| s.pts_ms).unwrap_or(0)
    };

    let duration = std::time::Duration::from_secs_f32(seconds);
    let (actual_seconds, gops_removed, remaining_seconds);

    if is_destructive {
        // Destructive mode: actually remove GOPs from buffer
        let actual = buffer.rewind(duration);
        let gops_after = buffer.len();
        gops_removed = gops_before.saturating_sub(gops_after);
        actual_seconds = actual.as_secs_f32();
        remaining_seconds = buffer.duration().as_secs_f32();

        if gops_after == 0 {
            stats.first_timestamp_ms.store(u64::MAX, Ordering::SeqCst);
            stats.last_timestamp_ms.store(0, Ordering::SeqCst);
        }
    } else {
        // Non-destructive: keep all GOPs, just create a new take via metadata
        actual_seconds = seconds;
        gops_removed = 0;
        remaining_seconds = buffer.duration().as_secs_f32();
    }

    // Create retry take in the current segment (both modes)
    {
        let mut session = state.session.write().map_err(|e| e.to_string())?;
        session.end_current_take(rewind_pts_ms);
        if let Some(seg_id) = session.current_segment_id() {
            session.retry_take(seg_id);
            tracing::info!(
                "Rewind ({}): created retry take in segment {}",
                if is_destructive {
                    "destructive"
                } else {
                    "non-destructive"
                },
                seg_id
            );
        }
    }

    let warning = if is_destructive && actual_seconds > seconds * 1.5 && gops_removed > 0 {
        Some(format!(
            "Removed {:.1}s instead of {:.1}s (GOP boundaries). Consider reducing OBS keyframe interval.",
            actual_seconds, seconds
        ))
    } else {
        None
    };

    tracing::info!(
        "Rewind complete ({}): requested {:.1}s, removed {:.1}s ({} GOPs), {:.1}s remaining",
        if is_destructive {
            "destructive"
        } else {
            "non-destructive"
        },
        seconds,
        actual_seconds,
        gops_removed,
        remaining_seconds
    );

    Ok(RewindResult {
        requested_seconds: seconds,
        actual_seconds,
        gops_removed,
        remaining_seconds,
        warning,
    })
}

/// Get buffer information
#[tauri::command]
pub async fn get_buffer_info(state: State<'_, AppState>) -> Result<BufferInfo, String> {
    let buffer = &state.buffer;

    Ok(BufferInfo {
        duration_seconds: buffer.duration().as_secs_f32(),
        max_duration_seconds: 30.0, // TODO: Get from config
        gop_count: buffer.len(),
        memory_bytes: buffer.memory_usage(),
    })
}

/// Export result information
#[derive(Debug, Serialize, Deserialize)]
pub struct ExportResult {
    pub success: bool,
    pub output_path: Option<String>,
    pub error: Option<String>,
    pub gops_exported: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// Export the current buffer to a file
#[tauri::command]
pub async fn export_recording(
    output_path: String,
    state: State<'_, AppState>,
) -> Result<ExportResult, String> {
    tracing::info!(
        command = "export_recording",
        target = %crate::local_log::path_hint(std::path::Path::new(&output_path)),
        "Export requested"
    );

    let buffer = &state.buffer;
    // Get the excluded set from the edit state to filter out soft-deleted segments
    let excluded = {
        let edit = state.edit_state.read().map_err(|e| e.to_string())?;
        edit.excluded_set().clone()
    };
    let (origins, gops): (Vec<_>, Vec<_>) = buffer
        .collect_seq_range(0, u64::MAX)
        .into_iter()
        .filter(|item| !excluded.contains(&(item.gop.pts.as_millis() as u64)))
        .map(|item| {
            let origin = crate::stitcher::GopOrigin {
                take: 0,
                source: crate::stitcher::RecordedIn::Session(item.source_id),
                seq: item.seq,
            };
            (origin, item.gop)
        })
        .unzip();
    let gop_count = gops.len();

    // Get sequence headers (needed for decoder initialization)
    let avc_header = buffer.get_avc_sequence_header();
    let aac_header = buffer.get_aac_sequence_header();

    if gops.is_empty() {
        return Ok(ExportResult {
            success: false,
            output_path: None,
            error: Some("No video data to export. Start streaming from OBS first.".to_string()),
            gops_exported: 0,
            warning: None,
        });
    }

    if avc_header.is_none() {
        tracing::warn!("No AVC sequence header stored - video may not play correctly");
    }

    tracing::info!(
        "Exporting {} GOPs (AVC header: {}, AAC header: {})",
        gop_count,
        avc_header
            .as_ref()
            .map(|h| format!("{} bytes", h.len()))
            .unwrap_or("none".to_string()),
        aac_header
            .as_ref()
            .map(|h| format!("{} bytes", h.len()))
            .unwrap_or("none".to_string())
    );

    let bytes = gops.iter().map(|gop| gop.total_size() as u64).sum();
    if let Some(error) = check_export_space(&state, std::path::Path::new(&output_path), bytes) {
        return Ok(ExportResult {
            success: false,
            output_path: None,
            error: Some(error),
            gops_exported: 0,
            warning: None,
        });
    }
    let work_dir = export_work_dir(&state);
    let backend = state.media_backend();
    let result = tokio::task::spawn_blocking(move || {
        let clock = crate::stitcher::OutputClock::new(&gops, &origins);
        crate::stitcher::export_to_file(
            gops,
            &clock,
            avc_header,
            aac_header,
            std::path::Path::new(&output_path),
            backend,
            &work_dir,
        )
    })
    .await
    .map_err(|error| format!("Export worker failed: {error}"))?;
    match result {
        Ok(final_path) => {
            tracing::info!(
                command = "export_recording",
                gops = gop_count,
                target = %crate::local_log::path_hint(&final_path.path),
                "Export completed"
            );
            Ok(ExportResult {
                success: true,
                output_path: Some(final_path.path.to_string_lossy().to_string()),
                error: None,
                gops_exported: gop_count,
                warning: final_path.warning.map(str::to_owned),
            })
        }
        Err(e) => {
            tracing::error!(
                command = "export_recording",
                gops = gop_count,
                error = %e.log_summary(),
                "Video not exported"
            );
            Ok(ExportResult {
                success: false,
                output_path: None,
                error: Some(e.user_message()),
                gops_exported: 0,
                warning: None,
            })
        }
    }
}

/// Export the project's curated cut: derive the EDL from `Project` (every shipping take in
/// segment and take order), resolve each take's `buffer_range`, concatenate, and remux with
/// chapters from the EDL (segment starts and promoted markers).
///
/// Resolution reads from the in-memory ring window when still present (no disk IO) and falls
/// back to the GOP disk spool for older footage so full recordings export. Unresolvable GOPs
/// are counted and logged; a take is skipped only when none of its GOPs resolve.
///
/// `honor_trims` defaults to off (`None`/`Some(false)`) so callers get full take spans unless
/// opted in. When `Some(true)`, `derive_edl_honoring_trims` computes outward GOP-snapped
/// `(in_ms, out_ms)` bounds and `clip_buffer_range_to_trim` clips the muxed GOP range to match
/// so exported footage and chapter timestamps stay aligned.
#[tauri::command]
pub async fn export_project(
    output_path: String,
    honor_trims: Option<bool>,
    allow_overwrite: Option<bool>,
    app: AppHandle,
) -> Result<ExportResult, String> {
    // The blocking pool may be busy while the user opens another project. Bind the
    // destination to this edit list now; only resolve immutable GOP seqs on the worker.
    let job = ProjectExport::capture(&app.state::<AppState>(), output_path, honor_trims)?
        .with_overwrite(allow_overwrite.unwrap_or(true));
    tokio::task::spawn_blocking(move || export_project_core(job, &app.state::<AppState>()))
        .await
        .map_err(|error| format!("Export worker failed: {error}"))?
}

/// Where a group of the export is. Only groups that are on no disk are kept in memory, and those are
/// shared with the buffer.
#[derive(Clone)]
enum Place {
    Memory(Arc<crate::buffer::SequencedGop>),
    File(Arc<crate::spool::SpoolReadSnapshot>),
}

impl Place {
    fn missing() -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::NotFound, "group is gone")
    }

    fn bytes(&self, seq: u64) -> u64 {
        match self {
            Self::Memory(item) => item.gop.total_size() as u64,
            Self::File(snapshot) => snapshot.record_len(seq).unwrap_or(0),
        }
    }

    fn times(&self, seq: u64) -> std::io::Result<GopTimes> {
        match self {
            Self::Memory(item) => Ok(GopTimes::of(&item.gop)),
            Self::File(snapshot) => crate::take_media::spool_read(|| {
                let heads = snapshot.open_reader()?.read_heads(seq)?;
                heads.as_ref().map(GopTimes::of).ok_or_else(Self::missing)
            }),
        }
    }
}

struct ExportGroup {
    seq: u64,
    recorded_in: RecordedIn,
    place: Place,
    times: GopTimes,
}

/// The groups of an export. Their times are known, and their payloads are read one group at a time.
struct ExportFootage {
    groups: Vec<ExportGroup>,
    /// The newest groups are here as well. They help out if the disk cannot give one back.
    buffer: Arc<crate::buffer::RingBuffer>,
}

fn group_in_memory(
    buffer: &crate::buffer::RingBuffer,
    seq: u64,
    recorded_in: RecordedIn,
) -> Option<Arc<crate::buffer::SequencedGop>> {
    buffer
        .share_seq_range(seq, seq)
        .into_iter()
        .find(|item| RecordedIn::Session(item.source_id) == recorded_in)
}

fn log_unreadable_group(seq: u64, error: &std::io::Error, in_memory: bool) {
    tracing::error!(name: "rf.export_footage", group = seq, os_error = error.raw_os_error(), kind = ?error.kind(), in_memory, "Recorded footage cannot be read");
}

impl crate::stitcher::GroupReader for ExportFootage {
    fn count(&self) -> usize {
        self.groups.len()
    }

    fn read(&mut self, index: usize) -> std::io::Result<std::borrow::Cow<'_, crate::video::Gop>> {
        use std::borrow::Cow;
        let group = &self.groups[index];
        let gop = match &group.place {
            Place::Memory(item) => return Ok(Cow::Borrowed(&item.gop)),
            Place::File(snapshot) => {
                crate::take_media::spool_read(|| snapshot.open_reader()?.read_gop(group.seq))
            }
        };
        // Everything after this group is placed by the times that were read first.
        let gop = gop.and_then(|gop| {
            gop.filter(|gop| GopTimes::of(gop) == group.times)
                .ok_or_else(Place::missing)
        });
        gop.map(Cow::Owned).or_else(|error| {
            let item = group_in_memory(&self.buffer, group.seq, group.recorded_in)
                .filter(|item| GopTimes::of(&item.gop) == group.times);
            log_unreadable_group(group.seq, &error, item.is_some());
            item.map(|item| Cow::Owned(item.gop.clone())).ok_or(error)
        })
    }
}

/// The groups of one Take. Numbers alone do not prove whose footage
/// it is: a Take that names its source gets groups of that source or none. Holes stay holes, and a file
/// fills one only with the group that was saved under that number. Every group says which recording it
/// is from, so that the export knows where footage runs on and where it is joined.
fn groups_of_take(
    state: &AppState,
    take: &crate::types::Take,
    range: &crate::types::BufferRange,
) -> std::collections::BTreeMap<u64, (RecordedIn, Place)> {
    let (first, last) = (range.first_gop_index, range.last_gop_index);
    let ours = |source: Option<crate::buffer::SourceId>| match &take.media_source_id {
        Some(own) => source.is_some_and(|id| id.to_hex() == *own),
        None => true,
    };
    let mut got = std::collections::BTreeMap::new();
    // Each lock is held only to note where the groups are. Ingest needs the active file for every one.
    let mut fill = |place: usize, spool: &crate::spool::GopSpool| {
        if !ours(spool.source_id()) {
            return;
        }
        let recorded_in = spool
            .source_id()
            .map_or(RecordedIn::Unnamed(place), RecordedIn::Session);
        let snapshot = Arc::new(spool.snapshot_read_range(first, last));
        for seq in snapshot.seqs() {
            got.entry(seq)
                .or_insert_with(|| (recorded_in, Place::File(snapshot.clone())));
        }
    };
    if let Ok(active) = state.spool.lock() {
        if let Some(spool) = active.as_ref() {
            fill(0, spool);
        }
    }
    if let Ok(archived) = state.archived_spools.lock() {
        for (place, spool) in archived.iter().enumerate() {
            fill(place + 1, spool);
        }
    }
    for item in state.buffer.share_seq_range(first, last) {
        if ours(Some(item.source_id)) {
            got.entry(item.seq)
                .or_insert_with(|| (RecordedIn::Session(item.source_id), Place::Memory(item)));
        }
    }
    got
}

/// Where an export writes its intermediate file: beside the footage. That is always a real disk with
/// room for recordings, while the system's folder for temporary files is often kept in memory. And
/// what a crash leaves there is ours to remove, which it would not be beside the video.
fn export_work_dir(state: &AppState) -> std::path::PathBuf {
    work_dir_beside_footage(&state.data_dir)
}

fn work_dir_beside_footage(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("spool").join("export")
}

/// At the start of the app: remove the working files of exports that were cut off. This is only the
/// app's own folder. What a killed export leaves beside a video stays, because that folder belongs
/// to the person.
pub fn remove_export_leftovers(data_dir: std::path::PathBuf) {
    std::thread::spawn(move || {
        let removed = crate::stitcher::work::remove_leftovers(&work_dir_beside_footage(&data_dir));
        if removed > 0 {
            tracing::info!(name: "rf.export_leftovers", removed, "Removed working files of unfinished exports");
        }
    });
}

/// Says before an export begins that it cannot fit. `bytes` is the size of the footage, `disks` what
/// is free beside the footage and beside the video.
fn export_does_not_fit(
    bytes: u64,
    disks: (Option<u64>, Option<u64>),
    same_disk: bool,
    recording: bool,
) -> Option<String> {
    // Container and packet headers.
    let file = bytes + bytes / 50;
    // A recording that goes on meanwhile must not run into a full disk.
    let keep = if recording { 1 << 30 } else { 16 << 20 };
    let size = |bytes: u64| match bytes {
        0..1_000_000_000 => format!("{} MB", bytes.div_ceil(1_000_000)),
        1_000_000_000..10_000_000_000 => format!("{:.1} GB", bytes as f64 / 1e9),
        _ => format!("{} GB", bytes / 1_000_000_000),
    };
    let (needed, reason) = if same_disk {
        (2 * file + keep, "for the video and a temporary file")
    } else {
        (file + keep, "for a temporary file")
    };
    if let Some(free) = disks.0.filter(|free| *free < needed) {
        return Some(format!(
            "This export needs about {} on the drive with your recordings {reason}. Only {} are free. Make room there and try again.",
            size(needed),
            size(free)
        ));
    }
    let needed = file + (16 << 20);
    let free = disks.1.filter(|free| !same_disk && *free < needed)?;
    Some(format!(
        "The video needs about {}. Only {} are free on the chosen drive. Choose another drive.",
        size(needed),
        size(free)
    ))
}

/// `export_does_not_fit` for the disks of this computer. A disk that does not answer is no reason to
/// refuse.
fn check_export_space(state: &AppState, output: &std::path::Path, bytes: u64) -> Option<String> {
    let footage = state.data_dir.join("spool");
    let footage = if footage.is_dir() {
        &footage
    } else {
        &state.data_dir
    };
    // A link to an existing video is followed when it is saved.
    let output = output.canonicalize().unwrap_or_else(|_| output.into());
    let video = match output.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => std::path::Path::new("."),
    };
    let message = export_does_not_fit(
        bytes,
        ((state.free_space)(footage), (state.free_space)(video)),
        crate::recording::same_disk(footage, video),
        state.assignment_started.load(Ordering::SeqCst),
    );
    if message.is_some() {
        tracing::warn!(name: "rf.export_space", bytes, "There is not enough room for this export");
    }
    message
}

struct ProjectExport {
    project: crate::types::Project,
    output_path: String,
    honor_trims: bool,
    allow_overwrite: bool,
    backend: MediaBackend,
}

impl ProjectExport {
    fn capture(
        state: &AppState,
        output_path: String,
        honor_trims: Option<bool>,
    ) -> Result<Self, String> {
        // Refuse an overlapping project switch, including one that finishes while
        // we wait for the project read lock. Later switches cannot alter this clone.
        const SWITCHING: &str = "Project changed during export setup. Check the project and retry.";
        let sequence = state
            .project_lifecycle
            .stable_sequence()
            .map_err(|_| SWITCHING)?;
        let project = state.project.read().map_err(|e| e.to_string())?.clone();
        if !state.project_lifecycle.is_still_stable(sequence) {
            return Err(SWITCHING.into());
        }
        Ok(Self {
            project,
            output_path,
            honor_trims: honor_trims.unwrap_or(false),
            allow_overwrite: true,
            backend: state.media_backend(),
        })
    }

    fn with_overwrite(mut self, allow_overwrite: bool) -> Self {
        self.allow_overwrite = allow_overwrite;
        self
    }
}

/// Plain core, called on a blocking worker for GOP collection and remux/validation.
fn export_project_core(job: ProjectExport, state: &AppState) -> Result<ExportResult, String> {
    let work_dir = export_work_dir(state);
    let allow_overwrite = job.allow_overwrite;
    export_project_core_with(
        job,
        state,
        |groups, clock, avc, aac, chapters, path, backend| {
            crate::stitcher::export_gops_with_chapters_and_overwrite(
                groups,
                clock,
                avc,
                aac,
                chapters,
                path,
                backend,
                &work_dir,
                allow_overwrite,
            )
        },
    )
}

fn export_project_core_with(
    job: ProjectExport,
    state: &AppState,
    render: impl FnOnce(
        &mut ExportFootage,
        &crate::stitcher::OutputClock,
        Option<Vec<u8>>,
        Option<Vec<u8>>,
        &[crate::stitcher::OutputChapter],
        &std::path::Path,
        MediaBackend,
    )
        -> Result<crate::stitcher::remux::ExportedFile, crate::stitcher::StitcherError>,
) -> Result<ExportResult, String> {
    let ProjectExport {
        project,
        output_path,
        honor_trims,
        allow_overwrite: _,
        backend,
    } = job;
    tracing::info!(
        command = "export_project",
        project = project.id,
        honor_trims,
        target = %crate::local_log::path_hint(std::path::Path::new(&output_path)),
        "Project export requested"
    );
    let edl = if honor_trims {
        crate::edl::derive_edl_honoring_trims(&project)
    } else {
        crate::edl::derive_edl(&project)
    };
    if edl.entries.is_empty() {
        return Ok(ExportResult {
            success: false,
            output_path: None,
            error: Some("Nothing ships: no Good takes in the project yet.".to_string()),
            gops_exported: 0,
            warning: None,
        });
    }

    let mut groups: Vec<ExportGroup> = Vec::new();
    let mut origins: Vec<GopOrigin> = Vec::new();
    let mut footage: Vec<TakeFootage> = Vec::new();
    let mut headers = ExportHeaders::default();
    let mut skipped_takes = 0usize;
    let mut clamped_takes = 0usize;
    let mut swept_retention_takes = 0usize;
    let mut no_retention_record_takes = 0usize;
    let mut spooled_gops = 0usize;
    for entry in &edl.entries {
        let matched_take = project
            .segments
            .iter()
            .find(|s| s.id == entry.segment_ref.segment)
            .and_then(|s| s.takes.iter().find(|t| t.id == entry.take_ref.take));
        let Some(matched_take) = matched_take else {
            skipped_takes += 1;
            continue;
        };
        let full_range = matched_take.buffer_range.clone();
        // When honoring trims, clip to the SAME (in_ms, out_ms) this entry's chapter math already
        // used (derived once, in `derive_edl_honoring_trims`) — never recompute independently, so
        // the muxed bytes and the chapter timestamps can't disagree.
        let range =
            if honor_trims {
                let clipped =
                    crate::edl::clip_buffer_range_to_trim(matched_take, entry.in_ms, entry.out_ms);
                if clipped.first_gop_index != full_range.first_gop_index
                    || clipped.last_gop_index != full_range.last_gop_index
                {
                    tracing::info!(
                    "Project export: take {} clipped by trim (honor_trims=on) — dropped {} GOP(s) \
                     from the head, {} from the tail",
                    entry.take_ref.take,
                    clipped.first_gop_index.saturating_sub(full_range.first_gop_index),
                    full_range.last_gop_index.saturating_sub(clipped.last_gop_index),
                );
                }
                clipped
            } else {
                full_range
            };
        let expected = (range.last_gop_index.saturating_sub(range.first_gop_index) + 1) as usize;
        let got = groups_of_take(state, matched_take, &range);
        let resolved = got.len();
        if resolved < expected {
            if crate::spool::swept_spool_identity_for_range(
                &state.data_dir,
                range.first_gop_index,
                range.last_gop_index,
            )
            .is_some()
            {
                swept_retention_takes += 1;
            } else {
                no_retention_record_takes += 1;
            }
        }
        let recorded_in = got.iter().map(|(seq, (source, _))| (*seq, *source));
        headers.note_groups(state, &recorded_in.collect());
        let (take, first_index) = (footage.len(), groups.len());
        let mut lengths = std::collections::BTreeMap::new();
        for (seq, (source, mut place)) in got {
            let mut times = place.times(seq);
            if let Err(error) = &times {
                let item = group_in_memory(&state.buffer, seq, source);
                log_unreadable_group(seq, error, item.is_some());
                if let Some(item) = item {
                    times = Ok(GopTimes::of(&item.gop));
                    place = Place::Memory(item);
                }
            }
            let Ok(times) = times else {
                return Ok(ExportResult {
                    success: false,
                    output_path: None,
                    error: Some(crate::stitcher::remux::UNREADABLE_FOOTAGE.to_string()),
                    gops_exported: 0,
                    warning: None,
                });
            };
            spooled_gops += usize::from(matches!(place, Place::File(_)));
            lengths.insert(seq, times.length_ms as u64);
            origins.push(GopOrigin { take, source, seq });
            groups.push(ExportGroup {
                seq,
                recorded_in: source,
                place,
                times,
            });
        }
        let take_footage = TakeFootage::new(
            entry.segment_ref.segment,
            matched_take,
            first_index,
            &lengths,
        );
        footage.push(take_footage);
        if resolved == 0 {
            skipped_takes += 1; // nothing in ring OR spool — predates the spool / spool failed
        } else if resolved < expected {
            clamped_takes += 1; // partial — export what resolved
        }
    }
    if skipped_takes > 0 || clamped_takes > 0 {
        tracing::warn!(
            "Project export: {} take(s) unresolvable (skipped), {} partial (clamped); retention evidence: {} swept by retention, {} no record",
            skipped_takes,
            clamped_takes,
            swept_retention_takes,
            no_retention_record_takes
        );
    }
    if spooled_gops > 0 {
        tracing::info!(
            "Project export: {} GOP(s) resolved from the disk spool",
            spooled_gops
        );
    }
    if groups.is_empty() {
        return Ok(ExportResult {
            success: false,
            output_path: None,
            error: Some("None of the shipping takes could be resolved: they were recorded before this session's spool existed and have rolled out of the buffer window.".to_string()),
            gops_exported: 0,
            warning: None,
        });
    }

    let times: Vec<GopTimes> = groups.iter().map(|group| group.times).collect();
    let clock = crate::stitcher::OutputClock::from_times(&times, &origins);
    let chapters = output_chapters(&edl, &footage, &clock);

    // The headers that belong to the footage. Old recordings do not name them; they get the same
    // fallback as playback: the live ones, or those beside the newest file.
    let (avc_header, aac_header) = match (headers.avc, headers.aac) {
        (Some(avc), Some(aac)) => (Some(avc), Some(aac)),
        (avc, aac) => {
            let own = headers
                .unsure
                .as_ref()
                .and_then(|epoch| epoch.header_bytes());
            let (own_avc, own_aac) = own.unwrap_or_default();
            let other = export_sequence_headers(state);
            (avc.or(own_avc).or(other.0), aac.or(own_aac).or(other.1))
        }
    };
    let doubt = if headers.mixed {
        Some(MIXED_SETTINGS)
    } else {
        headers.unsure.as_ref().map(|_| UNSURE_SETTINGS)
    };
    let gop_count = groups.len();
    let bytes = groups.iter().map(|g| g.place.bytes(g.seq)).sum();
    if let Some(error) = check_export_space(state, std::path::Path::new(&output_path), bytes) {
        return Ok(ExportResult {
            success: false,
            output_path: None,
            error: Some(error),
            gops_exported: 0,
            warning: None,
        });
    }
    let mut groups = ExportFootage {
        groups,
        buffer: state.buffer.clone(),
    };
    let path = std::path::Path::new(&output_path);
    match render(
        &mut groups,
        &clock,
        avc_header,
        aac_header,
        &chapters,
        path,
        backend,
    ) {
        Ok(final_path) => Ok(ExportResult {
            success: true,
            output_path: Some(final_path.path.to_string_lossy().to_string()),
            error: None,
            gops_exported: gop_count,
            warning: doubt.or(final_path.warning).map(str::to_owned),
        }),
        Err(e) => {
            tracing::error!(
                command = "export_project",
                project = project.id,
                gops = gop_count,
                error = %e.log_summary(),
                "Video not exported"
            );
            Ok(ExportResult {
                success: false,
                output_path: None,
                error: Some(e.user_message()),
                gops_exported: 0,
                warning: None,
            })
        }
    }
}

const MIXED_SETTINGS: &str = "These Takes were recorded with different OBS settings. Parts of the video may not play. Check it before you share it.";

/// After a crash of an earlier version, nothing says which settings the last groups had.
const UNSURE_SETTINGS: &str = "The OBS settings of a part of this video are not known, probably after a crash. That part may not play. Check it before you share it.";

/// The codec headers of the exported footage. A file has room for one of each kind, and the first
/// exported group that knows its headers decides.
#[derive(Default)]
struct ExportHeaders {
    avc: Option<Vec<u8>>,
    aac: Option<Vec<u8>>,
    /// Two groups have provably different headers.
    mixed: bool,
    /// A group does not know its headers after a crash. These are the newest ones its file names.
    unsure: Option<crate::buffer::CodecEpoch>,
    last: Option<String>,
}

impl ExportHeaders {
    fn note(&mut self, epoch: &crate::buffer::CodecEpoch) {
        if self.last.as_ref() == Some(&epoch.pair_sha256) {
            return;
        }
        let Some((avc, aac)) = epoch.header_bytes() else {
            return;
        };
        self.last = Some(epoch.pair_sha256.clone());
        for (known, found) in [(&mut self.avc, avc), (&mut self.aac, aac)] {
            match known {
                Some(known) => self.mixed |= found.is_some_and(|found| found != *known),
                None => *known = found,
            }
        }
    }

    /// Notes the headers of these groups, in this order. Groups of old recordings that do not know
    /// their headers say nothing.
    fn note_groups(
        &mut self,
        state: &AppState,
        groups: &std::collections::BTreeMap<u64, RecordedIn>,
    ) {
        let (Some((&first, _)), Some((&last, _))) =
            (groups.first_key_value(), groups.last_key_value())
        else {
            return;
        };
        let mut epochs: std::collections::BTreeMap<u64, crate::buffer::CodecEpoch> =
            Default::default();
        if let Ok(ring) = state.buffer.snapshot_seq_range(first, last) {
            for row in ring.entries {
                if groups.get(&row.seq) == Some(&RecordedIn::Session(row.source_id)) {
                    if let Some(epoch) = ring
                        .codec_epochs
                        .iter()
                        .find(|e| e.epoch_id == row.epoch_id)
                    {
                        epochs.insert(row.seq, epoch.clone());
                    }
                }
            }
        }
        let mut unsure = None;
        let mut look = |place: usize, spool: &crate::spool::GopSpool| {
            let recorded_in = spool
                .source_id()
                .map_or(RecordedIn::Unnamed(place), RecordedIn::Session);
            let snapshot = spool.snapshot_read_range(first, last);
            for seq in snapshot.seqs() {
                if groups.get(&seq) == Some(&recorded_in) && !epochs.contains_key(&seq) {
                    let epoch = snapshot.epoch_id_for_seq(seq).flatten();
                    if let Some(epoch) = epoch.and_then(|id| snapshot.codec_epoch(id)) {
                        epochs.insert(seq, epoch.clone());
                    } else {
                        unsure = unsure.take().or_else(|| spool.newest_codec_epoch());
                    }
                }
            }
        };
        if let Ok(active) = state.spool.lock() {
            active.iter().for_each(|spool| look(0, spool));
        }
        if let Ok(archived) = state.archived_spools.lock() {
            for (place, spool) in archived.iter().enumerate() {
                look(place + 1, spool);
            }
        }
        self.unsure = self.unsure.take().or(unsure);
        epochs.values().for_each(|epoch| self.note(epoch));
    }
}

/// Where the GOPs of one exported Take went. Positions in a Take count the stored GOP lengths,
/// which are too short in older recordings. Going through the GOP finds the same picture anyway.
struct TakeFootage {
    segment: crate::types::SegmentId,
    take: crate::types::TakeId,
    /// Marker positions, counted from the start of the Take.
    markers: Vec<(crate::types::MarkerId, u64)>,
    /// Per GOP of the whole Take: where it begins on the Take's own axis, and its index in the
    /// export if it is part of it.
    gops: Vec<(u64, Option<usize>)>,
}

impl TakeFootage {
    fn new(
        segment: crate::types::SegmentId,
        take: &crate::types::Take,
        first_index: usize,
        lengths: &std::collections::BTreeMap<u64, u64>,
    ) -> Self {
        let range = &take.buffer_range;
        let count = range.last_gop_index.saturating_sub(range.first_gop_index) + 1;
        let usual_ms = take.duration_ms / count;
        let mut at = 0;
        let mut index = first_index;
        let gops = (range.first_gop_index..=range.last_gop_index)
            .map(|seq| {
                let start = at;
                let found = lengths.get(&seq);
                at += found.copied().unwrap_or(usual_ms);
                (
                    start,
                    found.map(|_| {
                        index += 1;
                        index - 1
                    }),
                )
            })
            .collect();
        Self {
            segment,
            take: take.id,
            markers: take.markers.iter().map(|m| (m.id, m.position_ms)).collect(),
            gops,
        }
    }

    fn first(&self) -> Option<usize> {
        self.gops.iter().find_map(|(_, index)| *index)
    }

    /// The GOP and the offset inside it for a position in the Take. A position in footage that is
    /// not exported moves to the next picture that is. If none follows, for example for a marker
    /// on the end of the Take or of its trim, it moves to the last picture.
    fn locate(&self, position_ms: u64) -> Option<(usize, u64)> {
        let at = self
            .gops
            .partition_point(|(start, _)| *start <= position_ms);
        let at = at.saturating_sub(1);
        match self.gops.get(at)? {
            (start, Some(index)) => Some((*index, position_ms - start)),
            _ => {
                let exported = |(_, index): &(u64, Option<usize>)| *index;
                let next = self.gops[at..].iter().find_map(exported);
                let last = self.gops[..at].iter().rev().find_map(exported);
                next.map(|index| (index, 0))
                    .or(last.map(|index| (index, u64::MAX)))
            }
        }
    }
}

/// The chapters of the cut, in the time of the exported file. Each ends where the next begins.
fn output_chapters(
    edl: &crate::types::Edl,
    footage: &[TakeFootage],
    clock: &crate::stitcher::OutputClock,
) -> Vec<crate::stitcher::OutputChapter> {
    use crate::types::ChapterSource;
    let mut starts: Vec<(u64, &str)> = edl
        .chapters
        .iter()
        .filter_map(|chapter| {
            let place = match &chapter.source {
                ChapterSource::Segment { reference } => footage
                    .iter()
                    .filter(|f| f.segment == reference.segment)
                    .find_map(TakeFootage::first)
                    .map(|index| (index, 0)),
                ChapterSource::Marker { reference } => footage
                    .iter()
                    .find(|f| f.segment == reference.segment && f.take == reference.take)
                    .and_then(|take| {
                        let marker = take.markers.iter().find(|m| m.0 == reference.marker)?;
                        take.locate(marker.1)
                    }),
            };
            if place.is_none() {
                tracing::warn!("Project export: a chapter has no footage and is left out");
            }
            let (index, offset) = place?;
            Some((clock.file_ms(index, offset), chapter.label.as_str()))
        })
        .collect();
    starts.sort_by_key(|(start, _)| *start);
    starts
        .iter()
        .enumerate()
        .map(|(i, (start, title))| crate::stitcher::OutputChapter {
            start_ms: *start,
            end_ms: starts
                .get(i + 1)
                .map_or(clock.end_ms(), |(next, _)| *next)
                .max(start + 1),
            title: title.to_string(),
        })
        .collect()
}

/// Clear the buffer and reset session data (keeps pause state unchanged)
#[tauri::command]
pub async fn clear_buffer(state: State<'_, AppState>) -> Result<(), String> {
    let is_paused = state.is_paused.load(Ordering::SeqCst);
    tracing::info!(
        "Clearing buffer (pause_state={})",
        if is_paused { "paused" } else { "ingesting" }
    );

    // Serialize allocation/publication and queued event application with the clear transaction.
    // The lock order matches ingest publication: publisher first, then event application.
    let _ingest_transaction = state.rtmp_server.lock_ingest_transaction().await;
    let _event_apply_transaction = state.rtmp_server.lock_event_apply_transaction().await;

    let mut high_water: Option<u64> = None;
    if let Ok(sp) = state.spool.lock() {
        if let Some(sp) = sp.as_ref() {
            high_water = high_water.max(sp.highest_known());
        }
    }
    if let Ok(archived) = state.archived_spools.lock() {
        for sp in archived.iter() {
            high_water = high_water.max(sp.highest_known());
        }
    }
    let min_next = high_water.map(|seq| seq.saturating_add(1)).unwrap_or(0);
    let (next_seq, generation) = state.buffer.clear_and_reseed(min_next);
    state.stats.reset();
    state.stats.gops_completed.store(next_seq, Ordering::SeqCst);
    tracing::info!(
        "clear_buffer: ring next seq {} at generation {} (spool high-water {:?})",
        next_seq,
        generation,
        high_water
    );
    // Don't change pause state — if paused, stay paused so user sees empty buffer
    // If ingesting, keep ingesting (buffer starts fresh)
    // Clear markers
    let mut markers = state.markers.write().map_err(|e| e.to_string())?;
    let marker_count = markers.len();
    markers.clear();
    if marker_count > 0 {
        tracing::info!("Cleared {} markers", marker_count);
    }
    // Clear edit state (exclusions, undo/redo history)
    let mut edit = state.edit_state.write().map_err(|e| e.to_string())?;
    edit.clear();
    // Clear session metadata (segments, takes)
    let mut session = state.session.write().map_err(|e| e.to_string())?;
    session.clear();
    // Clear both typed thumbnail namespaces.
    let pts_thumb_count = {
        let mut thumbs = state.thumbnail_cache.write().map_err(|e| e.to_string())?;
        let count = thumbs.len();
        thumbs.clear();
        count
    };
    let seq_thumb_count = {
        let mut thumbs = seq_thumbnail_cache().write().map_err(|e| e.to_string())?;
        let count = thumbs.len();
        thumbs.clear();
        count
    };
    let thumb_count = pts_thumb_count + seq_thumb_count;
    if thumb_count > 0 {
        tracing::info!("Cleared {} thumbnails", thumb_count);
    }
    // Clear fMP4 fragments whose footage is no longer part of the live buffer. Sequence allocation
    // remains forward-only, so this is lifecycle cleanup rather than collision prevention.
    if let Ok(mut c) = state.fmp4_cache.lock() {
        c.clear();
    }
    Ok(())
}

/// Real-time streaming statistics
#[derive(Debug, Serialize, Deserialize)]
pub struct StreamStatsInfo {
    /// Total bytes received since stream started
    pub bytes_received: u64,
    /// Total video frames received
    pub video_frames: u64,
    /// Total audio frames received
    pub audio_frames: u64,
    /// Streaming duration in milliseconds (from first to last timestamp)
    pub streaming_duration_ms: u64,
    /// Whether we're actively receiving data
    pub is_streaming: bool,
    /// Whether buffer ingestion is paused
    pub is_paused: bool,
    /// Buffer duration in seconds (completed GOPs only)
    pub buffer_duration_seconds: f32,
    /// Number of GOPs in buffer
    pub gop_count: usize,
    /// Estimated bitrate in kbps
    pub bitrate_kbps: f32,
    // Pipeline latency metrics (microseconds)
    /// Last GOP assembly duration (us)
    pub last_gop_assembly_us: u64,
    /// Last buffer push duration (us)
    pub last_buffer_push_us: u64,
    /// Last fMP4 mux duration (us)
    pub last_mux_us: u64,
    /// Wall-clock epoch (us) when last GOP arrived
    pub last_gop_arrival_epoch_us: u64,
    /// Telemetry high-water: highest published GOP identity plus one
    pub gops_completed: u64,
    /// Clear-buffer generation used to reset consumers without overloading the high-water counter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ingest_generation: Option<u64>,
    /// Sticky fail-closed capture integrity state. Optional for older frontend/backend pairing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_integrity_error: Option<bool>,
    /// Why recording is not going on, and how much of the last Take is saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_stop: Option<crate::recording::RecordingStop>,
    /// Whether groups go into Takes at this moment. The page shows REC by this alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_armed: Option<bool>,
    /// What the last Rewind of this recording left out.
    pub left_out: Option<crate::rewind::LeftOut>,
    /// Seconds of footage that still fit on the disk while recording.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_space_left_s: Option<u64>,
    /// Takes of the open project whose footage is not on the disk as a whole.
    #[serde(default)]
    pub takes_missing_footage: u32,
    /// The project file on disk is older than what the page shows.
    #[serde(default)]
    pub autosave_failed: bool,
    /// Goes up with every new stream, unlike the group numbers, which only go on.
    #[serde(default)]
    pub stream_session: u64,
    /// Oldest immutable sequence identity currently stored in the live ring.
    #[serde(
        rename = "oldestRingSeq",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub oldest_ring_seq: Option<u64>,
    /// Newest immutable sequence identity currently stored in the live ring.
    #[serde(
        rename = "newestRingSeq",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub newest_ring_seq: Option<u64>,
    /// Wall-clock epoch (ms) of the last successful project autosave; 0 if never saved.
    #[serde(default)]
    pub last_autosave_epoch_ms: u64,
    /// True when the RTMP server could not bind any port in its fallback range, driving a UI warning.
    #[serde(default)]
    pub rtmp_bind_failed: bool,
    /// The port the RTMP server actually bound (usually 1935; higher if 1935 was busy and it fell
    /// back). The OBS panel shows `rtmp://localhost:<this>/live` so the user points OBS correctly.
    /// It is 0 until the first bind.
    #[serde(default)]
    pub rtmp_port: u16,
    /// fMP4 segment-cache hits since launch.
    #[serde(default)]
    pub fmp4_cache_hits: u64,
    /// fMP4 segment-cache misses since launch.
    #[serde(default)]
    pub fmp4_cache_misses: u64,
    /// pts (ms) of the most recently completed GOP (the "now" edge of the ring buffer),
    /// used by Delay Loop drift measurement (`measured_delay_ms = newest_ingest_pts_ms - displayed_pts_ms`).
    #[serde(default)]
    pub latest_gop_pts_ms: u64,
    /// Milliseconds spent draining pre-pause groups to disk after Pause was pressed (`0` once done).
    #[serde(default)]
    pub pause_finishing_ms: u64,
}

/// Get real-time streaming statistics
#[tauri::command]
pub async fn get_stream_stats(state: State<'_, AppState>) -> Result<StreamStatsInfo, String> {
    let stats = &state.stats;
    let buffer = &state.buffer;

    let bytes_received = stats.bytes_received.load(Ordering::SeqCst);
    let streaming_duration_ms = stats.streaming_duration_ms();

    // Calculate bitrate (bits per second -> kbps)
    let bitrate_kbps = if streaming_duration_ms > 0 {
        (bytes_received as f32 * 8.0) / (streaming_duration_ms as f32) // bits per ms = kbps
    } else {
        0.0
    };

    // Honest "are we receiving video RIGHT NOW" = lease-held video arrived within the last ~3s
    // (`StreamStats::ingest_is_live`). Buffer length is deliberately NOT a term: it was the
    // original defect (`flag || buffer.len() > 0` kept the chip green forever after Stop, because
    // the ring still held ~30s of GOPs). Timing COMPLETED GOPs instead was the over-correction:
    // GOP cadence is the keyframe interval, so at OBS's 8.3s "auto" keyframe a 3s window
    // alternated live/dead every 8.3s while the stream was perfectly healthy.
    //
    // This is liveness, not playback readiness. `gop_count` and `last_gop_arrival_epoch_us` below
    // are unchanged and remain the playback-ready / pipeline-timing evidence.
    let now_us = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0);
    let is_streaming = stats.ingest_is_live(now_us);

    // P0 fMP4 cache counters (brief lock; poll cadence ~1/s so contention is negligible).
    let (cache_hits, cache_misses) = state
        .fmp4_cache
        .lock()
        .map(|c| (c.hits, c.misses))
        .unwrap_or((0, 0));
    let (oldest_ring_seq, newest_ring_seq) = buffer
        .seq_bounds()
        .map(|(oldest, newest)| (Some(oldest), Some(newest)))
        .unwrap_or((None, None));

    Ok(StreamStatsInfo {
        bytes_received,
        video_frames: stats.video_frames.load(Ordering::SeqCst),
        audio_frames: stats.audio_frames.load(Ordering::SeqCst),
        streaming_duration_ms,
        is_streaming,
        is_paused: state.is_paused.load(Ordering::SeqCst),
        buffer_duration_seconds: buffer.duration().as_secs_f32(),
        gop_count: buffer.len(),
        bitrate_kbps,
        last_gop_assembly_us: stats.last_gop_assembly_us.load(Ordering::SeqCst),
        last_buffer_push_us: stats.last_buffer_push_us.load(Ordering::SeqCst),
        last_mux_us: stats.last_mux_us.load(Ordering::SeqCst),
        last_gop_arrival_epoch_us: stats.last_gop_arrival_epoch_us.load(Ordering::SeqCst),
        gops_completed: stats.gops_completed.load(Ordering::SeqCst),
        ingest_generation: Some(buffer.ingest_generation()),
        recording_integrity_error: Some(state.recording_integrity_error.load(Ordering::SeqCst)),
        recording_stop: state.recording_stop.lock().ok().and_then(|stop| *stop),
        recording_armed: Some(state.assignment_started.load(Ordering::SeqCst)),
        left_out: crate::rewind::left_out(&state),
        recording_space_left_s: Some(state.recording_space_left_s.load(Ordering::SeqCst))
            .filter(|seconds| *seconds != crate::recording::SPACE_UNKNOWN),
        takes_missing_footage: state.takes_missing_footage.load(Ordering::SeqCst),
        autosave_failed: state.autosave_failed.load(Ordering::SeqCst),
        stream_session: state.stream_session.load(Ordering::SeqCst),
        oldest_ring_seq,
        newest_ring_seq,
        last_autosave_epoch_ms: state.last_autosave_epoch_ms.load(Ordering::SeqCst),
        rtmp_bind_failed: stats.rtmp_bind_failed.load(Ordering::SeqCst),
        rtmp_port: stats.rtmp_port.load(Ordering::SeqCst),
        fmp4_cache_hits: cache_hits,
        fmp4_cache_misses: cache_misses,
        latest_gop_pts_ms: stats.latest_gop_pts_ms.load(Ordering::SeqCst),
        pause_finishing_ms: if state.assignment_started.load(Ordering::SeqCst) {
            state.pause_barrier.pending_elapsed_ms()
        } else {
            0
        },
    })
}

/// Get list of GOP summaries for timeline display (with exclusion info)
#[tauri::command]
pub async fn get_gop_list(
    state: State<'_, AppState>,
) -> Result<Vec<crate::buffer::GopSummary>, String> {
    let buffer = &state.buffer;
    let mut summaries = buffer.get_gop_summaries();

    // Mark excluded segments based on edit state
    let edit = state.edit_state.read().map_err(|e| e.to_string())?;
    for summary in &mut summaries {
        summary.is_excluded = edit.is_excluded(summary.pts_ms);
    }

    Ok(summaries)
}

/// Rewind to a specific GOP index. The signature stays positional for legacy callers, but the
/// selected snapshot entry is converted immediately to immutable sequence identity.
#[tauri::command]
pub async fn rewind_to_position(
    gop_index: usize,
    state: State<'_, AppState>,
) -> Result<RewindResult, String> {
    let buffer = &state.buffer;
    let stats = &state.stats;

    let is_destructive = {
        let settings = state.settings.read().map_err(|e| e.to_string())?;
        settings.rewind_mode == "destructive"
    };

    let summaries = buffer.get_gop_summaries();
    let target_seq = summaries
        .get(gop_index)
        .map(|summary| summary.seq)
        .ok_or_else(|| "Position is outside the buffer".to_string())?;
    if gop_index + 1 >= summaries.len() {
        return Err("Position is at or past the end of the buffer".to_string());
    }

    let gops_before = buffer.len();
    let (gops_removed, gops_after);
    if is_destructive {
        buffer.rewind_to_seq(target_seq)?;
        gops_after = buffer.len();
        gops_removed = gops_before.saturating_sub(gops_after);
    } else {
        // Non-destructive: keep all GOPs, metadata handles the rest
        gops_removed = 0;
        gops_after = gops_before;
    }

    if is_destructive && gops_after == 0 {
        stats.first_timestamp_ms.store(u64::MAX, Ordering::SeqCst);
        stats.last_timestamp_ms.store(0, Ordering::SeqCst);
    }

    Ok(RewindResult {
        requested_seconds: 0.0,
        actual_seconds: 0.0,
        gops_removed,
        remaining_seconds: buffer.duration().as_secs_f32(),
        warning: None,
    })
}

/// Pause buffer ingestion (OBS keeps streaming, we stop buffering).
/// Returns immediately so Pause is visible at once even on a slow disk; already-built complete
/// groups ahead of the `PauseReached` barrier finish writing into the Take in the background.
#[tauri::command]
pub async fn pause_buffer(
    recording_only: Option<bool>,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    let only_a_recording = recording_only.unwrap_or(false);
    let mut started: Option<crate::recording::PauseStart> = None;
    let sent = state
        .rtmp_server
        .pause_and_fence(|| {
            let pause = crate::recording::begin_pause(&state, only_a_recording)?;
            started = pause;
            Ok(pause.map(|p| (p.epoch, p.ticket)))
        })
        .await?;
    let Some(pause) = started else {
        tracing::info!("pause_buffer: already paused, or nothing is recorded");
        return Ok(state.is_paused.load(Ordering::SeqCst));
    };
    if sent == 0 {
        let _ = crate::recording::pause_reached(&state, pause.epoch, pause.ticket);
    }
    // End the current take (set end_pts_ms)
    let last_pts_ms = {
        let summaries = state.buffer.get_gop_summaries();
        summaries.last().map(|s| s.pts_ms).unwrap_or(0)
    };
    {
        let mut session = state.session.write().map_err(|e| e.to_string())?;
        session.end_current_take(last_pts_ms);
    }
    tracing::info!(
        "Buffer ingestion paused | gops={} buffer_duration={:.2}s | ended current take at pts {}ms",
        state.buffer.len(),
        state.buffer.duration().as_secs_f64(),
        last_pts_ms
    );
    Ok(true)
}

/// Resume buffer ingestion.
/// Behavior depends on `pause_creates_segment` setting:
/// - true: a recording goes on in a new segment (pause = segment boundary); if pre-pause groups
///   are still draining in the queue, the new segment opens strictly behind them via `ResumeReached`
/// - false (default): it goes on in the same take
#[tauri::command]
pub async fn resume_buffer(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    let creates_segment = {
        let settings = state.settings.read().map_err(|e| e.to_string())?;
        settings.pause_creates_segment
    };
    let press_ms = crate::project_commands::press_stream_ms(&state);
    let recording_run = state.project.read().map(|p| p.recording_run).unwrap_or(0);
    let mut was_paused = false;
    let mut immediate_project = None;
    let mut deferred_ticket: Option<u64> = None;
    let sent = state
        .rtmp_server
        .resume_and_fence(creates_segment, press_ms, recording_run, || {
            if creates_segment && state.pause_barrier.is_pending() {
                let armed = state.assignment_started.load(Ordering::SeqCst);
                if !state.is_paused.swap(false, Ordering::SeqCst) {
                    return Ok(None);
                }
                state.resume_pending.store(0, Ordering::SeqCst);
                was_paused = true;
                if armed {
                    let ticket = state.pause_barrier.request_next();
                    deferred_ticket = Some(ticket);
                    Ok(Some(ticket))
                } else {
                    Ok(None)
                }
            } else {
                let resumed = crate::recording::resume(&state, creates_segment)?;
                was_paused = resumed.was_paused;
                immediate_project = resumed.project;
                Ok(None)
            }
        })
        .await?;
    if !was_paused {
        tracing::warn!("resume_buffer called but was not paused — no-op");
        return Ok(false);
    }
    if let Some(ticket) = deferred_ticket {
        if sent == 0 {
            immediate_project =
                crate::recording::resume_reached(&state, true, press_ms, ticket, recording_run);
        }
    }

    // Legacy session model (unchanged).
    {
        let mut session = state.session.write().map_err(|e| e.to_string())?;
        if creates_segment {
            session.create_segment(None);
            tracing::info!(
                "Buffer resumed | gops={} | new segment created",
                state.buffer.len()
            );
        } else if session.segments.is_empty() {
            session.create_segment(None);
            tracing::info!("Buffer resumed | no segments existed, created first");
        } else {
            session.reopen_current_take();
            tracing::info!(
                "Buffer resumed | gops={} | continuing current take",
                state.buffer.len()
            );
        }
    }

    if let Some(project) = immediate_project {
        crate::project_commands::autosave_project(&state);
        let _ = app.emit("project-updated", &project);
    }

    Ok(false)
}

/// Add a marker at the current buffer end position (backward compat — delegates to execute_marker("bookmark"))
#[tauri::command]
pub async fn add_marker(
    label: Option<String>,
    state: State<'_, AppState>,
) -> Result<crate::Marker, String> {
    let result = execute_marker("bookmark".to_string(), state).await?;
    Ok(result.marker)
}

/// Execute a marker by type ID — places the timestamp marker AND fires the behavior.
/// This is the primary entry point for all marker/action buttons.
#[tauri::command]
pub async fn execute_marker(
    marker_type_id: String,
    state: State<'_, AppState>,
) -> Result<crate::marker_types::ExecuteMarkerResult, String> {
    use crate::marker_types::MarkerBehavior;

    // Look up the marker type from settings
    let marker_type = {
        let settings = state.settings.read().map_err(|e| e.to_string())?;
        settings
            .marker_types
            .iter()
            .find(|mt| mt.id == marker_type_id)
            .cloned()
            .ok_or_else(|| format!("Unknown marker type: {}", marker_type_id))?
    };

    // Create the marker
    let buffer = &state.buffer;
    let timestamp_ms = (buffer.duration().as_millis()) as u64;
    let id = state.next_marker_id.fetch_add(1, Ordering::SeqCst);

    let marker = crate::Marker {
        id,
        timestamp_ms,
        label: Some(marker_type.name.clone()),
        marker_type_id: marker_type_id.clone(),
    };

    {
        let mut markers = state.markers.write().map_err(|e| e.to_string())?;
        markers.push(marker.clone());
    }

    // Execute the behavior
    let mut side_effects: Vec<String> = Vec::new();

    match &marker_type.behavior {
        MarkerBehavior::None => {
            // Pure marker — no side effects
        }
        MarkerBehavior::CreateSegment { label } => {
            // End the current take before creating a new segment
            let last_pts_ms = {
                let summaries = state.buffer.get_gop_summaries();
                summaries.last().map(|s| s.pts_ms).unwrap_or(0)
            };
            let mut session = state.session.write().map_err(|e| e.to_string())?;
            session.end_current_take(last_pts_ms);
            let segment = session.create_segment(label.clone());
            side_effects.push(format!("Created segment {}", segment.id));
        }
        MarkerBehavior::RetryTake => {
            // End the current take before superseding it so it retains its duration
            let last_pts_ms = {
                let summaries = state.buffer.get_gop_summaries();
                summaries.last().map(|s| s.pts_ms).unwrap_or(0)
            };
            let mut session = state.session.write().map_err(|e| e.to_string())?;
            session.end_current_take(last_pts_ms);
            if let Some(last_seg) = session.segments.last() {
                let seg_id = last_seg.id;
                if let Some(take) = session.retry_take(seg_id) {
                    side_effects.push(format!(
                        "Retried: new take {} in segment {}",
                        take.id, seg_id
                    ));
                }
            } else {
                return Err("No segment to retry in".to_string());
            }
        }
        MarkerBehavior::SetTakeState { state: take_state } => {
            let parsed = crate::segment::TakeState::from_str(take_state)
                .ok_or_else(|| format!("Invalid take state: {}", take_state))?;
            let mut session = state.session.write().map_err(|e| e.to_string())?;
            // Find the current active take in the last segment
            if let Some(last_seg) = session.segments.last() {
                if let Some(active_take) = last_seg
                    .takes
                    .iter()
                    .find(|t| t.state == crate::segment::TakeState::Active)
                {
                    // Skip no-op transitions (e.g., "Good Take" on already-active take)
                    if active_take.state == parsed {
                        side_effects.push(format!("Already {}", take_state));
                    } else {
                        let take_id = active_take.id;
                        let seg_id = last_seg.id;
                        if let Some(take) = session.set_take_state(take_id, parsed) {
                            side_effects.push(format!("Set take {} to {}", take.id, take_state));
                        }
                        // If we just discarded the last active take, auto-create a replacement
                        if parsed == crate::segment::TakeState::Discarded {
                            let has_active = session
                                .segments
                                .iter()
                                .find(|s| s.id == seg_id)
                                .map(|s| {
                                    s.takes
                                        .iter()
                                        .any(|t| t.state == crate::segment::TakeState::Active)
                                })
                                .unwrap_or(false);
                            if !has_active {
                                if let Some(new_take) = session.retry_take(seg_id) {
                                    side_effects.push(format!(
                                        "Auto-created take {} (no active take remaining)",
                                        new_take.id
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
        MarkerBehavior::LabelSegment { label } => {
            let mut session = state.session.write().map_err(|e| e.to_string())?;
            if let Some(last_seg) = session.segments.last() {
                let seg_id = last_seg.id;
                session.rename_segment(seg_id, Some(label.clone()));
                side_effects.push(format!("Labeled segment {} as \"{}\"", seg_id, label));
            }
        }
    }

    tracing::info!(
        "Executed marker type '{}' (id={}) at {}ms | effects: {:?}",
        marker_type_id,
        id,
        timestamp_ms,
        side_effects
    );

    Ok(crate::marker_types::ExecuteMarkerResult {
        marker,
        side_effects,
    })
}

/// Remove a marker by ID
#[tauri::command]
pub async fn remove_marker(marker_id: u64, state: State<'_, AppState>) -> Result<(), String> {
    let mut markers = state.markers.write().map_err(|e| e.to_string())?;
    let before = markers.len();
    markers.retain(|m| m.id != marker_id);

    if markers.len() == before {
        return Err(format!("Marker {} not found", marker_id));
    }

    tracing::info!("Marker {} removed", marker_id);
    Ok(())
}

/// Get all markers
#[tauri::command]
pub async fn get_markers(state: State<'_, AppState>) -> Result<Vec<crate::Marker>, String> {
    let markers = state.markers.read().map_err(|e| e.to_string())?;
    Ok(markers.clone())
}

/// Rewind to a marker's position (find containing GOP, truncate after it)
#[tauri::command]
pub async fn rewind_to_marker(
    marker_id: u64,
    state: State<'_, AppState>,
) -> Result<RewindResult, String> {
    let buffer = &state.buffer;
    let stats = &state.stats;

    // Find the marker
    let marker_ts_ms = {
        let markers = state.markers.read().map_err(|e| e.to_string())?;
        markers
            .iter()
            .find(|m| m.id == marker_id)
            .map(|m| m.timestamp_ms)
            .ok_or_else(|| format!("Marker {} not found", marker_id))?
    };

    // Resolve the marker's positional timestamp to immutable identity from one ring snapshot.
    let summaries = buffer.get_gop_summaries();
    let mut cumulative_ms: u64 = 0;
    let mut target: Option<(usize, u64)> = None;

    for (index, summary) in summaries.iter().enumerate() {
        cumulative_ms += summary.duration_ms;
        if cumulative_ms >= marker_ts_ms {
            target = Some((index, summary.seq));
            break;
        }
    }

    let (target_index, target_seq) =
        target.ok_or_else(|| "Marker position is at buffer boundary".to_string())?;
    if target_index + 1 >= summaries.len() {
        return Err("Marker position is at buffer boundary".to_string());
    }

    let is_destructive = {
        let settings = state.settings.read().map_err(|e| e.to_string())?;
        settings.rewind_mode == "destructive"
    };

    let gops_before = buffer.len();
    let (gops_removed, gops_after);

    if is_destructive {
        buffer.rewind_to_seq(target_seq)?;
        gops_after = buffer.len();
        gops_removed = gops_before.saturating_sub(gops_after);

        if gops_after == 0 {
            stats.first_timestamp_ms.store(u64::MAX, Ordering::SeqCst);
            stats.last_timestamp_ms.store(0, Ordering::SeqCst);
        }

        // Remove markers past buffer end (only in destructive mode)
        {
            let new_duration_ms = (buffer.duration().as_millis()) as u64;
            let mut markers = state.markers.write().map_err(|e| e.to_string())?;
            markers.retain(|m| m.timestamp_ms <= new_duration_ms);
        }
    } else {
        gops_removed = 0;
        gops_after = gops_before;
    }

    tracing::info!(
        "Rewind to marker {} ({}): removed {} GOPs, {} remaining",
        marker_id,
        if is_destructive {
            "destructive"
        } else {
            "non-destructive"
        },
        gops_removed,
        gops_after
    );

    Ok(RewindResult {
        requested_seconds: 0.0,
        actual_seconds: 0.0,
        gops_removed,
        remaining_seconds: buffer.duration().as_secs_f32(),
        warning: None,
    })
}

/// Get a thumbnail of the latest GOP (for Viewport live preview)
#[tauri::command]
pub async fn get_latest_thumbnail(state: State<'_, AppState>) -> Result<Option<String>, String> {
    let buffer = &state.buffer;
    let summaries = buffer.get_gop_summaries();
    match summaries.last() {
        Some(latest) => {
            // Reuse the existing thumbnail logic
            get_gop_thumbnail(latest.pts_ms, state).await
        }
        None => Ok(None),
    }
}

/// Get a thumbnail for a GOP segment (decode keyframe via FFmpeg -> JPEG -> base64)
#[tauri::command]
pub async fn get_gop_thumbnail(
    gop_id: u64,
    state: State<'_, AppState>,
) -> Result<Option<String>, String> {
    let backend = state.media_backend();
    let key = (backend, gop_id);
    // Check cache first
    {
        let cache = state.thumbnail_cache.read().map_err(|e| e.to_string())?;
        if let Some(cached) = cache.get(&key) {
            return Ok(Some(cached.clone()));
        }
    }

    let buffer = &state.buffer;

    // Get AVC sequence header (SPS/PPS — needed for decoding)
    let avc_header = match buffer.get_avc_sequence_header() {
        Some(h) => h,
        None => return Ok(None), // Can't decode without SPS/PPS
    };

    // Get keyframe data for this GOP
    let keyframe_data = match buffer.get_keyframe_data(gop_id) {
        Some(d) => d,
        None => return Ok(None), // GOP not found or no video frames
    };

    let jpg_data = tokio::task::spawn_blocking(move || {
        generate_thumbnail_jpeg(backend, &avc_header, &keyframe_data)
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(jpg_data) = legacy_thumbnail_result(gop_id, jpg_data)? else {
        return Ok(None);
    };

    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&jpg_data);
    let data_uri = format!("data:image/jpeg;base64,{}", b64);

    // Cache the result
    {
        let mut cache = state.thumbnail_cache.write().map_err(|e| e.to_string())?;
        cache.insert(key, data_uri.clone());
    }

    tracing::debug!(
        "Generated thumbnail for gop_id={} ({} bytes)",
        gop_id,
        jpg_data.len()
    );
    Ok(Some(data_uri))
}

/// Trick-play thumbnail by absolute GOP sequence number.
/// Unlike `get_gop_thumbnail` (pts-keyed, ring-only for the legacy timeline), this resolves
/// via ring-with-spool-fallback so scrubber hovers reach older takes, falling back to spool
/// codec sidecars for sequence headers from earlier sessions. Uses its own seq-keyed cache.
#[tauri::command]
pub async fn get_seq_thumbnail(
    seq: u64,
    state: State<'_, AppState>,
) -> Result<Option<String>, String> {
    let Some(gop) = resolve_playback_gop(&state, seq) else {
        return Ok(None); // evicted-and-unspooled, or not yet pushed
    };
    let pts_ms = gop.pts.as_millis() as u64;
    let backend = state.media_backend();
    let key = (backend, seq);
    // Sequence and PTS are distinct coordinate systems even when their numeric values happen to
    // match. The separate map makes cross-namespace hits impossible.
    {
        let cache = seq_thumbnail_cache().read().map_err(|e| e.to_string())?;
        if let Some(cached) = cache.get(&key) {
            tracing::debug!(target: "retakeforge::commands", "thumbnail seq={seq} pts={pts_ms}ms cache-hit");
            return Ok(Some(cached.clone()));
        }
    }
    let Some(avc_header) = headers_for_seq(&state, seq).0 else {
        return Ok(None); // no decoding context anywhere
    };
    let Some(keyframe) = gop.keyframe().map(|f| f.data.clone()) else {
        return Ok(None);
    };

    // Run FFmpeg decoding on the blocking pool so bursts of filmstrip thumbnail requests
    // never starve Tokio async workers serving GOP playback and muxing.
    let gen = tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
        let jpg_data = generate_thumbnail_jpeg(backend, &avc_header, &keyframe)?;
        use base64::Engine;
        let uri = format!(
            "data:image/jpeg;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&jpg_data)
        );
        tracing::debug!(target: "retakeforge::commands", "thumbnail seq={seq} pts={pts_ms}ms generated ({}b jpeg)", jpg_data.len());
        Ok(uri)
    })
    .await
    .map_err(|e| e.to_string())?;

    let Ok(data_uri) = gen else {
        tracing::debug!(target: "retakeforge::commands", seq, error = %gen.unwrap_err(), "Thumbnail unavailable");
        return Ok(None);
    };
    {
        let mut cache = seq_thumbnail_cache().write().map_err(|e| e.to_string())?;
        cache.insert(key, data_uri.clone());
    }
    Ok(Some(data_uri))
}

/// Server-side cap on concurrent ffmpeg thumbnail decodes. The client-side ThumbScheduler caps
/// its own invoke requests at 3, but the rfcache protocol path can fan out from parallel <img>
/// loads with no client throttle — the browser's HTTP stack won't respect our scheduler. Tiny
/// Condvar counting gate (std has no semaphore); panic-safe via a drop guard.
struct DecodeGate {
    lock: std::sync::Mutex<u32>,
    cv: std::sync::Condvar,
    max: u32,
}

impl DecodeGate {
    const fn new(max: u32) -> Self {
        Self {
            lock: std::sync::Mutex::new(0),
            cv: std::sync::Condvar::new(),
            max,
        }
    }
    fn run<T>(&self, f: impl FnOnce() -> T) -> T {
        let mut n = self
            .cv
            .wait_while(self.lock.lock().unwrap(), |c| *c >= self.max)
            .unwrap();
        *n += 1;
        drop(n);
        struct Release<'a>(&'a DecodeGate);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                *self.0.lock.lock().unwrap() -= 1;
                self.0.cv.notify_one();
            }
        }
        let _release = Release(self);
        f()
    }
}

static THUMB_DECODE_GATE: DecodeGate = DecodeGate::new(3);

/// Decode one 160x90 JPEG on a blocking thread. The gate covers both engines and fallback.
fn generate_thumbnail_jpeg(
    backend: MediaBackend,
    avc_header: &[u8],
    keyframe: &[u8],
) -> anyhow::Result<Vec<u8>> {
    THUMB_DECODE_GATE.run(|| {
        media_backend::keyframe_thumbnail(backend, avc_header, keyframe, || {
            generate_cli_thumbnail(
                avc_header,
                keyframe,
                "ffmpeg".as_ref(),
                &std::env::temp_dir(),
            )
        })
    })
}

#[derive(Debug, thiserror::Error)]
#[error("FFmpeg not available: {0}")]
struct ThumbnailFfmpegNotFound(#[source] std::io::Error);

fn legacy_thumbnail_result(
    gop_id: u64,
    result: anyhow::Result<Vec<u8>>,
) -> Result<Option<Vec<u8>>, String> {
    match result {
        Ok(jpeg) => Ok(Some(jpeg)),
        Err(error) if error.is::<ThumbnailFfmpegNotFound>() => Err(error.to_string()),
        Err(error) => {
            tracing::debug!(target: "retakeforge::commands", gop_id, %error, "Thumbnail unavailable");
            Ok(None)
        }
    }
}

fn generate_cli_thumbnail(
    avc_header: &[u8],
    keyframe: &[u8],
    program: &std::ffi::OsStr,
    temp_root: &std::path::Path,
) -> anyhow::Result<Vec<u8>> {
    use anyhow::Context;
    use std::io::Write;
    let temp_dir = tempfile::Builder::new()
        .prefix("retake-thumbnail-")
        .tempdir_in(temp_root)?;
    let flv_path = temp_dir.path().join("input.flv");
    let jpg_path = temp_dir.path().join("output.jpg");
    {
        let mut file = std::fs::File::create(&flv_path)?;
        file.write_all(b"FLV\x01\x01\x00\x00\x00\x09\x00\x00\x00\x00")?;
        write_flv_tag_simple(&mut file, 0x09, avc_header, 0)?;
        write_flv_tag_simple(&mut file, 0x09, keyframe, 1)?;
    }
    let output = retakeforge::host_command::host_command(program)
        .args(["-y", "-i"])
        .arg(&flv_path)
        .args(["-frames:v", "1", "-s", "160x90", "-q:v", "8"])
        .arg(&jpg_path)
        .output()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                ThumbnailFfmpegNotFound(error).into()
            } else {
                anyhow::Error::new(error).context("Could not start FFmpeg for a thumbnail")
            }
        })?;
    anyhow::ensure!(
        output.status.success(),
        "FFmpeg thumbnail failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    std::fs::read(&jpg_path).context("FFmpeg did not produce a thumbnail JPEG")
}

/// Raw-JPEG thumbnail for the rfcache protocol (`/thumb/{seq}`). BLOCKING — the protocol
/// handler already runs this on a blocking task. Shares the sequence-only data-uri cache with the
/// invoke command (a hit decodes cached base64 back to bytes; a byte-native cache is a measured
/// follow-up).
pub(crate) fn seq_thumbnail_jpeg_blocking(
    state: &AppState,
    seq: u64,
) -> Result<Option<Vec<u8>>, String> {
    let backend = state.media_backend();
    let key = (backend, seq);
    {
        let cache = seq_thumbnail_cache().read().map_err(|e| e.to_string())?;
        if let Some(cached) = cache.get(&key) {
            use base64::Engine;
            if let Some(b64) = cached.strip_prefix("data:image/jpeg;base64,") {
                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
                    return Ok(Some(bytes));
                }
            }
        }
    }
    let Some(gop) = resolve_playback_gop(state, seq) else {
        return Ok(None);
    };
    let Some(avc_header) = headers_for_seq(state, seq).0 else {
        return Ok(None);
    };
    let Some(keyframe) = gop.keyframe().map(|f| f.data.clone()) else {
        return Ok(None);
    };
    let jpg = match generate_thumbnail_jpeg(backend, &avc_header, &keyframe) {
        Ok(jpg) => jpg,
        Err(error) => {
            tracing::debug!(target: "retakeforge::commands", seq, %error, "Thumbnail unavailable");
            return Ok(None);
        }
    };
    // Populate the shared cache (as a data-uri, the invoke commands' format) so the two
    // transports never regenerate each other's work.
    {
        use base64::Engine;
        let uri = format!(
            "data:image/jpeg;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&jpg)
        );
        let mut cache = seq_thumbnail_cache().write().map_err(|e| e.to_string())?;
        cache.insert(key, uri);
    }
    Ok(Some(jpg))
}

/// Write a simple FLV tag (used for thumbnail extraction)
fn write_flv_tag_simple(
    file: &mut std::fs::File,
    tag_type: u8,
    data: &[u8],
    timestamp_ms: u32,
) -> Result<(), std::io::Error> {
    use std::io::Write;
    let data_size = data.len() as u32;

    file.write_all(&[tag_type])?;
    file.write_all(&[
        ((data_size >> 16) & 0xFF) as u8,
        ((data_size >> 8) & 0xFF) as u8,
        (data_size & 0xFF) as u8,
    ])?;
    file.write_all(&[
        ((timestamp_ms >> 16) & 0xFF) as u8,
        ((timestamp_ms >> 8) & 0xFF) as u8,
        (timestamp_ms & 0xFF) as u8,
        ((timestamp_ms >> 24) & 0xFF) as u8,
    ])?;
    file.write_all(&[0x00, 0x00, 0x00])?;
    file.write_all(data)?;
    let prev_tag_size = 11 + data_size;
    file.write_all(&prev_tag_size.to_be_bytes())?;
    Ok(())
}

/// Receive a log message from the frontend and emit it via tracing
/// This puts frontend logs into the same log file as backend logs
#[tauri::command]
// Keep the infrequent page transitions in dispatch order, before the next reader request.
pub fn log_frontend(
    level: String,
    message: String,
    line: Option<u32>,
    operation: Option<String>,
    ms: Option<u32>,
) -> Result<(), String> {
    if matches!(level.as_str(), "event" | "fault") {
        const CODES: &str = "page_error unhandled_rejection display_unavailable freeze drift decoder_restart
            held_picture_ended waiting_press_dropped
            save_gone save_tooLarge save_otherCamera save_stopped save_waiting save_unsureStopped save_off save_diskFull save_unconfirmed
            camera_list_timeout camera_list_busy camera_list_failed camera_probe_cancel camera_stop_failed camera_probe_empty
            camera_probe_timeout camera_preview_lost camera_stream_stopped camera_open_failed camera_disconnected
            camera_status_failed camera_denied camera_stale_catalog camera_stale_run camera_device_unavailable
            camera_unsupported_mode camera_unsupported_platform camera_busy camera_unavailable
            press_start press_same press_play press_stop press_back_to_live press_refused moment_held delay_playing delay_by_itself
            undo_from_live undo_from_held undo_from_playing undo_from_look_back undo_from_other
            undo_to_live undo_to_held undo_to_playing undo_to_look_back undo_moment_gone undo_no_camera
            live_on live_off_shared live_off_hidden live_off_setting live_off_time live_off_press live_off_recovery live_off_camera
            live_off_clips live_off_ended
            live_emptied
            wake_screen wake_screen_changed wake_screen_unknown wake_camera wake_video
            delay_session_start delay_session_stop delay_session_query get_delay_target_seq get_stream_stats
            save_busy save_checking format_rejected picture_lost start_failed save_press save_refused playback_warming playback_gesture
            playback_playing playback_stopped playback_unsupported playback_identify playback_parked playback_waking
            capture_step delay_step save_step review_step meta_step review_thumb_step pack_step remote_control
            remote_publish_state remote_ack_command remote_report_save_outcome pilot_window_fullscreen
            toggle_pilot_fullscreen sleep_status tv_clips_step start_settings_step stage_running
            diag_clock diag_freeze_bundle diag_discard_bundle diag_export_bundle physical_remote_get_global_preference
            physical_remote_set_global_bindings physical_remote_configure_global_shortcuts
            remote_share_status remote_share_begin_pairing remote_share_enroll_device remote_share_revoke_device
            remote_share_prepare_release remote_share_confirm_and_publish remote_share_retry_release
            remote_share_revoke_release remote_share_cleanup_release remote_share_audit_log remote_share_recipient_identity
            remote_share_compute_safety_code remote_share_pull_mailbox_release remote_share_direct_handoff
            remote_share_pull_direct_release remote_share_open_local_bundle remote_share_update_transport
            updater_status updater_set_config updater_check updater_stage updater_verify_local_bundle
            updater_set_defer_apply updater_apply_staged updater_discard_staged update_done update_blocked_by_display
            update_disabled update_paused_for_practice update_up_to_date update_update_available update_nothing_on_channel
            update_refused_downgrade update_staged update_applied update_download_unusable update_error";
        let code = CODES
            .split_ascii_whitespace()
            .find(|&s| s == message)
            .unwrap_or("other_call");
        let save = operation.as_deref().map(crate::local_log::save_id);
        crate::local_log::playback(code);
        if level == "fault" && save.is_some() && code.starts_with("save_") {
            tracing::warn!(name: "rf.save_failed", target: "frontend", code, save);
        } else if level == "fault" && code.starts_with("undo_") {
            tracing::warn!(name: "rf.undo_failed", target: "frontend", code);
        } else if level == "fault" {
            tracing::error!(name: "rf.page_fault", target: "frontend", code, line);
        } else {
            tracing::info!(name: "rf.page", target: "frontend", code, save, ms);
        }
        return Ok(());
    }
    match level.as_str() {
        "error" => tracing::error!(target: "frontend", "{}", message),
        "warn" => tracing::warn!(target: "frontend", "{}", message),
        "debug" => tracing::debug!(target: "frontend", "{}", message),
        _ => tracing::info!(target: "frontend", "{}", message),
    }
    Ok(())
}

// --- Edit Decision List (EDL) Commands ---

/// Exclude a range of segments by their PTS IDs
#[tauri::command]
pub async fn exclude_range(
    start_gop_id: u64,
    end_gop_id: u64,
    state: State<'_, AppState>,
) -> Result<crate::edit::EditResult, String> {
    let buffer = &state.buffer;
    let summaries = buffer.get_gop_summaries();

    // Collect PTS IDs of segments in the range [start, end] inclusive
    let gop_ids: Vec<u64> = summaries
        .iter()
        .filter(|s| s.pts_ms >= start_gop_id && s.pts_ms <= end_gop_id)
        .map(|s| s.pts_ms)
        .collect();

    if gop_ids.is_empty() {
        return Err("No segments found in the specified range".to_string());
    }

    let mut edit = state.edit_state.write().map_err(|e| e.to_string())?;
    let result = edit.exclude(gop_ids);
    tracing::info!(
        "exclude_range: pts {}..={}, excluded_count={}",
        start_gop_id,
        end_gop_id,
        result.excluded_count
    );
    Ok(result)
}

/// Re-include previously excluded segments by their PTS IDs
#[tauri::command]
pub async fn include_range(
    start_gop_id: u64,
    end_gop_id: u64,
    state: State<'_, AppState>,
) -> Result<crate::edit::EditResult, String> {
    let buffer = &state.buffer;
    let summaries = buffer.get_gop_summaries();

    let gop_ids: Vec<u64> = summaries
        .iter()
        .filter(|s| s.pts_ms >= start_gop_id && s.pts_ms <= end_gop_id)
        .map(|s| s.pts_ms)
        .collect();

    if gop_ids.is_empty() {
        return Err("No segments found in the specified range".to_string());
    }

    let mut edit = state.edit_state.write().map_err(|e| e.to_string())?;
    let result = edit.include(gop_ids);
    tracing::info!(
        "include_range: pts {}..={}, excluded_count={}",
        start_gop_id,
        end_gop_id,
        result.excluded_count
    );
    Ok(result)
}

/// Undo the last edit operation
#[tauri::command]
pub async fn undo_edit(state: State<'_, AppState>) -> Result<crate::edit::EditResult, String> {
    let mut edit = state.edit_state.write().map_err(|e| e.to_string())?;
    match edit.undo() {
        Some(result) => Ok(result),
        None => Err("Nothing to undo".to_string()),
    }
}

/// Redo the last undone operation
#[tauri::command]
pub async fn redo_edit(state: State<'_, AppState>) -> Result<crate::edit::EditResult, String> {
    let mut edit = state.edit_state.write().map_err(|e| e.to_string())?;
    match edit.redo() {
        Some(result) => Ok(result),
        None => Err("Nothing to redo".to_string()),
    }
}

/// Get the current edit state (excluded segments, stack sizes)
#[tauri::command]
pub async fn get_edit_state(
    state: State<'_, AppState>,
) -> Result<crate::edit::EditStateInfo, String> {
    let edit = state.edit_state.read().map_err(|e| e.to_string())?;
    Ok(edit.info())
}

/// Clear all edit history
#[tauri::command]
pub async fn clear_edit_history(state: State<'_, AppState>) -> Result<(), String> {
    let mut edit = state.edit_state.write().map_err(|e| e.to_string())?;
    edit.clear();
    Ok(())
}

/// Where RetakeForge keeps its files (projects/, spool/, autosave/, settings) — surfaced
/// in Settings → General so the plain-file storage is discoverable (resiliency principle).
#[tauri::command]
pub async fn get_data_dir(state: State<'_, AppState>) -> Result<String, String> {
    Ok(state.data_dir.display().to_string())
}

// --- Settings Commands ---

/// Get the current application settings
#[tauri::command]
pub async fn get_settings(
    state: State<'_, AppState>,
) -> Result<crate::settings::AppSettings, String> {
    let settings = state.settings.read().map_err(|e| e.to_string())?;
    Ok(settings.clone())
}

/// Update application settings and persist to disk
#[tauri::command]
pub async fn update_settings(
    mut settings: crate::settings::AppSettings,
    state: State<'_, AppState>,
) -> Result<crate::settings::AppSettings, String> {
    let mut current = state.settings.write().map_err(|e| e.to_string())?;
    // Other settings surfaces may be holding a snapshot from before the backend changed.
    // Only the dedicated field update owns this preference.
    settings.media_backend = current.media_backend;
    settings.save(&state.data_dir)?;
    *current = settings.clone();

    tracing::info!(
        "Settings updated: rewind={}s, buffer={}s, thumbnails={}",
        settings.default_rewind_seconds,
        settings.max_buffer_seconds,
        settings.show_thumbnails,
    );

    Ok(settings)
}

/// Persist only this global field without overwriting unrelated preferences.
#[tauri::command]
pub async fn set_media_backend(
    backend: MediaBackend,
    state: State<'_, AppState>,
) -> Result<MediaBackend, String> {
    let mut current = state.settings.write().map_err(|error| error.to_string())?;
    let mut next = current.clone();
    next.media_backend = backend;
    next.save(&state.data_dir)?;
    *current = next;
    Ok(backend)
}

/// Refresh when opening the desktop settings section; probing PATH can block briefly.
#[tauri::command]
pub async fn media_backend_registry() -> Result<Vec<media_backend::BackendStatus>, String> {
    tokio::task::spawn_blocking(|| {
        media_backend::registry(crate::stitcher::remux::is_ffmpeg_available())
    })
    .await
    .map_err(|error| error.to_string())
}

// --- Session (Segment + Take) Commands ---

/// Get the full session metadata
#[tauri::command]
pub async fn get_session(
    state: State<'_, AppState>,
) -> Result<crate::segment::SessionMetadata, String> {
    let session = state.session.read().map_err(|e| e.to_string())?;
    Ok(session.clone())
}

/// Create a new segment with its first active take
#[tauri::command]
pub async fn create_segment(
    label: Option<String>,
    state: State<'_, AppState>,
) -> Result<crate::segment::Segment, String> {
    // End the current take before starting a new segment
    let last_pts_ms = {
        let summaries = state.buffer.get_gop_summaries();
        summaries.last().map(|s| s.pts_ms).unwrap_or(0)
    };
    let mut session = state.session.write().map_err(|e| e.to_string())?;
    session.end_current_take(last_pts_ms);
    let segment = session.create_segment(label).clone();
    Ok(segment)
}

/// Retry: supersede the active take and create a new one in the same segment
#[tauri::command]
pub async fn retry_take(
    segment_id: u64,
    state: State<'_, AppState>,
) -> Result<crate::segment::Take, String> {
    // End the current take so it retains its duration before superseding
    let last_pts_ms = {
        let summaries = state.buffer.get_gop_summaries();
        summaries.last().map(|s| s.pts_ms).unwrap_or(0)
    };
    let mut session = state.session.write().map_err(|e| e.to_string())?;
    session.end_current_take(last_pts_ms);
    match session.retry_take(segment_id) {
        Some(take) => Ok(take.clone()),
        None => Err(format!("Segment {} not found", segment_id)),
    }
}

/// Change a take's state (Active, Superseded, Alternative, Discarded, Abandoned)
#[tauri::command]
pub async fn set_take_state(
    take_id: u64,
    take_state: String,
    state: State<'_, AppState>,
) -> Result<crate::segment::Take, String> {
    let parsed_state = crate::segment::TakeState::from_str(&take_state)
        .ok_or_else(|| format!("Invalid take state: {}", take_state))?;

    let mut session = state.session.write().map_err(|e| e.to_string())?;
    match session.set_take_state(take_id, parsed_state) {
        Some(take) => Ok(take.clone()),
        None => Err(format!("Take {} not found", take_id)),
    }
}

/// Reorder segments by providing the full ordered list of IDs
#[tauri::command]
pub async fn reorder_segments(
    segment_ids: Vec<u64>,
    state: State<'_, AppState>,
) -> Result<crate::segment::SessionMetadata, String> {
    let mut session = state.session.write().map_err(|e| e.to_string())?;
    session.reorder_segments(&segment_ids);
    Ok(session.clone())
}

/// Move a take from one segment to another
#[tauri::command]
pub async fn move_take(
    take_id: u64,
    target_segment_id: u64,
    state: State<'_, AppState>,
) -> Result<crate::segment::SessionMetadata, String> {
    let mut session = state.session.write().map_err(|e| e.to_string())?;
    if session.move_take(take_id, target_segment_id) {
        Ok(session.clone())
    } else {
        Err(format!(
            "Failed to move take {} to segment {}",
            take_id, target_segment_id
        ))
    }
}

/// Rename a segment (pass null/None to clear custom label)
#[tauri::command]
pub async fn rename_segment(
    segment_id: u64,
    label: Option<String>,
    state: State<'_, AppState>,
) -> Result<crate::segment::Segment, String> {
    let mut session = state.session.write().map_err(|e| e.to_string())?;
    if session.rename_segment(segment_id, label) {
        let segment = session
            .segments
            .iter()
            .find(|s| s.id == segment_id)
            .cloned()
            .ok_or("Segment not found after rename")?;
        Ok(segment)
    } else {
        Err(format!("Segment {} not found", segment_id))
    }
}

/// Save the current session to disk
#[tauri::command]
pub async fn save_session(state: State<'_, AppState>) -> Result<String, String> {
    let session = state.session.read().map_err(|e| e.to_string())?;
    let sessions_dir = state.data_dir.join("sessions");
    let filename = crate::segment::SessionFile::generate_filename();
    let path = sessions_dir.join(format!("{}.json", filename));
    let mut file = crate::segment::SessionFile::new(&session);
    file.save(&path)?;
    Ok(path.to_string_lossy().to_string())
}

/// List all saved sessions
#[tauri::command]
pub async fn list_sessions(
    state: State<'_, AppState>,
) -> Result<Vec<crate::segment::SessionSummary>, String> {
    let sessions_dir = state.data_dir.join("sessions");
    Ok(crate::segment::SessionFile::list_sessions(&sessions_dir))
}

/// Load a saved session by filename
#[tauri::command]
pub async fn load_session(
    session_name: String,
    state: State<'_, AppState>,
) -> Result<crate::segment::SessionMetadata, String> {
    let sessions_dir = state.data_dir.join("sessions");
    let file = crate::segment::SessionFile::load_named(&sessions_dir, &session_name)?;
    let mut session = state.session.write().map_err(|e| e.to_string())?;
    *session = file.metadata.clone();
    tracing::info!(
        "Loaded session '{}' ({} segments)",
        session_name,
        session.segments.len()
    );
    Ok(file.metadata)
}

// --- fMP4 (Fragmented MP4) Commands for MSE Live Preview ---

/// fMP4 init segment result — base64-encoded binary + codec string for MSE.
#[derive(serde::Serialize)]
pub struct Fmp4InitResult {
    pub data: String, // base64-encoded fMP4 init segment
    pub codec: String,
}

/// Get the fMP4 initialization segment (ftyp + moov) plus the correct codec string.
/// Must be appended to the MSE SourceBuffer before any media segments.
#[tauri::command]
pub async fn get_fmp4_init_segment(
    seq: Option<u64>,
    state: State<'_, AppState>,
) -> Result<Fmp4InitResult, String> {
    let (raw, codec) = init_segment_parts(&state, seq)?;
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(&raw);
    tracing::debug!("fMP4 init: {}b raw → {}b base64", raw.len(), data.len());
    Ok(Fmp4InitResult { data, codec })
}

/// Build the VIDEO init segment (raw bytes) + codec string — shared by the invoke command
/// (which base64s it) and the rfcache protocol (which serves the bytes, codec in `x-rf-codec`).
///
/// With `seq`, this is the header of that very group. A stream can come back with another size or
/// encoder, so neither the first header of the session nor the newest one is right for every group.
pub(crate) fn init_segment_parts(
    state: &AppState,
    seq: Option<u64>,
) -> Result<(Vec<u8>, String), String> {
    let avc_header = match seq {
        Some(seq) => headers_for_seq(state, seq).0,
        None => state
            .buffer
            .get_avc_sequence_header()
            .or_else(|| sequence_headers_from_spools(state).0), // fallback for restored footage
    }
    .ok_or_else(|| "No AVC sequence header available yet".to_string())?;

    // Build codec string from AVC sequence header (RTMP wrapper is 5 bytes, then avcC)
    let codec = if avc_header.len() >= 9 {
        let profile = avc_header[6]; // AVCProfileIndication
        let compat = avc_header[7]; // profile_compatibility
        let level = avc_header[8]; // AVCLevelIndication
        format!("avc1.{:02X}{:02X}{:02X}", profile, compat, level)
    } else {
        "avc1.42E01E".to_string()
    };

    tracing::info!("fMP4 init segment requested, codec={}", codec);
    let raw = crate::stitcher::fmp4::create_init_segment(&avc_header)?;
    Ok((raw, codec))
}

/// AUDIO twin of `init_segment_parts`.
pub(crate) fn audio_init_segment_parts(state: &AppState) -> Result<(Vec<u8>, String), String> {
    let hdr = state
        .buffer
        .get_aac_sequence_header()
        .or_else(|| sequence_headers_from_spools(state).1) // fallback for restored footage
        .ok_or_else(|| "No AAC sequence header (stream has no audio yet)".to_string())?;
    let cfg = crate::stitcher::fmp4::parse_aac_config(&hdr)?;
    let raw = crate::stitcher::fmp4::create_audio_init_segment(&hdr)?;
    tracing::info!(
        "fMP4 audio init requested: mp4a.40.{} @ {} Hz",
        cfg.audio_object_type,
        cfg.sample_rate
    );
    Ok((raw, format!("mp4a.40.{}", cfg.audio_object_type)))
}

/// Where a playback GOP was resolved from. Drives the cache's cfg-hash sourcing: a spool-resolved
/// GOP's codec config comes from THAT spool's sidecar, not the live latch (which can hold a NEWER
/// config than old footage — recording the wrong hash would poison cross-run serves).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GopSource {
    Ring,
    ActiveSpool,
    ArchivedSpool(usize),
}

/// Resolve one GOP by global seq for playback: ring window first (no disk IO), then disk
/// spool fallback so playback reaches any take recorded beyond the rolling ring window.
/// Shared with `delay.rs` so Delay Loop uses the same ring-then-spool resolution path.
pub(crate) fn resolve_playback_gop(state: &AppState, seq: u64) -> Option<crate::video::Gop> {
    resolve_playback_gop_with_owner(state, seq).map(|(gop, _, _)| gop)
}

fn retention_resolution_diagnostic(data_dir: &std::path::Path, first: u64, last: u64) -> String {
    crate::spool::swept_spool_identity_for_range(data_dir, first, last)
        .map(|identity| format!("swept by retention ({identity})"))
        .unwrap_or_else(|| "no record".to_string())
}

/// `resolve_playback_gop`, additionally reporting WHO answered, captured at the same
/// instant as the payload. A ring row's epoch, generation and source id come from the same read
/// guard as its GOP, and a spool's identity is read while its lock is still held, so a later
/// evidence pass can tell "the same source, still holding this media" apart from "something else
/// is there now" without re-reading ownership that may already have moved.
fn resolve_playback_gop_with_owner(
    state: &AppState,
    seq: u64,
) -> Option<(crate::video::Gop, GopSource, ResolvedOwner)> {
    // One guard yields the payload AND the row's identity, so an eviction cannot interleave
    // between them. A poisoned ingest lock falls through to the durable sources instead of
    // panicking the reading thread.
    if let Ok(Some((observation, _live))) = state.buffer.observe_seq(seq) {
        let identity = RingRowIdentity {
            seq: observation.seq,
            generation: observation.generation,
            epoch_id: observation.epoch_id,
            source_id: observation.source_id,
        };
        return Some((
            observation.payload,
            GopSource::Ring,
            ResolvedOwner::Ring(identity),
        ));
    }
    if let Ok(mut sp) = state.spool.lock() {
        if let Some(sp) = sp.as_mut() {
            match sp.read_range(seq, seq) {
                Ok(mut v) if !v.is_empty() => {
                    let identity = SpoolIdentity {
                        source_id: sp.source_id(),
                        first_seq: sp.first_seq(),
                        last_seq: sp.last_seq(),
                    };
                    return Some((
                        v.remove(0).1,
                        GopSource::ActiveSpool,
                        ResolvedOwner::Spool(identity),
                    ));
                }
                Ok(_) => {} // never spooled (pre-arm / paused GOP)
                Err(e) => tracing::warn!("Playback spool read failed for seq {}: {}", seq, e),
            }
        }
    }
    // Check archived spools from previous runs so restored takes resolve across restarts.
    if let Ok(mut archived) = state.archived_spools.lock() {
        for (i, sp) in archived.iter_mut().enumerate() {
            let covers = sp
                .first_seq()
                .zip(sp.last_seq())
                .map_or(false, |(f, l)| seq >= f && seq <= l);
            if !covers {
                continue;
            }
            match sp.read_range(seq, seq) {
                Ok(mut v) if !v.is_empty() => {
                    let identity = SpoolIdentity {
                        source_id: sp.source_id(),
                        first_seq: sp.first_seq(),
                        last_seq: sp.last_seq(),
                    };
                    return Some((
                        v.remove(0).1,
                        GopSource::ArchivedSpool(i),
                        ResolvedOwner::Spool(identity),
                    ));
                }
                Ok(_) => {}
                Err(e) => tracing::warn!("Archived spool read failed for seq {}: {}", seq, e),
            }
        }
    }
    None
}

/// Is `seq` inside the active or an archived spool's range? Covered identities are durable across a
/// relaunch because startup forward-reseeds the ring past every spool high-water mark. Uncovered
/// identities (ingest-only pre-arm / post-stop tails) remain process-lifetime unique but RAM-only.
fn seq_spool_covered(state: &AppState, seq: u64) -> bool {
    let in_range =
        |f: Option<u64>, l: Option<u64>| f.zip(l).map_or(false, |(f, l)| seq >= f && seq <= l);
    if let Ok(sp) = state.spool.lock() {
        if let Some(sp) = sp.as_ref() {
            if in_range(sp.first_seq(), sp.last_seq()) {
                return true;
            }
        }
    }
    if let Ok(archived) = state.archived_spools.lock() {
        for sp in archived.iter() {
            if in_range(sp.first_seq(), sp.last_seq()) {
                return true;
            }
        }
    }
    false
}

/// The codec sequence headers (avc, aac) that group `seq` was encoded with, from the epoch noted on
/// it in memory or in its spool. A spool that never recorded epochs has a single configuration.
/// Reads no footage. Both are `None` when the group is gone.
fn headers_for_seq(state: &AppState, seq: u64) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    if let Some(row) = state.buffer.ingest_evidence(seq) {
        return state
            .buffer
            .codec_headers_for_epoch(row.epoch_id)
            .unwrap_or((None, None));
    }
    let from_spool = |spool: &mut crate::spool::GopSpool| {
        let epoch = *spool.epoch_ids_for_seq_range(seq, seq).first()?;
        Some(match epoch {
            Some(epoch) => spool.read_codec_epoch(epoch).unwrap_or((None, None)),
            None => spool.read_codec_sidecar(),
        })
    };
    if let Ok(mut active) = state.spool.lock() {
        if let Some(headers) = active.as_mut().and_then(from_spool) {
            return headers;
        }
    }
    if let Ok(mut archived) = state.archived_spools.lock() {
        if let Some(headers) = archived.iter_mut().find_map(from_spool) {
            return headers;
        }
    }
    (None, None)
}

/// The open project's id — the disk cache's namespace (janitor scoping + delete-with-project).
fn current_project_id(state: &AppState) -> u64 {
    state.project.read().map(|p| p.id).unwrap_or(0)
}

/// The open project's Good-take shipping ranges — the janitor never evicts these (the footage
/// the user has decided ships must stay cheap to play). Active = Good in the current enum.
fn good_take_ranges(state: &AppState) -> Vec<(u64, u64)> {
    state
        .project
        .read()
        .map(|p| {
            p.segments
                .iter()
                .flat_map(|s| s.takes.iter())
                .filter(|t| t.state == crate::types::TakeState::Active)
                .map(|t| {
                    (
                        t.buffer_range.first_gop_index,
                        t.buffer_range.last_gop_index,
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Run the cache janitor when a `put` reported it due — computed OUTSIDE the cache lock, then
/// the sweep re-locks (the sweep itself does directory IO; brief and throttled to ~1/64MB).
fn maybe_run_cache_janitor(state: &AppState, due: bool, project_id: u64) {
    if !due {
        return;
    }
    let protected = good_take_ranges(state);
    if let Ok(mut c) = state.fmp4_cache.lock() {
        c.janitor(project_id, &protected);
    }
}

/// Headers for a project export: ring first, then the spool sidecars. Split out so a unit
/// test can prove the restart case (empty ring, headers only on disk) without FFmpeg.
fn export_sequence_headers(state: &AppState) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let avc = state.buffer.get_avc_sequence_header();
    let aac = state.buffer.get_aac_sequence_header();
    if avc.is_some() && aac.is_some() {
        return (avc, aac);
    }
    let (spool_avc, spool_aac) = sequence_headers_from_spools(state);
    (avc.or(spool_avc), aac.or(spool_aac))
}

/// Sequence-header fallback for restored takes: live headers are stream-scoped in memory,
/// so fall back to codec sidecars persisted beside the active spool and archived spools
/// (newest first). Returns `(avc, aac)`.
fn sequence_headers_from_spools(state: &AppState) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    if let Ok(mut sp) = state.spool.lock() {
        if let Some(sp) = sp.as_mut() {
            let pair = sp.read_codec_sidecar();
            if pair.0.is_some() || pair.1.is_some() {
                return pair;
            }
        }
    }
    if let Ok(mut archived) = state.archived_spools.lock() {
        for sp in archived.iter_mut().rev() {
            let pair = sp.read_codec_sidecar();
            if pair.0.is_some() || pair.1.is_some() {
                return pair;
            }
        }
    }
    (None, None)
}

/// Return `(seq, duration_ms)` pairs for a seq range using real group lengths (same clock truth
/// as export) so assembled preview and Library thumbnails align with playback fragments.
#[tauri::command]
pub async fn get_gop_durations(
    first_seq: u64,
    last_seq: u64,
    state: State<'_, AppState>,
) -> Result<Vec<(u64, u64)>, String> {
    let mut seqs = Vec::new();
    let mut sources = Vec::new();
    let mut times = Vec::new();
    for seq in first_seq..=last_seq.min(first_seq.saturating_add(10_000)) {
        if let Some((gop, source, _)) = resolve_playback_gop_with_owner(&state, seq) {
            seqs.push(seq);
            sources.push(source);
            times.push(crate::stitcher::GopTimes::of(&gop));
        }
    }
    let lengths = crate::stitcher::clock::real_lengths_ms(&times, |a, b| {
        sources[a] == sources[b] && seqs[a].checked_add(1) == Some(seqs[b])
    });
    Ok(seqs.into_iter().zip(lengths).collect())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TakeDurationEntry {
    pub duration_ms: u64,
    pub first_gop_index: u64,
    pub last_gop_index: u64,
    pub stored_duration_ms: u64,
    /// Per-GOP `(real_ms, stored_ms)` pairs, included only when the Take has markers and at least
    /// one group's real length differs from its stored length (for `storedToPlaybackMs`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gops: Vec<(u64, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectTakeDurations {
    pub project_id: u64,
    pub durations: HashMap<u64, TakeDurationEntry>,
}

struct TakeDurationTask {
    take_id: u64,
    first_gop_index: u64,
    last_gop_index: u64,
    stored_duration_ms: u64,
    has_markers: bool,
    groups: std::collections::BTreeMap<u64, (RecordedIn, Place)>,
}

fn prepare_take_duration_tasks(
    state: &AppState,
    project: &crate::types::Project,
    take_ids: Option<&std::collections::HashSet<u64>>,
) -> Vec<TakeDurationTask> {
    let mut tasks = Vec::new();
    for segment in &project.segments {
        for take in &segment.takes {
            if take.duration_ms == 0 || Some(take.id) == project.recording_take_id {
                continue;
            }
            if let Some(wanted) = take_ids {
                if !wanted.contains(&take.id) {
                    continue;
                }
            }
            let range = &take.buffer_range;
            let got = groups_of_take(state, take, range);
            if !got.contains_key(&range.first_gop_index) || !got.contains_key(&range.last_gop_index)
            {
                continue;
            }
            tasks.push(TakeDurationTask {
                take_id: take.id,
                first_gop_index: range.first_gop_index,
                last_gop_index: range.last_gop_index,
                stored_duration_ms: take.duration_ms,
                has_markers: !take.markers.is_empty(),
                groups: got,
            });
        }
    }
    tasks
}

fn compute_take_durations(
    tasks: Vec<TakeDurationTask>,
    buffer: Arc<crate::buffer::RingBuffer>,
) -> HashMap<u64, TakeDurationEntry> {
    let mut out = HashMap::with_capacity(tasks.len());
    for task in tasks {
        let mut readers = HashMap::new();
        let mut seqs = Vec::with_capacity(task.groups.len());
        let mut sources = Vec::with_capacity(task.groups.len());
        let mut times = Vec::with_capacity(task.groups.len());
        let mut ok = true;
        for (&seq, &(source, ref place)) in &task.groups {
            let gop_times = match place {
                Place::Memory(item) => Ok(GopTimes::of(&item.gop)),
                Place::File(snapshot) => {
                    let key = Arc::as_ptr(snapshot) as usize;
                    crate::take_media::spool_read(|| {
                        let reader = match readers.entry(key) {
                            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                            std::collections::hash_map::Entry::Vacant(entry) => {
                                entry.insert(snapshot.open_reader()?)
                            }
                        };
                        reader
                            .read_heads(seq)?
                            .as_ref()
                            .map(GopTimes::of)
                            .ok_or_else(Place::missing)
                    })
                }
            };
            let gop_times = match gop_times {
                Ok(t) => Some(t),
                Err(_) => group_in_memory(&buffer, seq, source).map(|item| GopTimes::of(&item.gop)),
            };
            let Some(gop_times) = gop_times else {
                ok = false;
                break;
            };
            seqs.push(seq);
            sources.push(source);
            times.push(gop_times);
        }
        if !ok || times.is_empty() {
            continue;
        }
        let lengths = crate::stitcher::clock::real_lengths_ms(&times, |a, b| {
            sources[a] == sources[b] && seqs[a].checked_add(1) == Some(seqs[b])
        });
        let total: u64 = lengths.iter().copied().sum();
        if total > 0 {
            let gops = if task.has_markers
                && lengths
                    .iter()
                    .zip(&times)
                    .any(|(&real, t)| real != t.length_ms.max(0) as u64)
            {
                lengths
                    .into_iter()
                    .zip(&times)
                    .map(|(real, t)| (real, t.length_ms.max(0) as u64))
                    .collect()
            } else {
                Vec::new()
            };
            out.insert(
                task.take_id,
                TakeDurationEntry {
                    duration_ms: total,
                    first_gop_index: task.first_gop_index,
                    last_gop_index: task.last_gop_index,
                    stored_duration_ms: task.stored_duration_ms,
                    gops,
                },
            );
        }
    }
    out
}

/// Real playback/export length of each requested finished Take in `project` whose footage is on
/// disk or in memory, using the same `real_lengths_ms` clock truth as playback and export.
/// Read-only: never mutates `project` or any file on disk.
pub fn project_real_take_durations(
    state: &AppState,
    project: &crate::types::Project,
    take_ids: Option<&std::collections::HashSet<u64>>,
) -> HashMap<u64, TakeDurationEntry> {
    let tasks = prepare_take_duration_tasks(state, project, take_ids);
    compute_take_durations(tasks, Arc::clone(&state.buffer))
}

/// Read-only real Take lengths for the currently open project so the Segment list and Export-Prep
/// match playback and export on older recordings without rewriting `project.json`.
#[tauri::command]
pub async fn project_take_durations(
    take_ids: Option<Vec<u64>>,
    state: State<'_, AppState>,
) -> Result<ProjectTakeDurations, String> {
    let project = state.project.read().map_err(|e| e.to_string())?.clone();
    let filter: Option<std::collections::HashSet<u64>> =
        take_ids.map(|ids| ids.into_iter().collect());
    let tasks = prepare_take_duration_tasks(&state, &project, filter.as_ref());
    let durations = if tasks.is_empty() {
        HashMap::new()
    } else {
        let buffer = Arc::clone(&state.buffer);
        tokio::task::spawn_blocking(move || compute_take_durations(tasks, buffer))
            .await
            .map_err(|e| e.to_string())?
    };
    Ok(ProjectTakeDurations {
        project_id: project.id,
        durations,
    })
}

/// Per-track header evidence for the SELECTED records of one source, plus the bounded, non-secret
/// facts the diagnostic warning reports.
struct SourceSelectionEvidence {
    /// Stable, non-path kind label.
    kind: &'static str,
    /// Stable non-path identity token for correlating two reports, or `unproven`. Derived from the
    /// source-session id; never a filename, directory, project name, or media content.
    token: String,
    /// Distinct ASSIGNED epoch IDs the selection covers (capped by the caller when reported).
    assigned_epochs: Vec<u32>,
    /// A selected record carries NO recorded epoch assignment (or no index entry at all). Settled
    /// evidence of absent ownership.
    unassigned_records: bool,
    /// A selected record IS assigned, but the registry yields no usable definition for that epoch.
    /// Kept separate from `unassigned_records` on purpose: the legacy epoch-zero licence answers
    /// "which epoch owns this record", so it can never repair a missing DEFINITION.
    definition_missing: bool,
    /// The source's evidence could not be read at this moment, or the media left the source
    /// between resolution and evidence. Transient, and reported as retryable.
    unreadable: bool,
    video: crate::playback_plan::TrackHeaderEvidence,
    audio: crate::playback_plan::TrackHeaderEvidence,
}

/// One ring row's identity as observed under the SAME read guard that produced its GOP.
///
/// Playback resolution and codec evidence are two passes over a live ring, so an eviction between
/// them used to erase the row and be read as unknown provenance. Capturing identity at resolution
/// means the later pass only has to find the epoch DEFINITION, and a row that has since moved to
/// the durable spool is reported as a transient read, never as absent ownership.
#[derive(Debug, Clone, Copy)]
struct RingRowIdentity {
    seq: u64,
    /// The clear-buffer generation stored ON THE ROW. A later snapshot disagreeing means the ring
    /// was cleared and reseeded, so the same seq is no longer the same media.
    generation: u64,
    epoch_id: u32,
    source_id: crate::buffer::SourceId,
}

/// The identity of the SPOOL that answered resolution, so the evidence pass can prove it is still
/// reading the same source rather than whatever now sits at that index.
#[derive(Debug, Clone, Copy)]
struct SpoolIdentity {
    /// `None` for a legacy spool that never recorded one; then coverage alone must match.
    source_id: Option<crate::buffer::SourceId>,
    first_seq: Option<u64>,
    last_seq: Option<u64>,
}

/// What resolution proved about the source that answered ONE requested sequence.
#[derive(Debug, Clone, Copy)]
enum ResolvedOwner {
    Ring(RingRowIdentity),
    Spool(SpoolIdentity),
}

/// Resolve ONE track across the distinct assigned epochs, given each epoch's registered pair.
/// Video and audio are resolved from their OWN member bytes: a codec epoch identifies the
/// (AVC, AAC) PAIR, so two IDs can differ because only the audio configuration changed, and
/// pair-id inequality alone must never block a track whose bytes are identical.
fn track_from_pairs(
    pairs: &[(Option<Vec<u8>>, Option<Vec<u8>>)],
    video: bool,
) -> crate::playback_plan::TrackHeaderEvidence {
    let members: Vec<Option<Vec<u8>>> = pairs
        .iter()
        .map(|(avc, aac)| if video { avc.clone() } else { aac.clone() })
        .collect();
    crate::playback_plan::resolve_assigned_track(&members)
}

/// Selected-record evidence for one spool. Only the epochs the SELECTED records are assigned to
/// are consulted, so a GOP an assembled plan excluded never contributes one.
///
/// An unassigned record is UNKNOWN provenance, not epoch zero: the v2 writer assigns on every
/// evidenced append, and a lost checkpoint can drop a newly minted epoch definition together with
/// its assignment. The single exception is a spool whose sidecar document is genuinely pre-v2,
/// where epoch-zero ownership is provable from the document shape; that support is preserved
/// exactly and nothing wider is inferred.
fn spool_selection_evidence(
    spool: &mut crate::spool::GopSpool,
    runs: &[(u64, u64)],
    kind: &'static str,
) -> SourceSelectionEvidence {
    use crate::playback_plan::TrackHeaderEvidence;
    use crate::spool::CodecEpochEvidence;
    let token = spool
        .source_id()
        .map(source_token)
        .unwrap_or_else(|| "unproven".to_string());
    let (assigned, mut unassigned_records) = spool.selected_epoch_assignments(runs);

    let mut pairs: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)> = Vec::new();
    // Three outcomes, kept apart on purpose. An assigned epoch whose DEFINITION the registry
    // cannot produce is not the same failure as a record with no assignment, and neither is the
    // same as a registry that could not be read at all.
    let mut definition_missing = false;
    let mut unreadable = false;
    for &id in &assigned {
        match spool.read_codec_epoch_evidence(id) {
            CodecEpochEvidence::Found(pair) => pairs.push(pair),
            CodecEpochEvidence::Absent => definition_missing = true,
            CodecEpochEvidence::Unreadable => unreadable = true,
        }
    }
    if unassigned_records && spool.legacy_epoch_zero_authorized() {
        // Positively justified legacy support, and only this: the pre-v2 writer recorded one
        // configuration for the whole payload, so its unassigned records ARE epoch zero.
        //
        // It answers ownership ONLY. It is gated on `unassigned_records` alone and never clears
        // `definition_missing`: an assigned epoch whose definition is gone stays unknown, because
        // epoch zero is not that epoch and substituting it would assert the wrong configuration.
        match spool.read_codec_epoch_evidence(0) {
            CodecEpochEvidence::Found(pair) => {
                if !pairs.contains(&pair) {
                    pairs.push(pair);
                }
                unassigned_records = false;
            }
            // A legacy document with no usable epoch zero authorizes nothing.
            CodecEpochEvidence::Absent => {}
            CodecEpochEvidence::Unreadable => unreadable = true,
        }
    }

    let (video, audio) = if unassigned_records || definition_missing {
        (TrackHeaderEvidence::Unknown, TrackHeaderEvidence::Unknown)
    } else if unreadable {
        (
            TrackHeaderEvidence::Unreadable,
            TrackHeaderEvidence::Unreadable,
        )
    } else {
        (
            track_from_pairs(&pairs, true),
            track_from_pairs(&pairs, false),
        )
    };
    SourceSelectionEvidence {
        kind,
        token,
        assigned_epochs: assigned,
        unassigned_records,
        definition_missing,
        unreadable,
        video,
        audio,
    }
}

/// Selected-record evidence for RING records. The ring carries a per-record epoch id and its own
/// registry, so the first/live sequence-header latch is NOT consulted: a selected GOP recorded in
/// a different epoch than the latch would otherwise be initialised from an unrelated header.
///
/// Membership and epoch OWNERSHIP are not re-read here. They were observed under the same read
/// guard that produced each GOP during resolution (`rows`), so an eviction in between cannot erase
/// them. This pass only looks up the epoch DEFINITIONS, and it treats every disagreement with the
/// resolution-time identity as CHANGED RESIDENCY rather than absent ownership:
///
/// - a poisoned ring lock is a failed read;
/// - a row that has since left the ring (evicted, very likely already durable in the spool) is a
///   failed read of the ring, not proof the record has no configuration;
/// - a row whose stored clear-buffer generation changed is a different medium under the same seq,
///   so its evidence is refused rather than adopted.
///
/// All three report `Unreadable`, which reaches the user as retryable: the next attempt resolves
/// the same sequences from the durable spool and answers properly. Nothing is re-resolved here,
/// no ownership is silently switched, and the ring registry and its storage are untouched.
fn ring_selection_evidence(
    state: &AppState,
    runs: &[(u64, u64)],
    rows: &[RingRowIdentity],
) -> SourceSelectionEvidence {
    use crate::playback_plan::TrackHeaderEvidence;
    use std::collections::HashMap;

    let mut assigned: Vec<u32> = Vec::new();
    for row in rows {
        if !assigned.contains(&row.epoch_id) {
            assigned.push(row.epoch_id);
        }
    }
    // One ring session answered these rows, or resolution crossed a boundary it must not cross.
    let mut sources = rows.iter().map(|row| row.source_id);
    let token = match sources.next() {
        Some(first) if sources.all(|id| id == first) => source_token(first),
        Some(_) => "mixed".to_string(),
        None => "ring".to_string(),
    };
    if token == "mixed" {
        // Settled: these rows were read, and they do not belong to one recording session.
        return SourceSelectionEvidence {
            kind: "ring",
            token,
            assigned_epochs: assigned,
            unassigned_records: true,
            definition_missing: false,
            unreadable: false,
            video: TrackHeaderEvidence::Unknown,
            audio: TrackHeaderEvidence::Unknown,
        };
    }

    // Definitions come from the ring's own registry, gathered per RUN so no excluded record is
    // swept in. A row still resident also re-proves its generation from that same guard.
    let mut definitions: HashMap<u32, Option<(Option<Vec<u8>>, Option<Vec<u8>>)>> = HashMap::new();
    let mut resident: HashMap<u64, u64> = HashMap::new();
    let mut unreadable = false;
    for &(first, last) in runs {
        match state.buffer.snapshot_seq_range(first, last) {
            Ok(snapshot) => {
                for entry in &snapshot.entries {
                    resident.insert(entry.seq, entry.generation);
                }
                for epoch in &snapshot.codec_epochs {
                    definitions
                        .entry(epoch.epoch_id)
                        .or_insert_with(|| epoch.header_bytes());
                }
            }
            Err(_) => unreadable = true,
        }
    }

    let mut pairs: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)> = Vec::new();
    let mut definition_missing = false;
    for row in rows {
        match resident.get(&row.seq) {
            // Still the same medium: its definition is authoritative.
            Some(&generation) if generation == row.generation => {}
            // Evicted, or cleared and reseeded under the same seq. Changed residency.
            _ => {
                unreadable = true;
                continue;
            }
        }
        match definitions.get(&row.epoch_id) {
            // Read successfully, and the registry itself records no usable definition.
            Some(None) => definition_missing = true,
            Some(Some(pair)) => {
                if !pairs.contains(pair) {
                    pairs.push(pair.clone());
                }
            }
            // Resident row whose epoch the snapshot did not carry: a read gap, not absent
            // ownership. `snapshot_seq_range` only returns epochs for rows it saw.
            None => unreadable = true,
        }
    }

    let (video, audio) = if definition_missing {
        (TrackHeaderEvidence::Unknown, TrackHeaderEvidence::Unknown)
    } else if unreadable {
        (
            TrackHeaderEvidence::Unreadable,
            TrackHeaderEvidence::Unreadable,
        )
    } else {
        (
            track_from_pairs(&pairs, true),
            track_from_pairs(&pairs, false),
        )
    };
    SourceSelectionEvidence {
        kind: "ring",
        token,
        assigned_epochs: assigned,
        // Ring ownership is stamped on every row at push, so a resolved row is never unassigned.
        unassigned_records: false,
        definition_missing,
        unreadable,
        video,
        audio,
    }
}

/// A stable, non-path correlation token for one source session. A short digest prefix of the
/// identity: enough to tell two sources apart across two reports, and it carries no filename,
/// directory, project name, or media content.
fn source_token(id: crate::buffer::SourceId) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(id.to_hex().as_bytes());
    format!("{:x}", digest)[..12].to_string()
}

/// `headers_for_seq`, narrowed to the SELECTED records and resolved per track.
///
/// Every failure to REACH the source that answered resolution (a poisoned lock, a slot that has
/// since been emptied, an archived index that no longer holds the same spool) is reported as
/// transient and retryable, never as proof that ownership was not recorded. The spool's identity
/// is re-validated before its evidence is used, so an index that shifted underneath is refused
/// rather than silently read as a different recording.
fn selection_evidence(
    state: &AppState,
    source: GopSource,
    runs: &[(u64, u64)],
    owner: Option<&ResolvedOwner>,
    ring_rows: &[RingRowIdentity],
) -> SourceSelectionEvidence {
    use crate::playback_plan::TrackHeaderEvidence;
    let unreadable = |kind: &'static str| SourceSelectionEvidence {
        kind,
        token: "unreadable".to_string(),
        assigned_epochs: Vec::new(),
        unassigned_records: false,
        definition_missing: false,
        unreadable: true,
        video: TrackHeaderEvidence::Unreadable,
        audio: TrackHeaderEvidence::Unreadable,
    };
    let expected = match owner {
        Some(ResolvedOwner::Spool(identity)) => Some(*identity),
        _ => None,
    };
    // Same session, and STILL covering what it answered for. A legacy spool records no source id,
    // so coverage alone must carry it; that is the pre-v2 limit, not a new inference.
    //
    // Identity is the source and the start, not the end. A recording that is still capturing
    // appends while an older take is being resolved, which advances `last_seq` with no bearing on
    // the selected records; demanding the exact end made an ordinary concurrent append look like a
    // vanished source and refused a perfectly readable old take. Growth past the selection is
    // therefore allowed, while a different source, a moved start, or a spool that no longer spans
    // the selection is still refused. Holes INSIDE the selection are not an identity question:
    // `selected_epoch_assignments` consults every selected sequence individually and reports a gap
    // as unassigned, so this check must not convert one into a transient read failure.
    let still_the_same = |spool: &crate::spool::GopSpool| match expected {
        None => false,
        Some(identity) => {
            if spool.source_id() != identity.source_id || spool.first_seq() != identity.first_seq {
                return false;
            }
            match (spool.first_seq(), spool.last_seq()) {
                (Some(first), Some(last)) => runs
                    .iter()
                    .all(|&(run_first, run_last)| run_first >= first && run_last <= last),
                _ => false,
            }
        }
    };
    match source {
        GopSource::Ring => ring_selection_evidence(state, runs, ring_rows),
        GopSource::ActiveSpool => match state.spool.lock() {
            Ok(mut slot) => match slot.as_mut() {
                Some(spool) if still_the_same(spool) => {
                    spool_selection_evidence(spool, runs, "spool")
                }
                _ => unreadable("spool"),
            },
            Err(_) => unreadable("spool"),
        },
        GopSource::ArchivedSpool(i) => match state.archived_spools.lock() {
            Ok(mut spools) => match spools.get_mut(i) {
                Some(spool) if still_the_same(spool) => {
                    spool_selection_evidence(spool, runs, "archived-spool")
                }
                _ => unreadable("archived-spool"),
            },
            Err(_) => unreadable("archived-spool"),
        },
    }
}

/// Build the VIDEO init segment from the SELECTED media's own AVC header. Same builder and same
/// codec-string derivation as `init_segment_parts`, but the bytes come from the selection instead
/// of the live latch, and an unreadable header is an explicit verdict - never a guessed default.
fn selected_video_init(
    header: &[u8],
) -> Result<crate::playback_plan::InitSegment, crate::playback_plan::HeaderState> {
    use base64::Engine;
    if header.len() < 9 {
        return Err(crate::playback_plan::HeaderState::Unreadable);
    }
    // RTMP wrapper is 5 bytes, then avcC: profile / compatibility / level.
    let codec = format!("avc1.{:02X}{:02X}{:02X}", header[6], header[7], header[8]);
    let raw = crate::stitcher::fmp4::create_init_segment(header)
        .map_err(|_| crate::playback_plan::HeaderState::Unreadable)?;
    Ok(crate::playback_plan::InitSegment {
        data: base64::engine::general_purpose::STANDARD.encode(&raw),
        codec,
    })
}

/// AUDIO twin of `selected_video_init`.
fn selected_audio_init(
    header: &[u8],
) -> Result<crate::playback_plan::InitSegment, crate::playback_plan::HeaderState> {
    use base64::Engine;
    let cfg = crate::stitcher::fmp4::parse_aac_config(header)
        .map_err(|_| crate::playback_plan::HeaderState::Unreadable)?;
    let raw = crate::stitcher::fmp4::create_audio_init_segment(header)
        .map_err(|_| crate::playback_plan::HeaderState::Unreadable)?;
    Ok(crate::playback_plan::InitSegment {
        data: base64::engine::general_purpose::STANDARD.encode(&raw),
        codec: format!("mp4a.40.{}", cfg.audio_object_type),
    })
}

/// Read-only playback evidence and scoped initialization for an exact selected sequence list.
/// One resolution pass per requested position yields each GOP's duration and whether it carries
/// audio packets, so callers neither scan spools twice nor infer missing audio from init errors.
///
/// The returned init segments are built from the SELECTED records' own codec headers, resolved
/// per source and per codec epoch. Nothing global participates: not the live latch of a later
/// recording, not a neighbouring spool's sidecar, not a default codec string. A selected source
/// or epoch with no recorded header fails closed as `missing`.
///
/// Membership and order follow the request exactly: assembled plans pass their own sequence list,
/// so excluded GOPs between two selected ones are never resolved, never planned, and never
/// consulted for codec evidence. The legacy `get_gop_durations`, init and fragment endpoints are
/// unchanged.
#[tauri::command]
pub async fn get_playback_plan_evidence(
    seqs: Vec<u64>,
    state: State<'_, AppState>,
) -> Result<crate::playback_plan::PlaybackPlanEvidence, String> {
    use crate::playback_plan as plan;
    plan::validate_request(&seqs)?;

    let mut resolved_meta: Vec<Option<(u64, GopSource, crate::stitcher::GopTimes, u64, bool)>> =
        Vec::with_capacity(seqs.len());
    // The SELECTED seqs each source answered - grouped into contiguous runs below, never a
    // min..max span that would sweep in excluded records. Each group also carries the owner
    // identity observed AT RESOLUTION, so the evidence pass can prove it is still reading the
    // same media instead of re-deriving ownership that may since have moved.
    let mut sources: Vec<(GopSource, Vec<u64>, ResolvedOwner, Vec<RingRowIdentity>)> = Vec::new();
    for &seq in &seqs {
        match resolve_playback_gop_with_owner(&state, seq) {
            Some((gop, source, owner)) => {
                let row = match owner {
                    ResolvedOwner::Ring(identity) => Some(identity),
                    ResolvedOwner::Spool(_) => None,
                };
                match sources.iter_mut().find(|(s, ..)| *s == source) {
                    Some((_, selected, _, rows)) => {
                        selected.push(seq);
                        rows.extend(row);
                    }
                    None => sources.push((source, vec![seq], owner, row.into_iter().collect())),
                }
                let stored_ms = gop.duration.as_millis() as u64;
                let has_audio = plan::has_audio_packets(&gop.frames);
                let gop_times = crate::stitcher::GopTimes::of(&gop);
                resolved_meta.push(Some((seq, source, gop_times, stored_ms, has_audio)));
            }
            None => resolved_meta.push(None),
        }
    }
    let mut present_seqs = Vec::with_capacity(resolved_meta.len());
    let mut present_sources = Vec::with_capacity(resolved_meta.len());
    let mut present_times = Vec::with_capacity(resolved_meta.len());
    for entry in resolved_meta.iter().flatten() {
        present_seqs.push(entry.0);
        present_sources.push(entry.1);
        present_times.push(entry.2);
    }
    let real_lengths = crate::stitcher::clock::real_lengths_ms(&present_times, |a, b| {
        present_sources[a] == present_sources[b]
            && present_seqs[a].checked_add(1) == Some(present_seqs[b])
    });
    let mut real_iter = real_lengths.into_iter();
    let resolved: Vec<Option<(u64, u64, bool)>> = resolved_meta
        .into_iter()
        .map(|entry| {
            entry.map(|(_, _, _, stored_ms, has_audio)| {
                let real_ms = real_iter.next().unwrap_or(stored_ms);
                (real_ms, stored_ms, has_audio)
            })
        })
        .collect();

    let mut per_source: Vec<SourceSelectionEvidence> = Vec::new();
    for (source, selected, owner, rows) in &sources {
        let runs = plan::contiguous_runs(selected);
        per_source.push(selection_evidence(
            &state,
            *source,
            &runs,
            Some(owner),
            rows,
        ));
    }

    // Each track is combined from its OWN member bytes across the selected sources, so the same
    // AVC under two epoch IDs stays usable while only the changed track is blocked.
    let video_parts: Vec<_> = per_source.iter().map(|s| s.video.clone()).collect();
    let audio_parts: Vec<_> = per_source.iter().map(|s| s.audio.clone()).collect();

    let (video_header, video_init) =
        match plan::track_verdict(plan::combine_track_evidence(&video_parts)) {
            Err(verdict) => (verdict, None),
            Ok(header) => match selected_video_init(&header) {
                Ok(init) => (plan::HeaderState::Usable, Some(init)),
                Err(verdict) => (verdict, None),
            },
        };
    let (audio_header, audio_init) =
        match plan::track_verdict(plan::combine_track_evidence(&audio_parts)) {
            Err(verdict) => (verdict, None),
            Ok(header) => match selected_audio_init(&header) {
                Ok(init) => (plan::HeaderState::Usable, Some(init)),
                Err(verdict) => (verdict, None),
            },
        };

    let evidence = plan::build_with_stored(
        &seqs,
        &resolved,
        audio_header,
        video_header,
        video_init,
        audio_init,
    );
    log_plan_evidence(&seqs, &per_source, &evidence);
    Ok(evidence)
}

/// Bounded diagnostics for one plan request. A fully usable plan stays at `debug` (this runs once
/// per take load, not per frame, but there is no reason to log a success at `info`). Any verdict a
/// user can be refused on is reported once at `warn`, because the refusal was previously invisible
/// at the default `info` filter.
///
/// Privacy bound, deliberate: request size and seq BOUNDS only, source kind plus a stable non-path
/// token, capped epoch-id and unknown summaries with the omitted count stated, per-track verdicts,
/// and header LENGTH plus a short digest prefix. No raw header or media bytes, no file paths, no
/// project or take names, no transcript text, and no secrets.
fn log_plan_evidence(
    seqs: &[u64],
    per_source: &[SourceSelectionEvidence],
    evidence: &crate::playback_plan::PlaybackPlanEvidence,
) {
    use crate::playback_plan::HeaderState;
    const EPOCH_SUMMARY_LIMIT: usize = 8;
    const SOURCE_SUMMARY_LIMIT: usize = 4;

    let usable = evidence.video_header == HeaderState::Usable
        && (evidence.audio_header == HeaderState::Usable
            || evidence.audio != Some(crate::playback_plan::AudioLayout::Required));
    let bounds = match (seqs.iter().min(), seqs.iter().max()) {
        (Some(first), Some(last)) => format!("{first}..{last}"),
        _ => "none".to_string(),
    };
    let shown = per_source.len().min(SOURCE_SUMMARY_LIMIT);
    let summary = per_source[..shown]
        .iter()
        .map(|source| {
            let ids = source
                .assigned_epochs
                .iter()
                .take(EPOCH_SUMMARY_LIMIT)
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let omitted = source
                .assigned_epochs
                .len()
                .saturating_sub(EPOCH_SUMMARY_LIMIT);
            format!(
                "{}#{}[epochs={}{} unassigned={} no_definition={} unreadable={}]",
                source.kind,
                source.token,
                if ids.is_empty() { "none" } else { &ids },
                if omitted > 0 {
                    format!("+{omitted} omitted")
                } else {
                    String::new()
                },
                source.unassigned_records,
                source.definition_missing,
                source.unreadable,
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    let omitted_sources = per_source.len().saturating_sub(shown);
    let digest = |init: &Option<crate::playback_plan::InitSegment>| match init {
        Some(init) => format!("codec={} init_b64_len={}", init.codec, init.data.len()),
        None => "none".to_string(),
    };

    if usable {
        tracing::debug!(
            "playback plan evidence: {} requested (seqs {}), {} resolved, {} missing, audio={:?}, headers v={:?} a={:?}, sources: {}{}",
            seqs.len(), bounds, evidence.items.len(), evidence.missing.len(),
            evidence.audio, evidence.video_header, evidence.audio_header, summary,
            if omitted_sources > 0 { format!(" (+{omitted_sources} sources omitted)") } else { String::new() },
        );
        return;
    }
    tracing::warn!(
        "playback plan refused: {} requested (seqs {}), {} resolved, {} missing, audio={:?}, video={:?} ({}), audio_header={:?} ({}), sources: {}{}",
        seqs.len(), bounds, evidence.items.len(), evidence.missing.len(),
        evidence.audio,
        evidence.video_header, digest(&evidence.video_init),
        evidence.audio_header, digest(&evidence.audio_init),
        summary,
        if omitted_sources > 0 { format!(" (+{omitted_sources} sources omitted)") } else { String::new() },
    );
}

/// Get the AUDIO fMP4 init segment (mp4a track, track_id 2) for take playback. Errors
/// when the stream has no audio (no AAC sequence header) -- the player then degrades to
/// video-only instead of failing the preview.
#[tauri::command]
pub async fn get_fmp4_audio_init_segment(
    state: State<'_, AppState>,
) -> Result<Fmp4InitResult, String> {
    let (raw, codec) = audio_init_segment_parts(&state)?;
    use base64::Engine;
    Ok(Fmp4InitResult {
        data: base64::engine::general_purpose::STANDARD.encode(&raw),
        codec,
    })
}

/// Get an AUDIO-ONLY fMP4 media segment for a GOP (by GLOBAL seq). Empty string when
/// the GOP is unresolvable or carries no audio frames (skip, not an error).
/// `base_ms`: optional VIRTUAL-timeline override (see get_fmp4_media_segment) — the
/// audio base keeps the GOP's real audio-vs-video offset on top of it, so the AV sync
/// inside each GOP is preserved on the assembled timeline.
#[tauri::command]
pub async fn get_fmp4_audio_segment(
    gop_index: usize,
    base_ms: Option<u64>,
    slot_ms: Option<u64>,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let raw = serve_audio_fragment(&state, gop_index as u64, base_ms, slot_ms)?;
    use base64::Engine;
    Ok(if raw.is_empty() {
        String::new()
    } else {
        base64::engine::general_purpose::STANDARD.encode(&raw)
    })
}

/// Serve an audio fMP4 fragment for `seq`: on cache hit, patch `tfdt` on a copy; on miss,
/// mux once at the canonical base (first audio frame timestamp), cache, and patch to the
/// requested base. Any patch failure falls back to a direct re-mux.
pub(crate) fn serve_audio_fragment(
    state: &AppState,
    seq: u64,
    base_ms: Option<u64>,
    slot_ms: Option<u64>,
) -> Result<Vec<u8>, String> {
    use crate::cache::{self, FragKind, FragMeta};
    let project_id = current_project_id(state);
    // Hit path — lock briefly for get only (never across resolve/mux: no spool-lock nesting).
    let hit = state
        .fmp4_cache
        .lock()
        .ok()
        .and_then(|mut c| c.get(project_id, seq, FragKind::Audio));
    if let Some((bytes, meta)) = hit {
        let slot_ok = meta.slot_ms != 0
            && slot_ms
                .filter(|&ms| ms > 0)
                .is_none_or(|ms| meta.slot_ms == ms);
        // Cross-config guard (audio only): the bdt recompute uses meta.sample_rate from mux time.
        // If the audio config in force NOW differs from the fragment's recorded one (a disk hit
        // from an older run), bypass the cache and re-mux with the live header — degrading to
        // exactly today's behavior instead of introducing a new drift flavor. Empty recorded
        // hash (RAM-only fill) skips the check — same run, same config in practice.
        let cfg_ok = slot_ok
            && (meta.cfg_hash.is_empty() || {
                match headers_for_seq(state, seq).1 {
                    Some(c) => cache::cfg_hash(&c) == meta.cfg_hash,
                    // No header resolvable AT ALL (spool swept) → serve the cache: the cached
                    // bytes are self-consistent with their meta, and the miss path would only
                    // hard-error on the same missing header. Strictly better than bypassing.
                    None => true,
                }
            });
        if cfg_ok {
            match base_ms {
                None => return Ok(bytes.to_vec()), // canonical — bit-identical to a direct mux
                Some(_) => {
                    let mut copy = bytes.to_vec();
                    match cache::patch_tfdt(&mut copy, cache::audio_bdt(base_ms, &meta)) {
                        Ok(()) => return Ok(copy),
                        Err(e) => tracing::warn!(
                            "fmp4 cache: audio tfdt patch failed ({:?}) at seq {} — re-muxing",
                            e,
                            seq
                        ), // fall through to the miss path
                    }
                }
            }
        } else {
            // debug, not warn: this fires per fragment (~1/s + seek bursts) for mismatched-
            // config footage — correct behavior, not an anomaly worth log spam.
            tracing::debug!(
                "fmp4 cache: audio config changed since seq {} was cached — bypassing",
                seq
            );
        }
    }
    let Some(gop) = resolve_playback_gop(state, seq) else {
        return Ok(Vec::new());
    };
    let hdr = headers_for_seq(state, seq)
        .1
        .or_else(|| sequence_headers_from_spools(state).1) // fallback for restored footage
        .ok_or_else(|| "No AAC sequence header".to_string())?;
    let cfg = crate::stitcher::fmp4::parse_aac_config(&hdr)?;
    // Canonical AUDIO anchor: the FIRST raw AAC frame's own timestamp, NOT the GOP's video
    // pts — audio and video pts differ by tens of ms, and using the video pts put a timing
    // seam at every GOP boundary (~1s cadence — the live "tiny pops/clipping" report). The
    // plan override re-applies that skew on top (audio_bdt), so in-GOP AV sync survives.
    let first_audio_ms = gop
        .frames
        .iter()
        .find(|f| !f.is_video && f.data.len() > 2 && f.data[1] == 0x01)
        .map(|f| f.timestamp_ms as u64)
        .unwrap_or_else(|| gop.pts.as_millis() as u64);
    // cfg_hash records the header ACTUALLY USED for this mux (the serve-time resolution) — the
    // meta (sample_rate) and the bytes must describe the same config, and the hit-side guard
    // compares against this. (Video differs: its header isn't used in the mux, so its hash is
    // provenance-informational for init pairing.)
    let gop_ms = slot_ms.filter(|&ms| ms > 0).unwrap_or_else(|| {
        crate::stitcher::clock::real_length_ms(&crate::stitcher::GopTimes::of(&gop))
    });
    let pts_ms = gop.pts.as_millis() as u64;
    let meta = FragMeta {
        kind: FragKind::Audio,
        pts_ms,
        first_audio_ms,
        sample_rate: cfg.sample_rate,
        cfg_hash: cache::cfg_hash(&hdr),
        slot_ms: gop_ms,
    };
    let audio_slot_ticks =
        crate::stitcher::fmp4::audio_slot_ticks(gop_ms, pts_ms, first_audio_ms, cfg.sample_rate);
    let canonical = crate::stitcher::fmp4::create_audio_media_segment(
        &gop.frames,
        (seq + 1) as u32,
        cache::audio_bdt(None, &meta),
        cfg.sample_rate,
        Some(audio_slot_ticks),
    )?;
    if canonical.is_empty() {
        return Ok(Vec::new()); // no audio frames — skip, don't cache
    }
    let bytes = bytes::Bytes::from(canonical);
    let persist = base_ms.is_some() && seq_spool_covered(state, seq);
    let janitor_due = state
        .fmp4_cache
        .lock()
        .map(|mut c| {
            c.put(
                project_id,
                seq,
                FragKind::Audio,
                bytes.clone(),
                meta.clone(),
                persist,
            )
        })
        .unwrap_or(false);
    maybe_run_cache_janitor(state, janitor_due, project_id);
    if persist {
        if let Ok(init) = crate::stitcher::fmp4::create_audio_init_segment(&hdr) {
            if let Ok(mut c) = state.fmp4_cache.lock() {
                c.ensure_init(project_id, FragKind::Audio, &meta.cfg_hash, &init);
            }
        }
    }
    match base_ms {
        None => Ok(bytes.to_vec()),
        Some(_) => {
            let mut copy = bytes.to_vec();
            match cache::patch_tfdt(&mut copy, cache::audio_bdt(base_ms, &meta)) {
                Ok(()) => Ok(copy),
                Err(e) => {
                    tracing::warn!(
                        "fmp4 cache: fresh audio patch failed ({:?}) at seq {} — direct mux",
                        e,
                        seq
                    );
                    crate::stitcher::fmp4::create_audio_media_segment(
                        &gop.frames,
                        (seq + 1) as u32,
                        cache::audio_bdt(base_ms, &meta),
                        cfg.sample_rate,
                        Some(audio_slot_ticks),
                    )
                }
            }
        }
    }
}

/// Get an fMP4 media segment (moof + mdat) for a specific GOP by index.
/// `gop_index` is the zero-based position in the current buffer.
/// `base_ms`: optional virtual-timeline override for the segment's base decode time
/// (used by assembled-cut preview to play shipping takes continuously); `None` uses real pts.
#[tauri::command]
pub async fn get_fmp4_media_segment(
    gop_index: usize,
    base_ms: Option<u64>,
    slot_ms: Option<u64>,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let raw = serve_video_fragment(&state, gop_index as u64, base_ms, slot_ms)?;
    // Return base64 instead of raw bytes — ~4x smaller IPC payload
    use base64::Engine;
    if raw.is_empty() {
        Ok(String::new())
    } else {
        Ok(base64::engine::general_purpose::STANDARD.encode(&raw))
    }
}

/// Serve a VIDEO fMP4 fragment (moof + mdat) for `seq`: cache hit → patch the tfdt on a copy;
/// miss → mux ONCE at the canonical base (the GOP's real pts — exactly the old `base_ms = None`
/// output), cache, patch to the requested base. Patch surprises fall back to a direct re-mux.
/// (Phase-0 cache; the P1 custom-protocol handler will reuse this same helper.)
pub(crate) fn serve_video_fragment(
    state: &AppState,
    seq: u64,
    base_ms: Option<u64>,
    slot_ms: Option<u64>,
) -> Result<Vec<u8>, String> {
    use crate::cache::{self, FragKind, FragMeta};
    let project_id = current_project_id(state);
    // Hit path — lock briefly for get only (never across resolve/mux: no spool-lock nesting).
    // No cfg validation on video hits: the fragment carries raw NALUs (the codec config is not
    // baked in), so a cached fragment equals a re-mux byte-for-byte regardless of config drift.
    let hit = state
        .fmp4_cache
        .lock()
        .ok()
        .and_then(|mut c| c.get(project_id, seq, FragKind::Video));
    if let Some((bytes, meta)) = hit {
        let slot_ok = meta.slot_ms != 0
            && slot_ms
                .filter(|&ms| ms > 0)
                .is_none_or(|ms| meta.slot_ms == ms);
        if slot_ok {
            match base_ms {
                None => return Ok(bytes.to_vec()), // canonical — bit-identical to a direct mux
                Some(_) => {
                    let mut copy = bytes.to_vec();
                    match cache::patch_tfdt(&mut copy, cache::video_bdt(base_ms, meta.pts_ms)) {
                        Ok(()) => return Ok(copy),
                        Err(e) => tracing::warn!(
                            "fmp4 cache: video tfdt patch failed ({:?}) at seq {} — re-muxing",
                            e,
                            seq
                        ), // fall through to the miss path
                    }
                }
            }
        }
    }

    let mux_start = std::time::Instant::now();

    // `seq` is an absolute monotonic sequence number assigned at push time, not a buffer index.
    // Resolves from the ring window first, then falls back to disk spools; unresolvable seqs
    // return empty so the frontend can skip or retry.
    let total = state.stats.gops_completed.load(Ordering::SeqCst);
    let Some(gop) = resolve_playback_gop(state, seq) else {
        // Log resolution failures with ring bounds and spool coverage so missing GOPs are diagnosable.
        let kept_len = state.buffer.len();
        let ring_bounds = state.buffer.seq_bounds();
        let active = state
            .spool
            .lock()
            .ok()
            .and_then(|sp| sp.as_ref().map(|s| (s.first_seq(), s.last_seq())));
        let archived: Vec<(Option<u64>, Option<u64>)> = state
            .archived_spools
            .lock()
            .map(|a| a.iter().map(|s| (s.first_seq(), s.last_seq())).collect())
            .unwrap_or_default();
        let retention = retention_resolution_diagnostic(&state.data_dir, seq, seq);
        tracing::warn!(
            target: "retakeforge::video",
            "playback seq {} UNRESOLVABLE; ring bounds={:?} kept={} total={}; active spool={:?}; archived spools={:?}; retention={}",
            seq, ring_bounds, kept_len, total, active, archived, retention
        );
        return Ok(Vec::new());
    };

    // fMP4 moof sequence number is 1-based; absolute seq keeps it monotonic across the window.
    let sequence_number = (seq + 1) as u32;
    let pts_ms = gop.pts.as_millis() as u64;

    // Mux ONCE at the canonical base (the GOP's real pts, 90kHz).
    let gop_ms = slot_ms.filter(|&ms| ms > 0).unwrap_or_else(|| {
        crate::stitcher::clock::real_length_ms(&crate::stitcher::GopTimes::of(&gop))
    });
    let canonical = crate::stitcher::fmp4::create_media_segment_lasting(
        &gop.frames,
        sequence_number,
        cache::video_bdt(None, pts_ms),
        gop_ms,
    )?;

    // Record mux timing (miss path only — hits never mux)
    let mux_us = mux_start.elapsed().as_micros() as u64;
    state.stats.last_mux_us.store(mux_us, Ordering::SeqCst);
    if mux_us > 50_000 {
        tracing::warn!(
            "Slow fMP4 mux: {}us for GOP {} ({}b)",
            mux_us,
            seq,
            canonical.len()
        );
    } else if mux_us > 10_000 {
        tracing::debug!(
            "fMP4 mux: {}us for GOP {} ({}b)",
            mux_us,
            seq,
            canonical.len()
        );
    }

    if canonical.is_empty() {
        return Ok(Vec::new()); // sequence-headers-only / audio-only GOP — skip, don't cache
    }
    let bytes = bytes::Bytes::from(canonical);
    // Disk-persist only on a PLAYBACK fetch (base_ms present — the live monitor's base-less
    // ~1/s fill stays RAM-only, keeping recording-time disk writes = spool only) of a
    // SPOOL-COVERED seq (un-covered seqs can be reused after a relaunch — poisoning gate).
    let persist = base_ms.is_some() && seq_spool_covered(state, seq);
    // cfg_hash from the GOP's PROVENANCE (spool sidecar for spool footage, live latch for ring):
    // it pairs the fragment with the init segment for ITS config across runs.
    let avc_hdr = if persist {
        headers_for_seq(state, seq).0
    } else {
        None
    };
    let cfg = avc_hdr.as_deref().map(cache::cfg_hash).unwrap_or_default();
    let janitor_due = state
        .fmp4_cache
        .lock()
        .map(|mut c| {
            c.put(
                project_id,
                seq,
                FragKind::Video,
                bytes.clone(),
                FragMeta {
                    kind: FragKind::Video,
                    pts_ms,
                    first_audio_ms: 0,
                    sample_rate: 0,
                    cfg_hash: cfg.clone(),
                    slot_ms: gop_ms,
                },
                persist,
            )
        })
        .unwrap_or(false);
    maybe_run_cache_janitor(state, janitor_due, project_id);
    if !cfg.is_empty() {
        if let Some(hdr) = &avc_hdr {
            if let Ok(init) = crate::stitcher::fmp4::create_init_segment(hdr) {
                if let Ok(mut c) = state.fmp4_cache.lock() {
                    c.ensure_init(project_id, FragKind::Video, &cfg, &init);
                }
            }
        }
    }
    match base_ms {
        None => Ok(bytes.to_vec()),
        Some(_) => {
            let mut copy = bytes.to_vec();
            match cache::patch_tfdt(&mut copy, cache::video_bdt(base_ms, pts_ms)) {
                Ok(()) => Ok(copy),
                Err(e) => {
                    // Never serve suspect bytes: direct re-mux at the requested base.
                    tracing::warn!(
                        "fmp4 cache: fresh video patch failed ({:?}) at seq {} — direct mux",
                        e,
                        seq
                    );
                    crate::stitcher::fmp4::create_media_segment_lasting(
                        &gop.frames,
                        sequence_number,
                        cache::video_bdt(base_ms, pts_ms),
                        gop_ms,
                    )
                }
            }
        }
    }
}

/// Debug: dump fMP4 init + first media segment to temp files for inspection.
/// Returns paths to the files. Use ffprobe or mp4box to analyze.
#[cfg(debug_assertions)]
#[tauri::command]
pub async fn debug_dump_fmp4(state: State<'_, AppState>) -> Result<String, String> {
    let buffer = &state.buffer;
    let avc_header = buffer
        .get_avc_sequence_header()
        .ok_or_else(|| "No AVC sequence header".to_string())?;

    let gops = buffer.get_kept_gops();
    if gops.is_empty() {
        return Err("No GOPs in buffer".into());
    }

    let temp_dir = crate::media_backend::export_scratch_dir("retake-fmp4-debug-", None)
        .map_err(|e| e.to_string())?
        .keep();

    // Write init segment
    let init_data = crate::stitcher::fmp4::create_init_segment(&avc_header)?;
    let init_path = temp_dir.join("init.mp4");
    std::fs::write(&init_path, &init_data).map_err(|e| e.to_string())?;

    // Log frame byte headers for debugging
    let gop = &gops[0];
    for (i, f) in gop.frames.iter().take(3).enumerate() {
        let preview: Vec<u8> = f.data.iter().take(10).cloned().collect();
        tracing::info!(
            "fMP4 dump GOP[0] frame[{}]: is_video={} len={} bytes={:02x?}",
            i,
            f.is_video,
            f.data.len(),
            preview
        );
    }

    // Write first media segment
    let seg_data = crate::stitcher::fmp4::create_media_segment(
        &gop.frames,
        1,
        gop.pts.as_millis() as u64 * 90,
    )?;
    let seg_path = temp_dir.join("seg1.mp4");
    std::fs::write(&seg_path, &seg_data).map_err(|e| e.to_string())?;

    // Write combined (init + segment) for easier analysis
    let mut combined = init_data.clone();
    combined.extend_from_slice(&seg_data);
    let combined_path = temp_dir.join("combined.mp4");
    std::fs::write(&combined_path, &combined).map_err(|e| e.to_string())?;

    // Also dump frame header diagnostics
    let frame_info: Vec<String> = gop
        .frames
        .iter()
        .take(5)
        .map(|f| {
            let preview: Vec<u8> = f.data.iter().take(8).cloned().collect();
            format!(
                "is_video={} len={} bytes={:02x?}",
                f.is_video,
                f.data.len(),
                preview
            )
        })
        .collect();

    let msg = format!(
        "Dumped to {}:\n  init.mp4 ({} bytes)\n  seg1.mp4 ({} bytes)\n  combined.mp4 ({} bytes)\n  First 5 frames: {:?}\n\nAnalyze: ffprobe -v trace combined.mp4",
        temp_dir.display(), init_data.len(), seg_data.len(), combined.len(), frame_info
    );
    tracing::info!("fMP4 debug dump: {}", msg);
    Ok(msg)
}

/// Get a preview of what the export will produce
#[tauri::command]
pub async fn get_export_preview(
    state: State<'_, AppState>,
) -> Result<Vec<crate::segment::ExportSegmentInfo>, String> {
    let session = state.session.read().map_err(|e| e.to_string())?;
    let buffer = &state.buffer;
    let summaries = buffer.get_gop_summaries();

    let mut preview = Vec::new();
    for segment in &session.segments {
        let active_take = segment
            .takes
            .iter()
            .find(|t| t.state == crate::segment::TakeState::Active);

        let (duration_ms, gop_count, is_complete) = if let Some(take) = active_take {
            // Count GOPs that fall within this take's range
            let start = take.start_pts_ms.unwrap_or(0);
            let end = take.end_pts_ms.unwrap_or(u64::MAX);
            let matching: Vec<_> = summaries
                .iter()
                .filter(|g| g.pts_ms >= start && g.pts_ms <= end)
                .collect();
            let dur: u64 = matching.iter().map(|g| g.duration_ms).sum();
            let complete = take.start_pts_ms.is_some();
            (dur, matching.len(), complete)
        } else {
            (0, 0, false)
        };

        preview.push(crate::segment::ExportSegmentInfo {
            segment_id: segment.id,
            label: crate::segment::SessionMetadata::segment_display_label(segment),
            active_take_id: active_take.map(|t| t.id),
            duration_ms,
            gop_count,
            is_complete,
        });
    }

    Ok(preview)
}

// Camera mirror (backend live-monitor input on Linux)
//
// Monitor-only: never touches ingest, the ring buffer, or any take. The handle lock is held
// only for start/stop/status/frame-snapshot, never across the capture read loop in mirror.rs.
// Errors map to named states (missing device vs missing ffmpeg) for clear UI reporting.

/// Take the mirror slot out, dropping the old handle (kills its process group).
fn mirror_take(state: &AppState) -> Option<crate::mirror::MirrorHandle> {
    state.mirror.lock().ok().and_then(|mut slot| slot.take())
}

#[tauri::command]
pub async fn mirror_status(
    state: State<'_, AppState>,
) -> Result<crate::mirror::MirrorStatus, String> {
    let handle = state.mirror.lock().map_err(|e| e.to_string())?;
    Ok(match handle.as_ref() {
        Some(h) => h.status(),
        None => crate::mirror::idle_status(None),
    })
}

#[tauri::command]
pub async fn mirror_start(
    state: State<'_, AppState>,
) -> Result<crate::mirror::MirrorStatus, String> {
    // Idempotent: an alive handle is returned as-is; a dead one (ffmpeg exited) is replaced.
    if let Some(h) = state.mirror.lock().map_err(|e| e.to_string())?.as_ref() {
        let s = h.status();
        if s.running {
            return Ok(s);
        }
    }
    let _old = mirror_take(&state);
    // Spawn is blocking-ish (sysfs scan + exec) but fast; off the async worker regardless.
    let started = tauri::async_runtime::spawn_blocking(|| crate::mirror::MirrorHandle::start())
        .await
        .map_err(|e| format!("mirror start task failed: {e}"))?;
    match started {
        Ok(h) => {
            let s = h.status();
            *state.mirror.lock().map_err(|e| e.to_string())? = Some(h);
            Ok(s)
        }
        Err(e) => {
            tracing::warn!(target: "retakeforge::mirror", "mirror start failed: {e}");
            Err(e)
        }
    }
}

#[tauri::command]
pub async fn mirror_stop(state: State<'_, AppState>) -> Result<(), String> {
    let old = mirror_take(&state);
    if old.is_some() {
        tracing::info!(target: "retakeforge::mirror", "mirror stopped by request");
    }
    Ok(())
}

/// Latest mirror frame (invoke fallback — the `media-transport` axis defaults to `invoke`).
/// Returns the frame's seq WITH the bytes: the frontend's stall watch keys on seq advancing,
/// so a bare payload would read as a permanent stall. Empty jpeg = no frame yet (skip).
#[derive(serde::Serialize)]
pub struct MirrorFrameB64 {
    pub seq: u64,
    pub jpeg: String,
}

#[tauri::command]
pub async fn get_mirror_frame(state: State<'_, AppState>) -> Result<MirrorFrameB64, String> {
    let snapshot = {
        let handle = state.mirror.lock().map_err(|e| e.to_string())?;
        handle.as_ref().and_then(|h| h.latest_frame())
    };
    match snapshot {
        Some(frame) => {
            use base64::Engine;
            Ok(MirrorFrameB64 {
                seq: frame.seq,
                jpeg: base64::engine::general_purpose::STANDARD.encode(&frame.jpeg),
            })
        }
        None => Ok(MirrorFrameB64 {
            seq: 0,
            jpeg: String::new(),
        }),
    }
}

/// Serve the latest mirror frame over the rfcache protocol (protocol.rs /mirror/frame).
/// Ok(None) = not running or no frame yet → 404 (the frontend keeps polling).
pub(crate) fn mirror_frame_jpeg_blocking(
    state: &AppState,
) -> Result<Option<(u64, Vec<u8>)>, String> {
    let snapshot = {
        let handle = state.mirror.lock().map_err(|e| e.to_string())?;
        handle.as_ref().and_then(|h| h.latest_frame())
    };
    Ok(snapshot.map(|f| (f.seq, f.jpeg)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stitcher::GroupReader as _;
    use crate::video::{Gop, MediaFrame};
    use std::time::Duration;

    fn gop(seq: u64) -> Gop {
        Gop {
            frames: vec![MediaFrame {
                data: vec![seq as u8; 16],
                timestamp_ms: 0,
                is_video: true,
            }],
            pts: Duration::from_millis(seq * 1000),
            dts: Duration::from_millis(seq * 1000),
            duration: Duration::from_millis(1000),
            video_codec: Default::default(),
            audio_codec: Default::default(),
            arrival_time_us: 0,
        }
    }

    #[test]
    fn missing_thumbnail_ffmpeg_cleans_request_scratch_and_returns_error() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("absent-ffmpeg");
        let backend = if cfg!(feature = "media-craft") {
            MediaBackend::Artcraft
        } else {
            MediaBackend::FfmpegCli
        };
        let error = media_backend::keyframe_thumbnail(backend, &[], &[], || {
            generate_cli_thumbnail(&[], &[], missing.as_os_str(), dir.path())
        })
        .unwrap_err();
        assert!(error.is::<ThumbnailFfmpegNotFound>());
        assert!(legacy_thumbnail_result(42, Err(error))
            .unwrap_err()
            .starts_with("FFmpeg not available:"));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert_eq!(
            legacy_thumbnail_result(42, Err(anyhow::anyhow!("Bad frame"))).unwrap(),
            None
        );
    }

    #[test]
    fn pts_thumbnail_entry_never_hits_sequence_namespace() {
        let dir = std::env::temp_dir().join(format!("rf-thumb-namespace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        let key = (MediaBackend::FfmpegCli, u64::MAX - 17);
        seq_thumbnail_cache().write().unwrap().remove(&key);
        app.thumbnail_cache
            .write()
            .unwrap()
            .insert(key, "pts-entry".to_string());

        assert_eq!(
            app.thumbnail_cache
                .read()
                .unwrap()
                .get(&key)
                .map(String::as_str),
            Some("pts-entry")
        );
        assert!(seq_thumbnail_cache().read().unwrap().get(&key).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// End-to-end spool restart test: when a previous run leaves a spool on disk, a fresh
    /// AppState must continue the global seq from its high-water mark and resolve restored seqs.
    #[test]
    fn playback_resolves_from_archived_previous_run_spool() {
        let dir = std::env::temp_dir().join(format!("rf-archived-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let spool_dir = dir.join("spool");
        std::fs::create_dir_all(&spool_dir).unwrap();
        {
            let mut sp =
                crate::spool::GopSpool::create(&spool_dir.join("session-100.gopspool")).unwrap();
            for seq in 5..8u64 {
                sp.append(seq, &gop(seq)).unwrap();
            }
        } // previous run ends

        let app = crate::AppState::new(dir.clone());
        // (a) the global seq resumes ABOVE the archived high-water mark — no collisions.
        assert_eq!(app.stats.gops_completed.load(Ordering::SeqCst), 8);
        // (b) a restored take's seq resolves to its actual footage.
        let g = resolve_playback_gop(&app, 6).expect("archived seq must resolve");
        assert_eq!(g.frames[0].data, vec![6u8; 16]);
        // Unknown seqs still come back None (the honest-error UX path).
        assert!(resolve_playback_gop(&app, 99).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolution_diagnostic_distinguishes_retention_sweep_from_no_record() {
        let dir =
            std::env::temp_dir().join(format!("rf-retention-diagnostic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let spool_dir = dir.join("spool");
        std::fs::create_dir_all(&spool_dir).unwrap();
        let path = spool_dir.join("session-100.gopspool");
        let epoch = crate::buffer::CodecEpoch::from_headers(0, Some(&[1]), Some(&[2]));
        let mut spool = crate::spool::GopSpool::create(&path).unwrap();
        spool.append_evidenced(42, 0, &gop(42), &epoch).unwrap();
        spool.flush_codec_sidecar().unwrap();
        drop(spool);
        crate::spool::GopSpool::sweep_keep_newest_pinned(&dir, 0, &[]);

        assert_eq!(
            retention_resolution_diagnostic(&dir, 42, 42),
            "swept by retention (session-100.gopspool)"
        );
        assert_eq!(retention_resolution_diagnostic(&dir, 99, 99), "no record");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn playback_ring_lookup_never_aliases_across_rewind_holes() {
        let dir = std::env::temp_dir().join(format!("rf-ring-hole-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        app.buffer.reseed_next(10);
        for seq in 10..15u64 {
            assert_eq!(app.buffer.push_next(gop(seq)).seq, seq);
        }
        app.stats.gops_completed.store(15, Ordering::SeqCst);
        app.buffer.rewind_to_index(3);
        assert_eq!(app.buffer.push_next(gop(15)).seq, 15);
        assert_eq!(app.buffer.push_next(gop(16)).seq, 16);
        app.stats.gops_completed.store(17, Ordering::SeqCst);

        assert_eq!(
            resolve_playback_gop(&app, 12).unwrap().frames[0].data,
            vec![12u8; 16]
        );
        assert!(resolve_playback_gop(&app, 13).is_none());
        assert!(resolve_playback_gop(&app, 14).is_none());
        assert_eq!(
            resolve_playback_gop(&app, 15).unwrap().frames[0].data,
            vec![15u8; 16]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── selected-media codec evidence: residency changes vs proven absent ownership ────────────
    //
    // Playback resolution and codec evidence are two passes over a LIVE ring. These exercise the
    // production resolver and the production evidence path against a real `AppState`, so the
    // window between them is the real one.

    /// Regression: a ring row evicted between resolution and evidence must be reported as a
    /// transient read failure, not as proof that its configuration was never recorded. The media
    /// is almost certainly durable in the spool by then, and the next attempt resolves it there.
    #[test]
    fn a_ring_row_evicted_after_resolution_is_transient_not_unknown() {
        use crate::buffer::GopBuffer;
        use crate::playback_plan::{self as plan, HeaderState, TrackHeaderEvidence};

        let dir = std::env::temp_dir().join(format!("rf-evict-toctou-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());

        let pushed = app.buffer.push_next(gop(1));
        let seq = pushed.seq;
        let (_, source, owner) =
            resolve_playback_gop_with_owner(&app, seq).expect("the row was just pushed");
        assert_eq!(source, GopSource::Ring);
        let rows = match owner {
            ResolvedOwner::Ring(row) => vec![row],
            ResolvedOwner::Spool(_) => panic!("a resident row must resolve from the ring"),
        };

        // While resident, the row's own epoch answers, and nothing is unknown or unreadable.
        let before = selection_evidence(&app, source, &[(seq, seq)], Some(&owner), &rows);
        assert!(!before.unreadable, "resident row reported unreadable");
        assert!(!before.unassigned_records && !before.definition_missing);
        assert_eq!(before.assigned_epochs, vec![rows[0].epoch_id]);
        assert!(matches!(before.video, TrackHeaderEvidence::Agreed(_)));

        // Push past the ring's retention window so the resolved row is evicted. Generation is
        // untouched: this is ordinary eviction, not a clear-and-reseed.
        for _ in 0..200 {
            app.buffer.push_next(gop(2));
        }
        assert!(
            app.buffer.get_gop_by_seq(seq).is_none(),
            "the fixture did not actually evict the row"
        );

        let after = selection_evidence(&app, source, &[(seq, seq)], Some(&owner), &rows);
        assert!(
            after.unreadable,
            "changed residency must read as unreadable"
        );
        assert!(
            !after.unassigned_records && !after.definition_missing,
            "eviction must never be reported as absent ownership"
        );
        assert_eq!(after.video, TrackHeaderEvidence::Unreadable);
        assert_ne!(after.video, TrackHeaderEvidence::Unknown);
        // And it reaches the frontend as the RETRYABLE verdict, not the settled one.
        assert_eq!(
            plan::track_verdict(plan::combine_track_evidence(&[after.video.clone()])),
            Err(HeaderState::Unreadable)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A row whose stored clear-buffer generation no longer matches is a different medium under
    /// the same sequence number. Its evidence is refused, never adopted.
    #[test]
    fn a_reseeded_ring_row_is_refused_rather_than_adopted() {
        use crate::buffer::GopBuffer;
        use crate::playback_plan::TrackHeaderEvidence;

        let dir = std::env::temp_dir().join(format!("rf-reseed-fence-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        let pushed = app.buffer.push_next(gop(3));
        let seq = pushed.seq;
        let (_, source, owner) = resolve_playback_gop_with_owner(&app, seq).unwrap();
        let ResolvedOwner::Ring(row) = owner else {
            panic!("a resident row must resolve from the ring");
        };

        let stale = [RingRowIdentity {
            generation: row.generation.wrapping_add(1),
            ..row
        }];
        let evidence = selection_evidence(&app, source, &[(seq, seq)], Some(&owner), &stale);
        assert!(evidence.unreadable);
        assert_eq!(evidence.video, TrackHeaderEvidence::Unreadable);
        assert!(!evidence.unassigned_records && !evidence.definition_missing);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Ring rows from two different recording sessions is a SUCCESSFUL read proving the selection
    /// does not belong to one source. That is settled, so it stays unknown and is not retried.
    #[test]
    fn ring_rows_from_two_sessions_are_settled_unknown_not_a_retry() {
        use crate::buffer::GopBuffer;
        use crate::playback_plan::TrackHeaderEvidence;

        let dir = std::env::temp_dir().join(format!("rf-mixed-source-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        let first = app.buffer.push_next(gop(4));
        let second = app.buffer.push_next(gop(5));
        let owner = ResolvedOwner::Ring(RingRowIdentity {
            seq: first.seq,
            generation: first.generation,
            epoch_id: first.epoch_id,
            source_id: first.source_id,
        });
        let other = crate::buffer::SourceId::mint().expect("test entropy");
        let rows = [
            RingRowIdentity {
                seq: first.seq,
                generation: first.generation,
                epoch_id: first.epoch_id,
                source_id: first.source_id,
            },
            RingRowIdentity {
                seq: second.seq,
                generation: second.generation,
                epoch_id: second.epoch_id,
                source_id: other,
            },
        ];
        let evidence = selection_evidence(
            &app,
            GopSource::Ring,
            &[(first.seq, second.seq)],
            Some(&owner),
            &rows,
        );
        assert!(evidence.unassigned_records);
        assert!(!evidence.unreadable);
        assert_eq!(evidence.video, TrackHeaderEvidence::Unknown);
        assert_eq!(evidence.token, "mixed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A spool that is no longer reachable, or is no longer the SAME spool, is an unavailable
    /// read. It must not be read as a different recording, and it must not claim absent ownership.
    #[test]
    fn an_unreachable_or_changed_spool_is_unreadable_never_unknown() {
        use crate::playback_plan::TrackHeaderEvidence;

        let dir = std::env::temp_dir().join(format!("rf-spool-identity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        // No spool is mounted, so the source that answered resolution is simply not there.
        let owner = ResolvedOwner::Spool(SpoolIdentity {
            source_id: None,
            first_seq: Some(10),
            last_seq: Some(20),
        });
        for source in [GopSource::ActiveSpool, GopSource::ArchivedSpool(0)] {
            let evidence = selection_evidence(&app, source, &[(10, 12)], Some(&owner), &[]);
            assert!(evidence.unreadable);
            assert!(!evidence.unassigned_records && !evidence.definition_missing);
            assert_eq!(evidence.video, TrackHeaderEvidence::Unreadable);
            assert_eq!(evidence.audio, TrackHeaderEvidence::Unreadable);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Mount an ACTIVE spool holding `seqs` under one source, with its registry flushed.
    fn mount_active_spool(
        app: &crate::AppState,
        name: &str,
        source: crate::buffer::SourceId,
        seqs: &[u64],
    ) {
        let spool_dir = app.data_dir.join("spool");
        std::fs::create_dir_all(&spool_dir).unwrap();
        let epoch = crate::buffer::CodecEpoch::from_headers(0, Some(&[1]), Some(&[2]));
        let mut spool =
            crate::spool::GopSpool::create_with_source(&spool_dir.join(name), source).unwrap();
        for &seq in seqs {
            spool
                .append_evidenced_from_source(seq, 0, &gop(seq), &epoch, source)
                .unwrap();
        }
        spool.flush_codec_sidecar().unwrap();
        *app.spool.lock().unwrap() = Some(spool);
    }

    /// Another recording has the same group numbers. Its pictures must not get into this Take.
    #[test]
    fn export_takes_footage_of_the_right_recording_only() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::AppState::new(dir.path().to_path_buf());
        let own = crate::buffer::SourceId::mint().unwrap();
        let other = crate::buffer::SourceId::mint().unwrap();
        mount_active_spool(&app, "session-1.gopspool", other, &[10, 11, 12]);
        let mut take = crate::project_commands::seed_demo_project().segments[0].takes[0].clone();
        take.buffer_range.first_gop_index = 10;
        take.buffer_range.last_gop_index = 12;
        take.media_source_id = Some(own.to_hex());
        assert!(groups_of_take(&app, &take, &take.buffer_range).is_empty());

        let strange = app.spool.lock().unwrap().take().unwrap();
        app.archived_spools.lock().unwrap().push(strange);
        mount_active_spool(&app, "session-2.gopspool", own, &[10, 11]);
        let got = groups_of_take(&app, &take, &take.buffer_range);
        // The export clock joins or continues by this, so it has to be the Take's own recording.
        assert!(got
            .values()
            .all(|(from, _)| *from == RecordedIn::Session(own)));
        assert_eq!(got.into_keys().collect::<Vec<_>>(), [10, 11]);
        take.media_source_id = Some(other.to_hex());
        assert_eq!(groups_of_take(&app, &take, &take.buffer_range).len(), 3);
    }

    /// Regression: capture keeps appending while an older take is resolved, so the active spool's
    /// `last_seq` advances between attribution and evidence. Growth past the selection is ordinary
    /// recording, not a source that went away, and the old take must stay usable.
    #[test]
    fn an_active_spool_that_grows_during_resolution_still_answers_for_the_old_take() {
        use crate::playback_plan::TrackHeaderEvidence;

        let dir = std::env::temp_dir().join(format!("rf-spool-growth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        let source = crate::buffer::SourceId::mint().expect("test entropy");
        mount_active_spool(&app, "session-300.gopspool", source, &[10, 11, 12]);

        let (_, kind, owner) =
            resolve_playback_gop_with_owner(&app, 11).expect("the spool holds seq 11");
        assert_eq!(kind, GopSource::ActiveSpool);
        assert!(matches!(owner, ResolvedOwner::Spool(_)));

        let runs = [(10u64, 12u64)];
        let before = selection_evidence(&app, kind, &runs, Some(&owner), &[]);
        assert!(!before.unreadable && !before.unassigned_records && !before.definition_missing);
        assert!(matches!(before.video, TrackHeaderEvidence::Agreed(_)));

        // A normal append lands AFTER attribution and BEFORE the evidence lookup.
        {
            let mut slot = app.spool.lock().unwrap();
            let spool = slot.as_mut().unwrap();
            let epoch = crate::buffer::CodecEpoch::from_headers(0, Some(&[1]), Some(&[2]));
            for seq in 13..=14u64 {
                spool
                    .append_evidenced_from_source(seq, 0, &gop(seq), &epoch, source)
                    .unwrap();
            }
            assert_eq!(
                spool.last_seq(),
                Some(14),
                "the fixture did not actually grow"
            );
        }

        let after = selection_evidence(&app, kind, &runs, Some(&owner), &[]);
        assert!(
            !after.unreadable,
            "a concurrent append must not read as an unreachable source"
        );
        assert!(!after.unassigned_records && !after.definition_missing);
        assert_eq!(after.video, before.video);
        assert_eq!(after.audio, before.audio);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The other side of the same rule. Growth is allowed; a different source, a spool that no
    /// longer spans the selection, and a hole inside the selection are each still caught, and the
    /// hole stays SETTLED unknown rather than becoming a transient read failure.
    #[test]
    fn a_replaced_or_shrunken_spool_is_refused_while_an_interior_gap_stays_unknown() {
        use crate::playback_plan::TrackHeaderEvidence;

        let dir = std::env::temp_dir().join(format!("rf-spool-shrink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        let source = crate::buffer::SourceId::mint().expect("test entropy");
        mount_active_spool(&app, "session-400.gopspool", source, &[10, 11, 12]);
        let runs = [(10u64, 12u64)];
        let (_, kind, owner) =
            resolve_playback_gop_with_owner(&app, 11).expect("the spool holds seq 11");

        // (a) Replacement: same sequences, a different recording.
        let other = crate::buffer::SourceId::mint().expect("test entropy");
        mount_active_spool(&app, "session-401.gopspool", other, &[10, 11, 12]);
        let replaced = selection_evidence(&app, kind, &runs, Some(&owner), &[]);
        assert!(replaced.unreadable, "a different source must be refused");
        assert!(!replaced.unassigned_records && !replaced.definition_missing);
        assert_eq!(replaced.video, TrackHeaderEvidence::Unreadable);

        // (b) Shrink that loses selected coverage: same source, same start, short of the run.
        mount_active_spool(&app, "session-402.gopspool", source, &[10, 11]);
        let shrunk = selection_evidence(&app, kind, &runs, Some(&owner), &[]);
        assert!(shrunk.unreadable, "lost selected coverage must be refused");
        assert!(!shrunk.unassigned_records && !shrunk.definition_missing);

        // (c) A hole INSIDE the selection is not an identity question: the evidence layer consults
        // every selected sequence and reports it as unassigned, which is settled, not retryable.
        mount_active_spool(&app, "session-403.gopspool", source, &[10, 12]);
        let gapped = selection_evidence(&app, kind, &runs, Some(&owner), &[]);
        assert!(
            !gapped.unreadable,
            "an interior gap must not be reported as an unreachable source"
        );
        assert!(gapped.unassigned_records);
        assert_eq!(gapped.video, TrackHeaderEvidence::Unknown);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // export_project_core and honor_trims wiring tests
    //
    // Exercises export_project_core against an AppState up to the FFmpeg remux boundary;
    // GOP clipping and trim derivation are covered further in `edl.rs` unit tests.

    fn take_with_press(
        id: crate::types::TakeId,
        dur: u64,
        first_gop: u64,
        last_gop: u64,
        press_started_ms: Option<u64>,
        press_ended_ms: Option<u64>,
    ) -> crate::types::Take {
        crate::types::Take {
            id,
            segment_id: 1,
            state: crate::types::TakeState::Active,
            duration_ms: dur,
            buffer_range: crate::types::BufferRange {
                first_gop_index: first_gop,
                last_gop_index: last_gop,
                start_timestamp_ms: 0,
                end_timestamp_ms: dur,
            },
            markers: vec![],
            notes: vec![],
            tags: vec![],
            moved_from: None,
            recorded_at: "2026-05-26T00:00:00.000Z".into(),
            modified_at: "2026-05-26T00:00:00.000Z".into(),
            press_started_ms,
            press_ended_ms,
            discarded_running: false,
            media_source_id: None,
            media_generation: None,
            take_ownership_id: None,
        }
    }

    fn one_take_project(take: crate::types::Take) -> crate::types::Project {
        crate::types::Project {
            id: 1,
            workspace_id: "w".into(),
            name: "p".into(),
            description: None,
            segments: vec![crate::types::Segment {
                id: 1,
                label: Some("Intro".into()),
                takes: vec![take],
                notes: vec![],
                tags: vec![],
                order: 0,
                created_at: "2026-05-26T00:00:00.000Z".into(),
                modified_at: "2026-05-26T00:00:00.000Z".into(),
            }],
            status: crate::types::ProjectStatus::Culled,
            export_targets: vec![],
            settings: crate::types::ScopedSettings::default(),
            created_at: "2026-05-26T00:00:00.000Z".into(),
            modified_at: "2026-05-26T00:00:00.000Z".into(),
            last_opened_at: "2026-05-26T00:00:00.000Z".into(),
            recording_segment_id: None,
            recording_take_id: None,
            recording_insert_after: None,
            pending_press_started_ms: None,
            rewound: None,
            recording_run: 0,
        }
    }

    /// Neither flag state crashes or mis-threads when NOTHING resolves (seqs referenced by the
    /// take were never pushed to the ring buffer or a spool) — both hit the SAME honest
    /// "unresolvable" error, proving `honor_trims` is accepted end-to-end in the real wrapper
    /// (compiles + the new param doesn't disturb the pre-existing unresolvable-take path).
    #[test]
    fn export_project_core_honor_trims_flag_is_accepted_in_both_states_when_unresolvable() {
        let dir =
            std::env::temp_dir().join(format!("rf-export-honor-trims-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        // Take references GOPs 500..504 — never pushed to the buffer, no spool configured, so
        // nothing resolves regardless of clipping.
        let take = take_with_press(1, 5000, 500, 504, Some(1400), Some(3400));
        *app.project.write().unwrap() = one_take_project(take);

        for honor_trims in [None, Some(false), Some(true)] {
            let job = ProjectExport::capture(&app, "out.mp4".into(), honor_trims).unwrap();
            let res = export_project_core(job, &app).unwrap();
            assert!(
                !res.success,
                "honor_trims={honor_trims:?} should hit the unresolvable path"
            );
            assert_eq!(res.gops_exported, 0);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn export_refuses_snapshot_during_project_switch() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::AppState::new(dir.path().to_path_buf());
        let lock = app.project_lifecycle.lock_exclusive().await;
        let _transition = lock.begin_transition().unwrap();
        assert!(ProjectExport::capture(&app, "a.mp4".into(), None).is_err());
    }

    #[test]
    fn queued_export_uses_original_project_after_switch() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::AppState::new(dir.path().to_path_buf());
        let a = app.buffer.push_next(gop(11)).seq;
        let b = app.buffer.push_next(gop(22)).seq;
        *app.project.write().unwrap() =
            one_take_project(take_with_press(1, 1000, a, a, None, None));
        let queued = ProjectExport::capture(&app, "a.mp4".into(), None).unwrap();

        // Simulate opening B before the worker gets a slot. Both takes are resolvable
        // and have identical segment/take IDs but refer to different footage.
        let mut other = one_take_project(take_with_press(1, 1000, b, b, None, None));
        other.id = 2;
        *app.project.write().unwrap() = other;
        let result = export_project_core_with(queued, &app, |gops, _, _, _, _, path, _| {
            assert_eq!(path, std::path::Path::new("a.mp4"));
            assert_eq!(gops.count(), 1);
            assert_eq!(gops.read(0).unwrap().frames[0].data, vec![11; 16]);
            Ok(crate::stitcher::remux::ExportedFile {
                path: path.into(),
                warning: None,
            })
        })
        .unwrap();
        assert!(result.success);
    }

    /// OBS came back with another size: every group keeps the header it was encoded with, in
    /// memory and from the disk.
    #[test]
    fn a_group_is_served_with_the_header_of_its_own_stream() {
        let header = |level: u8| vec![0x17, 0, 0, 0, 0, 1, 0x64, 0, level, 0xFF, 0xE0, 0, 0];
        let dir = tempfile::tempdir().unwrap();
        let app = crate::AppState::new(dir.path().to_path_buf());
        app.buffer.set_avc_sequence_header(header(31));
        app.buffer
            .set_aac_sequence_header(vec![0xAF, 0, 0x11, 0x90]);
        let small = app.buffer.push_next(gop(1)).seq;
        app.buffer.set_avc_sequence_header(header(40));
        app.buffer
            .set_aac_sequence_header(vec![0xAF, 0, 0x12, 0x10]);
        let large = app.buffer.push_next(gop(2)).seq;

        let codec = |seq| init_segment_parts(&app, Some(seq)).unwrap().1;
        assert_eq!(codec(small), "avc1.64001F");
        assert_eq!(codec(large), "avc1.640028");
        assert_eq!(
            headers_for_seq(&app, large).1,
            Some(vec![0xAF, 0, 0x12, 0x10])
        );
        assert!(init_segment_parts(&app, Some(large + 1)).is_err());

        let mut spool =
            crate::spool::GopSpool::create(&dir.path().join("session-100.gopspool")).unwrap();
        for (seq, id, level) in [(500, 0, 31), (501, 1, 40)] {
            let epoch = crate::buffer::CodecEpoch::from_headers(id, Some(&header(level)), None);
            spool.append_evidenced(seq, id, &gop(3), &epoch).unwrap();
        }
        spool.flush_codec_sidecar().unwrap();
        *app.spool.lock().unwrap() = Some(spool);
        assert_eq!(codec(500), "avc1.64001F");
        assert_eq!(codec(501), "avc1.640028");
    }

    /// After a restart, the ring has no stream-scoped sequence headers, so export must load
    /// them from the previous run's spool sidecar to avoid writing an undecodable headerless FLV.
    #[test]
    fn export_headers_fall_back_to_archived_spool_sidecar_after_restart() {
        let dir = std::env::temp_dir().join(format!("rf-export-headers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let spool_dir = dir.join("spool");
        std::fs::create_dir_all(&spool_dir).unwrap();
        {
            let epoch = crate::buffer::CodecEpoch::from_headers(0, Some(&[1, 2, 3]), Some(&[4, 5]));
            let mut sp =
                crate::spool::GopSpool::create(&spool_dir.join("session-100.gopspool")).unwrap();
            sp.append_evidenced(7, 0, &gop(7), &epoch).unwrap();
            sp.flush_codec_sidecar().unwrap();
        } // previous run ends

        let app = crate::AppState::new(dir.clone());
        assert!(
            app.buffer.get_avc_sequence_header().is_none(),
            "fresh ring has no headers"
        );

        let (avc, aac) = export_sequence_headers(&app);
        assert_eq!(avc.as_deref(), Some(&[1u8, 2, 3][..]));
        assert_eq!(aac.as_deref(), Some(&[4u8, 5][..]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_export_resolves_archived_headers_without_holding_spool_during_render() {
        let (done, outcome) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let dir = tempfile::tempdir().unwrap();
            let spool_dir = dir.path().join("spool");
            std::fs::create_dir_all(&spool_dir).unwrap();
            {
                let epoch =
                    crate::buffer::CodecEpoch::from_headers(0, Some(&[1, 2, 3]), Some(&[4, 5]));
                let mut spool =
                    crate::spool::GopSpool::create(&spool_dir.join("session-100.gopspool"))
                        .unwrap();
                spool.append_evidenced(7, 0, &gop(7), &epoch).unwrap();
                spool.flush_codec_sidecar().unwrap();
            }
            let app = crate::AppState::new(dir.path().to_path_buf());
            assert!(app.buffer.get_avc_sequence_header().is_none());
            *app.project.write().unwrap() =
                one_take_project(take_with_press(1, 1000, 7, 7, None, None));
            let result = export_project_core_with(
                ProjectExport::capture(&app, "out.mp4".into(), None).unwrap(),
                &app,
                |gops, _, avc, aac, _, output, _| {
                    assert_eq!(gops.count(), 1);
                    assert_eq!(avc.as_deref(), Some(&[1, 2, 3][..]));
                    assert_eq!(aac.as_deref(), Some(&[4, 5][..]));
                    assert!(
                        app.spool.try_lock().is_ok(),
                        "render holds ingest's spool lock"
                    );
                    assert!(
                        app.archived_spools.try_lock().is_ok(),
                        "render holds archived spool lock"
                    );
                    Ok(crate::stitcher::remux::ExportedFile {
                        path: output.into(),
                        warning: None,
                    })
                },
            )
            .unwrap();
            done.send(result.success).unwrap();
        });
        assert!(outcome
            .recv_timeout(Duration::from_secs(5))
            .expect("export deadlocked in header fallback"));
        worker.join().unwrap();
    }

    /// An empty project (nothing ships) short-circuits identically before AND after this
    /// increment, with the new param defaulted.
    #[test]
    fn export_project_core_nothing_ships_short_circuits_regardless_of_flag() {
        let dir =
            std::env::temp_dir().join(format!("rf-export-nothing-ships-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        // Default empty project from AppState::new has no segments/takes.
        let job = ProjectExport::capture(&app, "out.mp4".into(), None).unwrap();
        let res = export_project_core(job, &app).unwrap();
        assert!(!res.success);
        assert_eq!(
            res.error.as_deref(),
            Some("Nothing ships: no Good takes in the project yet.")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Groups of one second at 30 fps, stored with the length an older version gave them if
    /// `stored_ms` is 966 or 967.
    fn footage(first_second: u64, seconds: u64, stored_ms: Option<u64>) -> Vec<Gop> {
        (first_second..first_second + seconds)
            .map(|second| {
                let start = second * 1000;
                let mut gop = gop(second);
                gop.frames = (0..30)
                    .map(|n| MediaFrame {
                        data: vec![if n == 0 { 0x17 } else { 0x27 }, 1, 0, 0, 0, n as u8],
                        timestamp_ms: (start + (n * 1000 + 15) / 30) as u32,
                        is_video: true,
                    })
                    .collect();
                gop.duration = Duration::from_millis(stored_ms.unwrap_or(1000));
                gop
            })
            .collect()
    }

    /// Three parts of 14, 44 and 34 seconds, as in the recording that showed the fault. Every
    /// chapter has to begin at the first picture of its part, also in a project whose stored
    /// lengths are too short, and exporting must not change that project.
    #[test]
    fn chapters_begin_at_the_first_picture_in_new_and_old_projects() {
        use crate::types::{Marker, MarkerBehavior, MarkerType};
        for (stored, one_second) in [(None, 1000), (Some(967), 967)] {
            let dir = tempfile::tempdir().unwrap();
            let spool_dir = dir.path().join("spool");
            std::fs::create_dir_all(&spool_dir).unwrap();
            let mut spool =
                crate::spool::GopSpool::create(&spool_dir.join("session-100.gopspool")).unwrap();
            let mut seq = 0;
            let mut project = one_take_project(take_with_press(1, 0, 0, 0, None, None));
            let segment = project.segments.remove(0);
            for (n, (first_second, seconds)) in [(3, 14), (40, 44), (100, 34)].iter().enumerate() {
                let seqs: Vec<u64> = footage(*first_second, *seconds, stored)
                    .iter()
                    .map(|gop| {
                        seq += 1;
                        spool.append(seq, gop).unwrap();
                        seq
                    })
                    .collect();
                let mut take = take_with_press(
                    n as u64 + 1,
                    seconds * one_second,
                    seqs[0],
                    *seqs.last().unwrap(),
                    None,
                    None,
                );
                // A chapter mark half a second into the eleventh second of the part.
                take.markers = vec![Marker {
                    id: n as u64 + 1,
                    take_id: take.id,
                    position_ms: 10 * one_second + 500,
                    marker_type: MarkerType::Star,
                    label: format!("mark {n}"),
                    behavior: Some(MarkerBehavior::PromoteToChapter),
                    color: None,
                    created_at: String::new(),
                    modified_at: String::new(),
                }];
                let mut segment = segment.clone();
                segment.id = n as u64 + 1;
                segment.order = n as u32;
                segment.label = Some(format!("part {n}"));
                segment.takes = vec![take];
                project.segments.push(segment);
            }
            drop(spool); // The recording ends. The project is opened after a restart.
            let app = crate::AppState::new(dir.path().to_path_buf());
            *app.project.write().unwrap() = project;
            let before = serde_json::to_string(&*app.project.read().unwrap()).unwrap();

            let job = ProjectExport::capture(&app, "out.mp4".into(), None).unwrap();
            let result = export_project_core_with(job, &app, |gops, _, _, _, chapters, path, _| {
                assert_eq!(gops.count(), 92);
                let starts: Vec<_> = chapters
                    .iter()
                    .map(|c| (c.title.as_str(), c.start_ms))
                    .collect();
                // Before: part 1 at 13,538 and part 2 at 56,086.
                assert_eq!(
                    starts,
                    [
                        ("part 0", 0),
                        ("mark 0", 10_500),
                        ("part 1", 14_000),
                        ("mark 1", 24_500),
                        ("part 2", 58_000),
                        ("mark 2", 68_500),
                    ]
                );
                assert_eq!(chapters[5].end_ms, 92_000);
                Ok(crate::stitcher::remux::ExportedFile {
                    path: path.into(),
                    warning: None,
                })
            })
            .unwrap();
            assert!(result.success);
            let after = serde_json::to_string(&*app.project.read().unwrap()).unwrap();
            assert_eq!(before, after);
        }
    }

    /// A marker on the end of a trim is on the first picture that is left out. It keeps its
    /// chapter, on the last picture that is exported.
    #[test]
    fn a_marker_on_the_end_of_a_trim_keeps_its_chapter() {
        use crate::types::{Marker, MarkerBehavior, MarkerType};
        let dir = tempfile::tempdir().unwrap();
        let app = crate::AppState::new(dir.path().to_path_buf());
        let seqs: Vec<u64> = footage(0, 5, None)
            .into_iter()
            .map(|gop| app.buffer.push_next(gop).seq)
            .collect();
        let mut take = take_with_press(1, 5000, seqs[0], seqs[4], Some(1000), Some(3000));
        take.markers = vec![Marker {
            id: 1,
            take_id: 1,
            position_ms: 3000,
            marker_type: MarkerType::Star,
            label: "end".into(),
            behavior: Some(MarkerBehavior::PromoteToChapter),
            color: None,
            created_at: String::new(),
            modified_at: String::new(),
        }];
        *app.project.write().unwrap() = one_take_project(take);
        let job = ProjectExport::capture(&app, "out.mp4".into(), Some(true)).unwrap();
        let result = export_project_core_with(job, &app, |gops, _, _, _, chapters, path, _| {
            assert_eq!(gops.count(), 2);
            let starts: Vec<_> = chapters
                .iter()
                .map(|c| (&c.title[..], c.start_ms))
                .collect();
            assert_eq!(starts, [("Intro", 0), ("end", 1967)]);
            assert_eq!(chapters[1].end_ms, 2000);
            Ok(crate::stitcher::remux::ExportedFile {
                path: path.into(),
                warning: None,
            })
        })
        .unwrap();
        assert!(result.success);
    }

    /// The player stands at the end of the sound, and that is a little longer than the Take.
    #[test]
    fn a_chapter_set_at_the_very_end_of_a_take_is_in_the_video() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::AppState::new(dir.path().to_path_buf());
        let seqs: Vec<u64> = footage(0, 5, None)
            .into_iter()
            .map(|gop| app.buffer.push_next(gop).seq)
            .collect();
        let take = take_with_press(1, 5000, seqs[0], seqs[4], None, None);
        *app.project.write().unwrap() = one_take_project(take);
        crate::project_commands::add_marker_impl(
            &app.project,
            1,
            1,
            5023,
            "end".into(),
            Some(crate::types::MarkerBehavior::PromoteToChapter),
        )
        .unwrap();
        let job = ProjectExport::capture(&app, "out.mp4".into(), None).unwrap();
        export_project_core_with(job, &app, |_, _, _, _, chapters, path, _| {
            let titles: Vec<_> = chapters.iter().map(|c| &c.title[..]).collect();
            assert_eq!(titles, ["Intro", "end"]);
            Ok(crate::stitcher::remux::ExportedFile {
                path: path.into(),
                warning: None,
            })
        })
        .unwrap();
    }

    /// A project with one Take of ten groups that are only on the disk, as after a restart.
    fn saved_take(dir: &std::path::Path) -> crate::types::Take {
        let spool_dir = dir.join("spool");
        std::fs::create_dir_all(&spool_dir).unwrap();
        let mut spool =
            crate::spool::GopSpool::create(&spool_dir.join("session-100.gopspool")).unwrap();
        for (seq, gop) in footage(0, 10, None).iter().enumerate() {
            spool.append(seq as u64 + 1, gop).unwrap();
        }
        take_with_press(1, 10_000, 1, 10, None, None)
    }

    /// Recording needs the lock on its file for every group that arrives.
    #[test]
    fn the_export_reads_without_the_lock_on_the_recording() {
        let dir = tempfile::tempdir().unwrap();
        let take = saved_take(dir.path());
        let app = crate::AppState::new(dir.path().to_path_buf());
        *app.project.write().unwrap() = one_take_project(take);
        let job = ProjectExport::capture(&app, "out.mp4".into(), None).unwrap();
        let result = export_project_core_with(job, &app, |gops, clock, _, _, _, path, _| {
            let _active = app.spool.lock().unwrap();
            let _archived = app.archived_spools.lock().unwrap();
            assert_eq!(gops.count(), 10);
            assert_eq!(clock.end_ms(), 10_000);
            for (n, expected) in footage(0, 10, None).iter().enumerate() {
                assert_eq!(gops.read(n).unwrap().frames, expected.frames);
            }
            Ok(crate::stitcher::remux::ExportedFile {
                path: path.into(),
                warning: None,
            })
        })
        .unwrap();
        assert!(result.success);
    }

    /// The footage is damaged before the export, and between its first look and the reading.
    #[test]
    fn footage_that_cannot_be_read_ends_the_export_and_keeps_the_older_video() {
        use std::io::{Read, Seek, SeekFrom, Write};
        for damage_later in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let take = saved_take(dir.path());
            let app = crate::AppState::new(dir.path().to_path_buf());
            *app.project.write().unwrap() = one_take_project(take);
            let output = dir.path().join("video.mp4");
            std::fs::write(&output, b"the older video").unwrap();
            let damage = || {
                let path = dir.path().join("spool").join("session-100.gopspool");
                let mut file = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(path)
                    .unwrap();
                let half = file.metadata().unwrap().len() / 2;
                file.seek(SeekFrom::Start(half)).unwrap();
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes).unwrap();
                file.seek(SeekFrom::Start(half)).unwrap();
                file.write_all(&vec![0xEE; bytes.len()]).unwrap();
            };
            if !damage_later {
                damage();
            }
            let name = output.to_string_lossy().to_string();
            let job = ProjectExport::capture(&app, name, None).unwrap();
            let result =
                export_project_core_with(job, &app, |gops, clock, avc, aac, _, path, _| {
                    damage();
                    let flv = dir.path().join("export.flv");
                    crate::stitcher::remux::write_combined_flv(gops, clock, avc, aac, &flv)?;
                    std::fs::write(path, b"a new video")?;
                    Ok(crate::stitcher::remux::ExportedFile {
                        path: path.into(),
                        warning: None,
                    })
                })
                .unwrap();
            assert!(!result.success);
            assert_eq!(
                result.error.unwrap(),
                crate::stitcher::remux::UNREADABLE_FOOTAGE
            );
            assert_eq!(std::fs::read(&output).unwrap(), b"the older video");
        }
    }

    /// Two recordings with their own headers, a third one that does not know its headers, and a live
    /// stream with other ones.
    #[test]
    fn the_file_gets_the_headers_of_its_footage_and_says_when_they_differ() {
        let dir = tempfile::tempdir().unwrap();
        let spool_dir = dir.path().join("spool");
        std::fs::create_dir_all(&spool_dir).unwrap();
        for (n, header) in [(1u64, Some(11u8)), (2, Some(22)), (3, None), (4, Some(11))] {
            let path = spool_dir.join(format!("session-{n}.gopspool"));
            let mut spool = crate::spool::GopSpool::create(&path).unwrap();
            let gop = &footage(n * 10, 1, None)[0];
            match header {
                Some(header) => {
                    let epoch = crate::buffer::CodecEpoch::from_headers(
                        0,
                        Some(&[0x17, 0, header]),
                        Some(&[0xAF, 0, 5]),
                    );
                    spool.append_evidenced(n, 0, gop, &epoch).unwrap();
                    spool.flush_codec_sidecar().unwrap();
                }
                None => spool.append(n, gop).unwrap(),
            }
        }
        // The end of a recording that was killed: its file names settings, but not for this group.
        let mut killed =
            crate::spool::GopSpool::create(&spool_dir.join("session-5.gopspool")).unwrap();
        let epoch =
            crate::buffer::CodecEpoch::from_headers(0, Some(&[0x17, 0, 55]), Some(&[0xAF, 0, 5]));
        killed.append(5, &footage(50, 1, None)[0]).unwrap();
        killed.merge_codec_sidecar(&[epoch]).unwrap();
        killed.flush_codec_sidecar().unwrap();
        drop(killed);
        let app = crate::AppState::new(dir.path().to_path_buf());
        app.buffer.set_avc_sequence_header(vec![0x17, 0, 99]);
        app.buffer.set_aac_sequence_header(vec![0xAF, 0, 99]);
        for (takes, header, warned) in [
            (vec![2, 1], 22, true),
            (vec![1, 2], 11, true),
            (vec![1, 4], 11, false),
            (vec![2, 3], 22, false),
            (vec![3], 99, false),
            (vec![5], 55, true),
        ] {
            let mut project = one_take_project(take_with_press(1, 1000, 1, 1, None, None));
            project.segments[0].takes = takes
                .iter()
                .map(|n| take_with_press(*n, 1000, *n, *n, None, None))
                .collect();
            *app.project.write().unwrap() = project;
            let job = ProjectExport::capture(&app, "out.mp4".into(), None).unwrap();
            let result = export_project_core_with(job, &app, |_, _, avc, _, _, path, _| {
                assert_eq!(avc, Some(vec![0x17, 0, header]), "{takes:?}");
                Ok(crate::stitcher::remux::ExportedFile {
                    path: path.into(),
                    warning: None,
                })
            })
            .unwrap();
            assert!(result.success);
            assert_eq!(result.warning.is_some(), warned, "{takes:?}");
        }
    }

    /// The first group of a recording begins with its codec header. Its picture is the keyframe.
    #[test]
    fn the_first_group_of_a_recording_has_a_picture_in_the_filmstrip() {
        let flv = include_bytes!("../tests/fixtures/media-backend.flv");
        let packet = |prefix: &[u8]| {
            let mut rest = &flv[13..];
            loop {
                let len = u32::from_be_bytes([0, rest[1], rest[2], rest[3]]) as usize;
                if rest[11..].starts_with(prefix) {
                    return rest[11..11 + len].to_vec();
                }
                rest = &rest[15 + len..];
            }
        };
        let header = packet(&[0x17, 0]);
        let dir = tempfile::tempdir().unwrap();
        let app = crate::AppState::new(dir.path().to_path_buf());
        // Other tests use the same cache of pictures.
        app.buffer.clear_and_reseed(7_340_001);
        app.buffer.set_avc_sequence_header(header.clone());
        let mut group = gop(1);
        group.frames = [header, packet(&[0x17, 1])]
            .map(|data| MediaFrame {
                data,
                timestamp_ms: 0,
                is_video: true,
            })
            .to_vec();
        let seq = app.buffer.push_next(group).seq;
        if crate::stitcher::remux::is_ffmpeg_available() {
            let picture = seq_thumbnail_jpeg_blocking(&app, seq).unwrap();
            assert!(picture.unwrap().starts_with(&[0xff, 0xd8]));
        }
    }

    /// The disk gives back rubbish for the newest groups, but they are still in the buffer.
    #[test]
    fn a_group_that_the_disk_lost_comes_from_memory() {
        for damage_later in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let app = crate::AppState::new(dir.path().to_path_buf());
            let mut spool =
                crate::spool::GopSpool::create_session(dir.path(), app.buffer.source_id()).unwrap();
            let epoch = crate::buffer::CodecEpoch::from_headers(0, Some(&[1]), Some(&[2]));
            let groups = footage(0, 5, None);
            let mut seqs = Vec::new();
            for gop in &groups {
                let seq = app.buffer.push_next(gop.clone()).seq;
                spool.append_evidenced(seq, 0, gop, &epoch).unwrap();
                seqs.push(seq);
            }
            let path = spool.path().to_path_buf();
            *app.spool.lock().unwrap() = Some(spool);
            let take = take_with_press(1, 5_000, seqs[0], seqs[4], None, None);
            *app.project.write().unwrap() = one_take_project(take);
            let damage = || {
                let len = std::fs::metadata(&path).unwrap().len() as usize;
                std::fs::write(&path, vec![0xEE; len]).unwrap();
            };
            if !damage_later {
                damage();
            }
            let job = ProjectExport::capture(&app, "out.mp4".into(), None).unwrap();
            let result = export_project_core_with(job, &app, |gops, _, _, _, _, path, _| {
                damage();
                for (n, expected) in groups.iter().enumerate() {
                    assert_eq!(gops.read(n).unwrap().frames, expected.frames);
                }
                // Once the buffer has let go of them as well, they are gone.
                app.buffer.clear();
                if damage_later {
                    assert!(gops.read(0).is_err());
                }
                Ok(crate::stitcher::remux::ExportedFile {
                    path: path.into(),
                    warning: None,
                })
            })
            .unwrap();
            assert!(result.success, "{:?}", result.error);
        }
    }

    #[test]
    fn an_export_without_room_says_which_drive_and_how_much() {
        const GB: u64 = 1_000_000_000;
        let says = |free: (u64, u64), same, recording| {
            export_does_not_fit(10 * GB, (Some(free.0), Some(free.1)), same, recording)
        };
        // One disk holds the footage, the temporary file and the video.
        assert_eq!(
            says((12 * GB, 12 * GB), true, false).unwrap(),
            "This export needs about 20 GB on the drive with your recordings for the video and a temporary file. Only 12 GB are free. Make room there and try again."
        );
        assert_eq!(says((21 * GB, 21 * GB), true, false), None);
        // A recording that goes on keeps a gigabyte.
        assert!(says((21 * GB, 21 * GB), true, true).is_some());
        // Two disks.
        assert_eq!(says((12 * GB, 12 * GB), false, false), None);
        assert!(says((GB / 2, 12 * GB), false, false)
            .unwrap()
            .contains("Only 500 MB are free. Make room there"));
        assert_eq!(
            says((12 * GB, 2 * GB), false, false).unwrap(),
            "The video needs about 10 GB. Only 2.0 GB are free on the chosen drive. Choose another drive."
        );
        assert_eq!(
            export_does_not_fit(10 * GB, (None, None), false, true),
            None
        );
    }

    /// Refused before anything is written, and never through the folder for temporary files.
    #[test]
    fn an_export_that_does_not_fit_never_begins() {
        let dir = tempfile::tempdir().unwrap();
        let take = saved_take(dir.path());
        let mut app = crate::AppState::new(dir.path().to_path_buf());
        *app.project.write().unwrap() = one_take_project(take);
        assert!(export_work_dir(&app).starts_with(dir.path()));
        app.free_space = |_| Some(1000);
        let output = dir.path().join("video.mp4").to_string_lossy().to_string();
        let job = ProjectExport::capture(&app, output, None).unwrap();
        let result = export_project_core_with(job, &app, |_, _, _, _, _, _, _| {
            panic!("the export began");
        })
        .unwrap();
        assert!(result.error.unwrap().contains("drive with your recordings"));
        assert!(!export_work_dir(&app).exists());
        assert!(crate::recording::same_disk(dir.path(), dir.path()));
    }

    /// Codec headers, B-frames, sound that is sent early and late, two Takes in another order: the
    /// packets that are read from the disk one group at a time are those that were recorded.
    #[test]
    fn an_export_from_the_disk_is_the_same_as_one_from_memory() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::AppState::new(dir.path().to_path_buf());
        let source = app.buffer.source_id();
        let headers = [vec![0x17, 0, 0, 0, 0, 1, 2], vec![0xAF, 0, 0x11, 0x90]];
        let epoch =
            crate::buffer::CodecEpoch::from_headers(0, Some(&headers[0]), Some(&headers[1]));
        let mut spool = crate::spool::GopSpool::create_session(dir.path(), source).unwrap();
        let mut recorded = Vec::new();
        for second in 0..12u64 {
            let start = second as u32 * 1000;
            let mut gop = gop(second);
            let packet = |prefix: &[u8], len: u32, timestamp_ms, is_video| MediaFrame {
                data: [prefix, &vec![second as u8; len as usize]].concat(),
                timestamp_ms,
                is_video,
            };
            gop.frames = vec![packet(&headers[0], 0, start, true)];
            for n in 0..30u32 {
                let kind = if n == 0 { 0x17 } else { 0x27 };
                let shown_later = if n % 3 == 1 { 100 } else { 33 };
                let prefix = [kind, 1, 0, 0, shown_later];
                gop.frames
                    .push(packet(&prefix, 100 + n * 700, start + n * 100 / 3, true));
                // The last sound of a second is sent with a time in the next one.
                let sound = start + 5 + n * 35;
                gop.frames.push(packet(&[0xAF, 1], 200 + n, sound, false));
            }
            spool.append_evidenced(second, 0, &gop, &epoch).unwrap();
            recorded.push(gop);
        }
        *app.spool.lock().unwrap() = Some(spool);
        let mut project = one_take_project(take_with_press(1, 6_000, 6, 11, None, None));
        project.segments[0]
            .takes
            .push(take_with_press(2, 6_000, 0, 5, None, None));
        for take in &mut project.segments[0].takes {
            take.media_source_id = Some(source.to_hex());
        }
        *app.project.write().unwrap() = project;
        let job = ProjectExport::capture(&app, "out.mp4".into(), None).unwrap();
        let result = export_project_core_with(job, &app, |gops, _, avc, aac, _, path, _| {
            use crate::stitcher::remux::write_combined_flv;
            assert_eq!(
                (avc.as_ref(), aac.as_ref()),
                (Some(&headers[0]), Some(&headers[1]))
            );
            let order: Vec<u64> = (6..12).chain(0..6).collect();
            let mut memory: Vec<Gop> = order
                .iter()
                .map(|n| recorded[*n as usize].clone())
                .collect();
            let origins: Vec<GopOrigin> = order
                .iter()
                .map(|seq| GopOrigin {
                    take: usize::from(*seq < 6),
                    source: RecordedIn::Session(source),
                    seq: *seq,
                })
                .collect();
            let clock = crate::stitcher::OutputClock::new(&memory, &origins);
            let files = ["disk.flv", "memory.flv"].map(|name| dir.path().join(name));
            write_combined_flv(gops, &clock, avc.clone(), aac.clone(), &files[0])?;
            write_combined_flv(&mut memory, &clock, avc, aac, &files[1])?;
            let [disk, memory] = files.map(|path| std::fs::read(path).unwrap());
            assert!(disk.len() > 1_000_000 && disk == memory);
            Ok(crate::stitcher::remux::ExportedFile {
                path: path.into(),
                warning: None,
            })
        })
        .unwrap();
        assert!(result.success, "{:?}", result.error);
    }

    #[test]
    fn old_project_real_take_durations_match_playback_and_export_without_rewriting_files() {
        fn old_gop(start_ms: u64, frame_count: u64, fps: u64) -> Gop {
            let pic_ms = |n: u64| start_ms + (n * 1000 + fps / 2) / fps;
            let end_ms = pic_ms(frame_count);
            let mut frames: Vec<MediaFrame> = (0..frame_count)
                .map(|n| MediaFrame {
                    data: vec![
                        if n == 0 { 0x17 } else { 0x27 },
                        1,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        2,
                        0x65,
                        n as u8,
                    ],
                    timestamp_ms: pic_ms(n) as u32,
                    is_video: true,
                })
                .collect();
            let first_a = (start_ms * 48_000).div_ceil(1_024_000);
            for k in first_a.. {
                let ms = k * 1_024_000 / 48_000;
                if ms >= end_ms {
                    break;
                }
                frames.push(MediaFrame {
                    data: vec![0xAF, 1, 0x21, 0x00, 0x49],
                    timestamp_ms: ms as u32,
                    is_video: false,
                });
            }
            frames.sort_by_key(|f| f.timestamp_ms);
            let mut gop = Gop::new(
                Duration::from_millis(start_ms),
                Duration::from_millis(start_ms),
                Duration::from_millis(end_ms - start_ms),
            );
            gop.frames = frames;
            // Old alpha.18 format: stored duration left out the last picture (and stored 2000 ms for a lone picture).
            gop.duration = gop.first_to_last_picture();
            gop
        }

        fn dir_snapshot(root: &std::path::Path) -> std::collections::BTreeMap<String, Vec<u8>> {
            let mut out = std::collections::BTreeMap::new();
            let Ok(rd) = std::fs::read_dir(root) else {
                return out;
            };
            for entry in rd.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().to_string();
                if path.is_file() {
                    out.insert(name, std::fs::read(&path).unwrap());
                }
            }
            out
        }

        let dir = tempfile::tempdir().unwrap();
        let source = crate::buffer::SourceId::from_u128(0x01d_018).unwrap();
        let headers = [vec![0x17, 0, 0, 0, 0, 1, 2], vec![0xAF, 0, 0x11, 0x90]];
        let epoch =
            crate::buffer::CodecEpoch::from_headers(0, Some(&headers[0]), Some(&headers[1]));
        let mut spool = crate::spool::GopSpool::create_session(dir.path(), source).unwrap();

        // Take 1: 60s at 30fps (stored 58,020 ms -> "0:58" in old Segment list, real 60,000 ms -> "1:00").
        let mut seq = 0u64;
        let mut t1_gops = Vec::new();
        let mut t1_stored = 0u64;
        for g in 0..60u64 {
            let gop = old_gop(g * 1000, 30, 30);
            t1_stored += gop.duration.as_millis() as u64;
            spool.append_evidenced(seq, 0, &gop, &epoch).unwrap();
            t1_gops.push(gop);
            seq += 1;
        }
        assert!(
            t1_stored < 59_000,
            "old stored duration should be short: {t1_stored}"
        );

        // Take 2: 25fps with 12 full groups + partial 12-frame group + 1-picture final group (stored as 2000ms).
        let t2_first = seq;
        let mut t2_gops = Vec::new();
        let mut t2_stored = 0u64;
        for g in 0..12u64 {
            let gop = old_gop(100_000 + g * 1000, 25, 25);
            t2_stored += gop.duration.as_millis() as u64;
            spool.append_evidenced(seq, 0, &gop, &epoch).unwrap();
            t2_gops.push(gop);
            seq += 1;
        }
        let partial = old_gop(112_000, 12, 25);
        t2_stored += partial.duration.as_millis() as u64;
        spool.append_evidenced(seq, 0, &partial, &epoch).unwrap();
        t2_gops.push(partial);
        seq += 1;
        let lone = old_gop(112_480, 1, 25);
        assert_eq!(lone.duration, Duration::from_millis(2000));
        t2_stored += lone.duration.as_millis() as u64;
        spool.append_evidenced(seq, 0, &lone, &epoch).unwrap();
        t2_gops.push(lone);
        let t2_last = seq;
        seq += 1;

        // Take 3 (Segment 2): 12s at 30fps (stored 11,604 ms, real 12,000 ms).
        let t3_first = seq;
        let mut t3_gops = Vec::new();
        let mut t3_stored = 0u64;
        for g in 0..12u64 {
            let gop = old_gop(200_000 + g * 1000, 30, 30);
            t3_stored += gop.duration.as_millis() as u64;
            spool.append_evidenced(seq, 0, &gop, &epoch).unwrap();
            t3_gops.push(gop);
            seq += 1;
        }
        let t3_last = seq - 1;
        spool.flush_codec_sidecar().unwrap();
        drop(spool);

        let mut take1 = take_with_press(1, t1_stored, 0, 59, None, None);
        take1.media_source_id = Some(source.to_hex());
        take1.take_ownership_id = Some(crate::types::TakeOwnershipId::fixture(1));
        take1.markers.push(crate::types::Marker {
            id: 1,
            take_id: 1,
            position_ms: t1_stored / 2,
            marker_type: crate::types::MarkerType::Flag,
            label: "Mid".into(),
            behavior: None,
            color: None,
            created_at: "2026-05-26T00:00:00.000Z".into(),
            modified_at: "2026-05-26T00:00:00.000Z".into(),
        });

        let mut take2 = take_with_press(2, t2_stored, t2_first, t2_last, None, None);
        take2.media_source_id = Some(source.to_hex());
        take2.take_ownership_id = Some(crate::types::TakeOwnershipId::fixture(2));

        let mut take3 = take_with_press(3, t3_stored, t3_first, t3_last, None, None);
        take3.segment_id = 2;
        take3.media_source_id = Some(source.to_hex());
        take3.take_ownership_id = Some(crate::types::TakeOwnershipId::fixture(3));

        // Take 4: footage missing on disk -> omitted so UI keeps stored duration_ms.
        let mut take4 = take_with_press(4, 5_000, 900, 904, None, None);
        take4.segment_id = 2;
        take4.media_source_id = Some(source.to_hex());
        take4.take_ownership_id = Some(crate::types::TakeOwnershipId::fixture(4));

        let mut project = one_take_project(take1);
        project.id = 7;
        project.status = crate::types::ProjectStatus::Draft;
        project.segments[0].takes.push(take2);
        project.segments.push(crate::types::Segment {
            id: 2,
            label: Some("Part 2".into()),
            takes: vec![take3, take4],
            notes: vec![],
            tags: vec![],
            order: 2,
            created_at: "2026-05-26T00:00:00.000Z".into(),
            modified_at: "2026-05-26T00:00:00.000Z".into(),
        });

        let project_dir = crate::project_commands::project_dir_for(dir.path(), 7);
        crate::storage::save_project(&project_dir, &project).unwrap();
        let meta_dir = project_dir.join(".retakeforge");
        let spool_dir = dir.path().join("spool");
        let before_meta = dir_snapshot(&meta_dir);
        let before_spools = dir_snapshot(&spool_dir);

        // Fresh launch + open old project + query read-only real take durations.
        let app = crate::AppState::new(dir.path().to_path_buf());
        let opened = crate::project_commands::open_project_impl(&app, 7).unwrap();
        let durations = project_real_take_durations(&app, &opened, None);

        // Match OutputClock (export) and real_lengths_ms (playback) for every old Take.
        let clock_of = |gops: &[Gop], first: u64| {
            let origins: Vec<GopOrigin> = (0..gops.len() as u64)
                .map(|i| GopOrigin {
                    take: 0,
                    source: RecordedIn::Session(source),
                    seq: first + i,
                })
                .collect();
            crate::stitcher::OutputClock::new(gops, &origins).end_ms()
        };
        let d1 = durations.get(&1).expect("take 1 duration");
        assert_eq!(d1.duration_ms, 60_000);
        assert_eq!(d1.first_gop_index, 0);
        assert_eq!(d1.last_gop_index, 59);
        assert_eq!(d1.stored_duration_ms, t1_stored);
        assert_eq!(
            d1.gops.len(),
            60,
            "marked old take includes GOP timing pairs"
        );
        assert!((60_000..=60_025).contains(&clock_of(&t1_gops, 0)));
        let d2 = durations.get(&2).expect("take 2 duration");
        assert_eq!(d2.duration_ms, 12_520);
        assert!(d2.gops.is_empty(), "unmarked take omits per-GOP array");
        assert!((12_520..=12_545).contains(&clock_of(&t2_gops, t2_first)));
        assert_eq!(durations.get(&3).map(|d| d.duration_ms), Some(12_000));
        assert!((12_000..=12_025).contains(&clock_of(&t3_gops, t3_first)));
        assert_eq!(durations.get(&4), None);

        // Incremental filter: only the requested Take is read, and a running Take is always skipped.
        let mut only_three = std::collections::HashSet::new();
        only_three.insert(3);
        let filtered = project_real_take_durations(&app, &opened, Some(&only_three));
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered.get(&3).map(|d| d.duration_ms), Some(12_000));

        let mut with_running = opened.clone();
        with_running.recording_take_id = Some(3);
        let skipped = project_real_take_durations(&app, &with_running, None);
        assert!(!skipped.contains_key(&3));

        // Stored duration_ms in memory stays untouched (marker axis preserved).
        assert_eq!(opened.segments[0].takes[0].duration_ms, t1_stored);

        // Opening and displaying the old project leaves its files byte-for-byte identical (no rewrite, no .bak).
        assert_eq!(dir_snapshot(&meta_dir), before_meta);
        assert_eq!(dir_snapshot(&spool_dir), before_spools);
    }

    /// Measure `project_real_take_durations` on a 3-hour old-format project (10,800 1s GOPs across
    /// 12 Takes in a real spool) for both full cold read and single-Take incremental read.
    /// Run with `--nocapture` to print the elapsed milliseconds for PR notes.
    #[test]
    fn three_hour_project_take_durations() {
        use crate::spool::GopSpool;
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().unwrap();
        let source = crate::buffer::SourceId::from_u128(0x3333).unwrap();
        let headers = [
            vec![0x17, 0x00, 0x00, 0x00, 0x00, 0x01, 0x64],
            vec![0xaf, 0x00, 0x12, 0x10],
        ];
        let epoch =
            crate::buffer::CodecEpoch::from_headers(0, Some(&headers[0]), Some(&headers[1]));
        let mut spool = GopSpool::create_session(dir.path(), source).unwrap();

        let takes_count = 12u64;
        let gops_per_take = 900u64; // 15 min per Take * 12 = 180 min (3 hours) = 10,800 GOPs.
        let mut takes = Vec::with_capacity(takes_count as usize);
        let mut seq = 0u64;
        for t in 0..takes_count {
            let first = seq;
            let mut stored_ms = 0u64;
            for _ in 0..gops_per_take {
                let start_ms = seq * 1000;
                // 30fps old-format GOP: 30 pictures spanning 967ms (missing the last frame step).
                let frames = (0..30u64)
                    .map(|i| crate::video::MediaFrame {
                        data: vec![if i == 0 { 0x17 } else { 0x27 }, 0x01, 0x00, 0x00, 0x00],
                        timestamp_ms: (start_ms + (i * 1000) / 30) as u32,
                        is_video: true,
                    })
                    .collect();
                let mut gop = Gop {
                    frames,
                    pts: Duration::from_millis(start_ms),
                    dts: Duration::from_millis(start_ms),
                    duration: Duration::ZERO,
                    video_codec: Default::default(),
                    audio_codec: Default::default(),
                    arrival_time_us: 0,
                };
                gop.duration = gop.first_to_last_picture();
                stored_ms += gop.duration.as_millis() as u64;
                spool.append_evidenced(seq, 0, &gop, &epoch).unwrap();
                seq += 1;
            }
            let last = seq - 1;
            let mut take = take_with_press(t + 1, stored_ms, first, last, None, None);
            take.media_source_id = Some(source.to_hex());
            take.take_ownership_id = Some(crate::types::TakeOwnershipId::fixture((t + 1) as u128));
            takes.push(take);
        }
        spool.flush_codec_sidecar().unwrap();
        drop(spool);

        let mut project = one_take_project(takes.remove(0));
        project.id = 300;
        project.status = crate::types::ProjectStatus::Draft;
        project.segments[0].takes.extend(takes);

        let app = crate::AppState::new(dir.path().to_path_buf());

        let t0 = Instant::now();
        let all = project_real_take_durations(&app, &project, None);
        let full_elapsed = t0.elapsed();

        let mut one = std::collections::HashSet::new();
        one.insert(12);
        let t1 = Instant::now();
        let single = project_real_take_durations(&app, &project, Some(&one));
        let single_elapsed = t1.elapsed();

        println!(
            "3-hour project (10800 GOPs, 12 takes): full={:.1}ms, 1-take={:.1}ms",
            full_elapsed.as_secs_f64() * 1000.0,
            single_elapsed.as_secs_f64() * 1000.0,
        );
        assert_eq!(all.len(), 12);
        // 899 consecutive 1000ms GOPs + final GOP (966ms + 33ms usual_step = 999ms) = 899_999ms.
        for id in 1..=12u64 {
            assert_eq!(all.get(&id).map(|d| d.duration_ms), Some(899_999));
        }
        assert_eq!(single.len(), 1);
        assert_eq!(single.get(&12).map(|d| d.duration_ms), Some(899_999));
    }
}
