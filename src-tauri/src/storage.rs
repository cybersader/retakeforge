//! Persistence layer for reading and writing Workspace, Project, and per-tier settings
//! as JSON under `.retakeforge/` using `std::fs` and `serde_json` with lossless entity
//! round-tripping. Pure std module without Tauri dependencies.

use crate::types::{Project, SettingsPatch, Workspace};
use std::fs;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

#[derive(Debug)]
pub enum StorageError {
    Io(std::io::Error),
    Serde(serde_json::Error),
}
impl From<std::io::Error> for StorageError {
    fn from(e: std::io::Error) -> Self {
        StorageError::Io(e)
    }
}
impl From<serde_json::Error> for StorageError {
    fn from(e: serde_json::Error) -> Self {
        StorageError::Serde(e)
    }
}

impl StorageError {
    /// Machine-readable reason kind for unreadable project files so the UI never guesses "damaged".
    pub fn reason_kind(&self) -> &'static str {
        match self {
            StorageError::Serde(_) => "damaged",
            StorageError::Io(error) => match error.kind() {
                ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => "permission",
                ErrorKind::NotFound => "notFound",
                _ => "io",
            },
        }
    }

    /// Short user-facing cause for read/load operations without Rust debug text or paths.
    pub fn read_user_message(&self) -> String {
        match self {
            StorageError::Io(error) => match error.kind() {
                ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => {
                    "You do not have permission to read the project file. Check folder permissions and try again."
                }
                ErrorKind::NotFound => "The project file is missing.",
                _ => "Could not read the project file. Try again, or check retakeforge.log.",
            }
            .to_string(),
            StorageError::Serde(_) => "The project file is damaged.".to_string(),
        }
    }

    /// Short user-facing cause for write/save operations without Rust debug text or paths.
    pub fn user_message(&self) -> String {
        match self {
            StorageError::Io(error) => match error.kind() {
                ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => {
                    "The project folder is not writable. Check folder permissions and try again."
                }
                ErrorKind::StorageFull | ErrorKind::QuotaExceeded => {
                    "The drive is full. Free disk space and try again."
                }
                ErrorKind::NotFound => "The project file could not be found.",
                _ => "Could not save the project file. Nothing was changed. Try again, or check retakeforge.log.",
            }
            .to_string(),
            StorageError::Serde(_) => "The project file is damaged.".to_string(),
        }
    }

    /// Concise system-level summary for logs (never contains paths or user text).
    pub fn log_summary(&self) -> String {
        match self {
            StorageError::Io(error) => match error.raw_os_error() {
                Some(code) => format!("kind={:?} os_error={code}", error.kind()),
                None => format!("kind={:?}", error.kind()),
            },
            StorageError::Serde(error) => {
                format!(
                    "kind=InvalidJson line={} col={}",
                    error.line(),
                    error.column()
                )
            }
        }
    }
}

/// `<dir>/.retakeforge/<name>` — the canonical config subdir for a workspace or project.
fn rf_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(".retakeforge").join(name)
}

fn write_json<T: serde::Serialize>(path: &Path, value: &T) -> Result<(), StorageError> {
    let temp = write_beside(path, value)?;
    install(&temp, path)
}

/// Write the whole document next to `path` first, so that a full disk leaves the old one as it is.
fn write_beside<T: serde::Serialize>(path: &Path, value: &T) -> Result<PathBuf, StorageError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(value)?;
    let temp = path.with_extension(format!(
        "json.tmp-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let written = fs::File::create(&temp).and_then(|mut file| {
        file.write_all(json.as_bytes())?;
        file.sync_all()
    });
    if let Err(error) = written {
        let _ = fs::remove_file(&temp);
        return Err(error.into());
    }
    Ok(temp)
}

fn install(temp: &Path, path: &Path) -> Result<(), StorageError> {
    fs::rename(temp, path).map_err(|error| {
        let _ = fs::remove_file(temp);
        error.into()
    })
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, StorageError> {
    let s = fs::read_to_string(path)?;
    Ok(serde_json::from_str(&s)?)
}

/// Project files are written one after another. Whoever comes second reads after the first has written.
static SAVES: Mutex<()> = Mutex::new(());

fn saving() -> MutexGuard<'static, ()> {
    SAVES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

// project_dir/.retakeforge/project.json
pub fn save_project(project_dir: &Path, p: &Project) -> Result<(), StorageError> {
    let _saving = saving();
    write_json(&rf_path(project_dir, "project.json"), p)
}

/// If only the backup is there, it is the project.
pub fn load_project(project_dir: &Path) -> Result<Project, StorageError> {
    match read_json(&rf_path(project_dir, "project.json")) {
        Err(StorageError::Io(error)) if error.kind() == ErrorKind::NotFound => {
            read_json(&rf_path(project_dir, "project.json.bak")).map_err(|_| error.into())
        }
        read => read,
    }
}

pub fn has_project(project_dir: &Path) -> bool {
    ["project.json", "project.json.bak"]
        .iter()
        .any(|name| rf_path(project_dir, name).exists())
}

/// Inspect `project.json.bak` without changing anything on disk. Returns its timestamp string
/// only when the backup parses cleanly as a valid `Project`.
pub fn inspect_readable_backup(project_dir: &Path) -> Option<String> {
    let bak_path = rf_path(project_dir, "project.json.bak");
    let project: Project = read_json(&bak_path).ok()?;
    Some(backup_timestamp(&bak_path, &project))
}

fn backup_timestamp(bak_path: &Path, project: &Project) -> String {
    if !project.modified_at.trim().is_empty() {
        return project.modified_at.clone();
    }
    fs::metadata(bak_path)
        .and_then(|m| m.modified())
        .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339())
        .unwrap_or_default()
}

pub struct BackupOpenResult {
    pub project: Project,
    pub backup_modified_at: String,
    pub damaged_file_name: Option<String>,
}

fn unique_damaged_path(live_path: &Path) -> (PathBuf, String) {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let parent = live_path.parent().unwrap_or_else(|| Path::new("."));
    let base_name = format!("project.json.damaged-{stamp}");
    let base_path = parent.join(&base_name);
    if !base_path.exists() {
        return (base_path, base_name);
    }
    for n in 1u32..1000 {
        let name = format!("project.json.damaged-{stamp}-{n}");
        let path = parent.join(&name);
        if !path.exists() {
            return (path, name);
        }
    }
    (base_path, base_name)
}

fn write_raw_copy(bytes: &[u8], dest: &Path) -> Result<(), StorageError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let temp = dest.with_extension(format!(
        "damaged.tmp-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let written = fs::File::create(&temp).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()
    });
    if let Err(error) = written {
        let _ = fs::remove_file(&temp);
        return Err(error.into());
    }
    install(&temp, dest)
}

/// Explicitly open `project.json.bak` for a damaged project after the user clicks to recover.
/// Keeps the damaged `project.json` under a separate name beside it (never deletes it). If
/// saving the damaged copy aside or installing the backup fails (for example on a full disk),
/// nothing is changed on disk.
pub fn open_project_backup(project_dir: &Path) -> Result<BackupOpenResult, StorageError> {
    open_project_backup_with_keep_step(project_dir, write_raw_copy)
}

fn open_project_backup_with_keep_step(
    project_dir: &Path,
    keep_step: impl FnOnce(&[u8], &Path) -> Result<(), StorageError>,
) -> Result<BackupOpenResult, StorageError> {
    let _saving = saving();
    let live_path = rf_path(project_dir, "project.json");
    let bak_path = rf_path(project_dir, "project.json.bak");
    let project: Project = read_json(&bak_path)?;
    let backup_modified_at = backup_timestamp(&bak_path, &project);

    let mut kept_path: Option<PathBuf> = None;
    let mut damaged_file_name: Option<String> = None;
    if live_path.exists() {
        let damaged_bytes = fs::read(&live_path)?;
        let (dest, name) = unique_damaged_path(&live_path);
        keep_step(&damaged_bytes, &dest)?;
        kept_path = Some(dest);
        damaged_file_name = Some(name);
    }

    let temp = match write_beside(&live_path, &project) {
        Ok(temp) => temp,
        Err(error) => {
            if let Some(ref kept) = kept_path {
                let _ = fs::remove_file(kept);
            }
            return Err(error);
        }
    };
    if let Err(error) = install(&temp, &live_path) {
        if let Some(ref kept) = kept_path {
            let _ = fs::remove_file(kept);
        }
        return Err(error);
    }

    Ok(BackupOpenResult {
        project,
        backup_modified_at,
        damaged_file_name,
    })
}

/// Save what `read` returns, and keep the version before as `project.json.bak`. `read` runs when it is
/// this save's turn, so the newest project is always written last. `report` runs before the next save
/// may begin, so what the page says about saving always belongs to the newest one.
pub fn save_newest(
    read: impl FnOnce() -> Option<(PathBuf, Project)>,
    report: impl FnOnce(&Result<(), StorageError>),
) -> Result<(), StorageError> {
    let _saving = saving();
    let saved = read()
        .ok_or_else(|| std::io::Error::other("the project cannot be read").into())
        .and_then(|(project_dir, project)| {
            let path = rf_path(&project_dir, "project.json");
            let temp = write_beside(&path, &project)?;
            keep_backup(&path);
            install(&temp, &path)
        });
    report(&saved);
    saved
}

/// `project.json` stays where it is until the new version takes its place. A second name for the same
/// bytes becomes the backup. Without one the older backup stays, which is better than no save.
fn keep_backup(path: &Path) {
    let temp = path.with_extension(format!("json.bak-{}", std::process::id()));
    let _ = fs::remove_file(&temp);
    if fs::hard_link(path, &temp).is_err() && fs::copy(path, &temp).is_err() {
        let _ = fs::remove_file(&temp);
        return;
    }
    if fs::rename(&temp, path.with_extension("json.bak")).is_err() {
        let _ = fs::remove_file(&temp);
    }
}

// workspace_root/.retakeforge/workspace.json
pub fn save_workspace(workspace_root: &Path, w: &Workspace) -> Result<(), StorageError> {
    write_json(&rf_path(workspace_root, "workspace.json"), w)
}
pub fn load_workspace(workspace_root: &Path) -> Result<Workspace, StorageError> {
    read_json(&rf_path(workspace_root, "workspace.json"))
}

// per-tier settings patch (workspace_root or project_dir)/.retakeforge/settings.json
pub fn save_settings(dir: &Path, patch: &SettingsPatch) -> Result<(), StorageError> {
    write_json(&rf_path(dir, "settings.json"), patch)
}
pub fn load_settings(dir: &Path) -> Result<SettingsPatch, StorageError> {
    read_json(&rf_path(dir, "settings.json"))
}

#[derive(Debug)]
pub struct ReferenceScanError {
    message: String,
}

impl std::fmt::Display for ReferenceScanError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

fn reference_scan_error(message: impl Into<String>) -> ReferenceScanError {
    ReferenceScanError {
        message: message.into(),
    }
}

fn short_label(path: &Path) -> String {
    crate::local_log::path_hint(path)
}

fn path_metadata(path: &Path) -> Result<Option<fs::Metadata>, ReferenceScanError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(reference_scan_error(format!(
            "could not inspect {}: {:?}",
            short_label(path),
            error.kind()
        ))),
    }
}

fn scan_project_slot(
    project_dir: &Path,
    required: bool,
    ranges: &mut Vec<crate::spool::SeqRange>,
) -> Result<(), ReferenceScanError> {
    let live_path = rf_path(project_dir, "project.json");
    let backup_path = rf_path(project_dir, "project.json.bak");
    let label = short_label(project_dir);
    let live = path_metadata(&live_path)?;
    let backup = path_metadata(&backup_path)?;
    if live.is_none() {
        if backup.is_some() {
            return Err(reference_scan_error(format!(
                "active project {label} has only project.json.bak"
            )));
        }
        if required {
            return Err(reference_scan_error(format!(
                "active project {label} has no project.json"
            )));
        }
        return Ok(());
    }

    let project = load_project(project_dir).map_err(|error| {
        reference_scan_error(format!(
            "could not read active project {label}: {}",
            error.log_summary()
        ))
    })?;
    for segment in &project.segments {
        for take in &segment.takes {
            let range = crate::spool::SeqRange::new(
                take.buffer_range.first_gop_index,
                take.buffer_range.last_gop_index,
            )
            .ok_or_else(|| {
                reference_scan_error(format!(
                    "project {label} take {} has reversed seq range {}..={}",
                    take.id, take.buffer_range.first_gop_index, take.buffer_range.last_gop_index
                ))
            })?;
            ranges.push(range);
        }
    }
    Ok(())
}

/// Scan every active project plus the legacy autosave slot for inclusive take sequence ranges.
/// Any uncertainty makes the result incomplete and must prevent destructive retention work.
pub fn non_archived_project_seq_ranges(
    data_dir: &Path,
) -> Result<Vec<crate::spool::SeqRange>, ReferenceScanError> {
    let projects_root = data_dir.join("projects");
    match fs::read_dir(&projects_root) {
        Ok(entries) => {
            let mut ranges = Vec::new();
            for entry in entries {
                let entry = entry.map_err(|error| {
                    reference_scan_error(format!(
                        "could not enumerate projects: {:?}",
                        error.kind()
                    ))
                })?;
                let name = entry.file_name().into_string().map_err(|_| {
                    reference_scan_error("non-Unicode entry in active projects directory")
                })?;
                if !name.starts_with("project-") {
                    continue;
                }
                name.strip_prefix("project-")
                    .and_then(|id| id.parse::<u64>().ok())
                    .ok_or_else(|| reference_scan_error("unrecognized active project directory"))?;
                let file_type = entry.file_type().map_err(|error| {
                    reference_scan_error(format!(
                        "could not inspect active project {}: {:?}",
                        short_label(&entry.path()),
                        error.kind()
                    ))
                })?;
                if !file_type.is_dir() {
                    return Err(reference_scan_error(format!(
                        "active project {} is not a directory",
                        short_label(&entry.path())
                    )));
                }
                scan_project_slot(&entry.path(), true, &mut ranges)?;
            }

            let legacy_autosave = data_dir.join("autosave");
            if let Some(metadata) = path_metadata(&legacy_autosave)? {
                if !metadata.is_dir() {
                    return Err(reference_scan_error(
                        "legacy autosave path is not a directory",
                    ));
                }
                scan_project_slot(&legacy_autosave, false, &mut ranges)?;
            }
            Ok(crate::spool::merge_seq_ranges(ranges))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut ranges = Vec::new();
            let legacy_autosave = data_dir.join("autosave");
            if let Some(metadata) = path_metadata(&legacy_autosave)? {
                if !metadata.is_dir() {
                    return Err(reference_scan_error(
                        "legacy autosave path is not a directory",
                    ));
                }
                scan_project_slot(&legacy_autosave, false, &mut ranges)?;
            }
            Ok(crate::spool::merge_seq_ranges(ranges))
        }
        Err(error) => Err(reference_scan_error(format!(
            "could not list active projects: {:?}",
            error.kind()
        ))),
    }
}

/// The highest group that any project names, open, deleted or only in its backup. A group with that
/// number may be missing on the disk, but no other group may ever get it.
pub fn highest_project_group(data_dir: &Path) -> Option<u64> {
    let folders = |root: &str| {
        fs::read_dir(data_dir.join(root))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
    };
    folders("projects")
        .chain(folders("archived-projects"))
        .chain([data_dir.join("autosave")])
        .flat_map(|dir| ["project.json", "project.json.bak"].map(|name| rf_path(&dir, name)))
        .filter_map(|path| read_json::<Project>(&path).ok())
        .flat_map(|project| project.segments)
        .flat_map(|segment| segment.takes)
        .map(|take| take.buffer_range.last_gop_index)
        .filter(crate::spool::is_plausible)
        .max()
}

pub fn sweep_spools_with_project_pins(data_dir: &Path, keep: usize) -> Vec<PathBuf> {
    match non_archived_project_seq_ranges(data_dir) {
        Ok(ranges) => crate::spool::GopSpool::sweep_keep_newest_pinned(data_dir, keep, &ranges),
        Err(error) => {
            tracing::warn!(
                "Spool retention skipped for this startup because the active-project reference scan was incomplete: {}",
                error
            );
            crate::spool::GopSpool::existing_paths(data_dir)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::*;

    const NOW: &str = "2026-05-26T00:00:00.000Z";

    /// A deliberately rich project exercising tagged enums + optionals + nesting.
    fn rich_project() -> Project {
        let marker = Marker {
            id: 1,
            take_id: 1,
            position_ms: 500,
            marker_type: MarkerType::Star,
            label: "the hook".into(),
            behavior: Some(MarkerBehavior::PromoteToChapter),
            color: Some("#fbbf24".into()),
            created_at: NOW.into(),
            modified_at: NOW.into(),
        };
        let note = Note {
            id: 1,
            target: NoteTarget::Take {
                reference: TakeRef {
                    project: 1,
                    segment: 1,
                    take: 1,
                },
            },
            body: "use unless audio bump".into(),
            include_in_output: false,
            created_at: NOW.into(),
            modified_at: NOW.into(),
        };
        let take = Take {
            id: 1,
            segment_id: 1,
            state: TakeState::Active,
            duration_ms: 2000,
            buffer_range: BufferRange {
                first_gop_index: 0,
                last_gop_index: 1,
                start_timestamp_ms: 0,
                end_timestamp_ms: 2000,
            },
            markers: vec![marker],
            notes: vec![note],
            tags: vec!["good-cut".into()],
            moved_from: None,
            recorded_at: NOW.into(),
            modified_at: NOW.into(),
            press_started_ms: Some(1000),
            press_ended_ms: Some(4000),
            discarded_running: false,
            media_source_id: None,
            media_generation: None,
            take_ownership_id: None,
        };
        let segment = Segment {
            id: 1,
            label: Some("Intro".into()),
            takes: vec![take],
            notes: vec![],
            tags: vec!["intro".into()],
            order: 0,
            created_at: NOW.into(),
            modified_at: NOW.into(),
        };
        Project {
            id: 1,
            workspace_id: "w".into(),
            name: "Episode 1".into(),
            description: Some("pilot".into()),
            segments: vec![segment],
            status: ProjectStatus::Culled,
            export_targets: vec![],
            settings: ScopedSettings::default(),
            created_at: NOW.into(),
            modified_at: NOW.into(),
            last_opened_at: NOW.into(),
            recording_segment_id: None,
            recording_take_id: None,
            recording_insert_after: None,
            pending_press_started_ms: None,
            rewound: None,
            recording_run: 0,
        }
    }

    fn create_sweep_candidates(data_dir: &Path) -> (PathBuf, PathBuf) {
        let spool_dir = data_dir.join("spool");
        fs::create_dir_all(&spool_dir).unwrap();
        let old = spool_dir.join("session-100.gopspool");
        let newest = spool_dir.join("session-200.gopspool");
        crate::spool::GopSpool::create(&old).unwrap();
        crate::spool::GopSpool::create(&newest).unwrap();
        (old, newest)
    }

    fn move_project_to_backup_only(project_dir: &Path) {
        save_project(project_dir, &rich_project()).unwrap();
        fs::rename(
            rf_path(project_dir, "project.json"),
            rf_path(project_dir, "project.json.bak"),
        )
        .unwrap();
    }

    #[test]
    fn full_project_graph_round_trips_losslessly() {
        let p = rich_project();
        let json1 = serde_json::to_string(&p).unwrap();
        let back: Project = serde_json::from_str(&json1).unwrap();
        let json2 = serde_json::to_string(&back).unwrap();
        // serialize → deserialize → serialize is identity ⇒ the whole graph
        // (tagged behaviors, NoteTarget, ProjectStatus, optionals) survives.
        assert_eq!(json1, json2);
        // spot-check the camelCase + tagged shapes are present on the wire
        assert!(json1.contains("\"positionMs\":500"));
        assert!(json1.contains("\"kind\":\"promote-to-chapter\""));
        assert!(json1.contains("\"kind\":\"take\""));
    }

    #[test]
    fn save_then_load_project_from_disk() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("project");
        let p = rich_project();
        save_project(&dir, &p).unwrap();
        // file landed at the documented path
        assert!(dir.join(".retakeforge").join("project.json").exists());
        let loaded = load_project(&dir).unwrap();
        assert_eq!(
            serde_json::to_string(&p).unwrap(),
            serde_json::to_string(&loaded).unwrap()
        );
    }

    #[test]
    fn save_with_backup_rotates_prior_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("project");
        let mut p = rich_project();
        save_newest(|| Some((dir.clone(), p.clone())), |_| {}).unwrap(); // first save: no .bak yet
        assert!(!dir.join(".retakeforge").join("project.json.bak").exists());
        p.name = "Episode 1 (renamed)".into();
        save_newest(|| Some((dir.clone(), p.clone())), |_| {}).unwrap(); // second save: prior rotates to .bak
        let bak = fs::read_to_string(dir.join(".retakeforge").join("project.json.bak")).unwrap();
        assert!(bak.contains("\"Episode 1\""));
        assert_eq!(load_project(&dir).unwrap().name, "Episode 1 (renamed)");
    }

    #[test]
    fn reference_scan_includes_active_and_legacy_but_excludes_archived_projects() {
        let data_dir =
            std::env::temp_dir().join(format!("rf-storage-reference-scan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data_dir);
        let project_with_range = |first, last| {
            let mut project = rich_project();
            project.segments[0].takes[0].buffer_range.first_gop_index = first;
            project.segments[0].takes[0].buffer_range.last_gop_index = last;
            project
        };

        save_project(
            &data_dir.join("projects").join("project-1"),
            &project_with_range(10, 12),
        )
        .unwrap();
        save_project(
            &data_dir.join("archived-projects").join("project-2-100"),
            &project_with_range(20, 22),
        )
        .unwrap();
        save_project(&data_dir.join("autosave"), &project_with_range(30, 32)).unwrap();

        assert_eq!(
            non_archived_project_seq_ranges(&data_dir).unwrap(),
            vec![
                crate::spool::SeqRange::new(10, 12).unwrap(),
                crate::spool::SeqRange::new(30, 32).unwrap(),
            ]
        );
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn a_project_that_only_has_its_backup_is_still_a_project() {
        let dir = tempfile::tempdir().unwrap();
        save_project(dir.path(), &rich_project()).unwrap();
        fs::rename(
            rf_path(dir.path(), "project.json"),
            rf_path(dir.path(), "project.json.bak"),
        )
        .unwrap();
        assert!(has_project(dir.path()));
        assert_eq!(load_project(dir.path()).unwrap().name, rich_project().name);
        // Damage is not the same as nothing. The backup must not hide it.
        fs::write(rf_path(dir.path(), "project.json"), b"{").unwrap();
        assert!(load_project(dir.path()).is_err());
    }

    /// The first save is slow. The second one began later, so its project has to stay.
    #[test]
    fn an_older_save_never_replaces_a_newer_one() {
        let dir = tempfile::tempdir().unwrap();
        let named = |name: &str| {
            let mut project = rich_project();
            project.name = name.into();
            Some((dir.path().to_path_buf(), project))
        };
        let named = &named;
        let (reading, read) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                save_newest(
                    || {
                        let older = named("older");
                        reading.send(()).unwrap();
                        std::thread::sleep(std::time::Duration::from_millis(300));
                        older
                    },
                    |_| {},
                )
                .unwrap();
            });
            read.recv().unwrap();
            save_newest(|| named("newer"), |_| {}).unwrap();
        });
        assert_eq!(load_project(dir.path()).unwrap().name, "newer");
    }

    /// A save works, and the next one fails before the first has said so.
    #[test]
    fn the_last_word_about_saving_belongs_to_the_newest_save() {
        let dir = tempfile::tempdir().unwrap();
        let place = dir.path().to_path_buf();
        let failed = std::sync::atomic::AtomicBool::new(false);
        let failed = &failed;
        let (reporting, reported) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                save_newest(
                    || Some((place, rich_project())),
                    |saved| {
                        reporting.send(()).unwrap();
                        std::thread::sleep(std::time::Duration::from_millis(300));
                        failed.store(saved.is_err(), Ordering::SeqCst);
                    },
                )
                .unwrap();
            });
            reported.recv().unwrap();
            let newest = save_newest(
                || None,
                |saved| failed.store(saved.is_err(), Ordering::SeqCst),
            );
            assert!(newest.is_err());
        });
        assert!(failed.load(Ordering::SeqCst));
    }

    #[test]
    fn project_json_is_never_gone_while_it_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        save_project(dir.path(), &rich_project()).unwrap();
        let path = rf_path(dir.path(), "project.json");
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..60 {
                    save_newest(|| Some((dir.path().to_path_buf(), rich_project())), |_| {})
                        .unwrap();
                }
                done.store(true, Ordering::SeqCst);
            });
            while !done.load(Ordering::SeqCst) {
                let gone = matches!(fs::metadata(&path), Err(e) if e.kind() == ErrorKind::NotFound);
                assert!(!gone);
            }
        });
        let names: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
    }

    #[test]
    fn malformed_active_project_aborts_the_whole_sweep() {
        let data_dir = std::env::temp_dir().join(format!(
            "rf-storage-malformed-project-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&data_dir);
        let project_dir = data_dir.join("projects").join("project-1");
        fs::create_dir_all(project_dir.join(".retakeforge")).unwrap();
        fs::write(rf_path(&project_dir, "project.json"), b"{not-json").unwrap();
        let (old, newest) = create_sweep_candidates(&data_dir);

        let retained = sweep_spools_with_project_pins(&data_dir, 1);
        assert_eq!(retained, vec![old.clone(), newest.clone()]);
        assert!(old.exists());
        assert!(newest.exists());
        assert!(!data_dir.join("swept-spools.json").exists());
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn backup_only_active_or_legacy_project_aborts_the_whole_sweep() {
        let root = std::env::temp_dir().join(format!(
            "rf-storage-backup-only-project-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        for (case, project_dir) in [
            (
                "active",
                root.join("active").join("projects").join("project-1"),
            ),
            ("legacy", root.join("legacy").join("autosave")),
        ] {
            let data_dir = root.join(case);
            move_project_to_backup_only(&project_dir);
            let (old, newest) = create_sweep_candidates(&data_dir);

            let retained = sweep_spools_with_project_pins(&data_dir, 1);
            assert_eq!(retained, vec![old.clone(), newest.clone()]);
            assert!(old.exists(), "{case} backup-only state must abort deletion");
            assert!(newest.exists());
            assert!(!data_dir.join("swept-spools.json").exists());
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reversed_take_range_aborts_the_whole_sweep() {
        let data_dir =
            std::env::temp_dir().join(format!("rf-storage-reversed-range-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data_dir);
        let mut project = rich_project();
        project.segments[0].takes[0].buffer_range.first_gop_index = 12;
        project.segments[0].takes[0].buffer_range.last_gop_index = 10;
        save_project(&data_dir.join("projects").join("project-1"), &project).unwrap();
        let (old, newest) = create_sweep_candidates(&data_dir);

        assert_eq!(
            sweep_spools_with_project_pins(&data_dir, 1),
            vec![old.clone(), newest.clone()]
        );
        assert!(old.exists());
        assert!(newest.exists());
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn project_directory_listing_error_aborts_the_whole_sweep() {
        let data_dir = std::env::temp_dir().join(format!(
            "rf-storage-project-list-error-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&data_dir);
        fs::create_dir_all(&data_dir).unwrap();
        fs::write(data_dir.join("projects"), b"not-a-directory").unwrap();
        let (old, newest) = create_sweep_candidates(&data_dir);

        assert_eq!(
            sweep_spools_with_project_pins(&data_dir, 1),
            vec![old.clone(), newest.clone()]
        );
        assert!(old.exists());
        assert!(newest.exists());
        let _ = fs::remove_dir_all(&data_dir);
    }

    /// Backward compatibility: a `project.json` saved before press-stamping fields existed
    /// (without `pressStartedMs`, `pressEndedMs`, or `pendingPressStartedMs`) must still load.
    #[test]
    fn pre_160_project_json_without_press_fields_loads_with_none_defaults() {
        let json = r#"{
            "id": 1,
            "workspaceId": "w",
            "name": "Old Project",
            "segments": [{
                "id": 1,
                "takes": [{
                    "id": 1,
                    "segmentId": 1,
                    "state": "active",
                    "durationMs": 2000,
                    "bufferRange": {
                        "firstGopIndex": 0,
                        "lastGopIndex": 1,
                        "startTimestampMs": 0,
                        "endTimestampMs": 2000
                    },
                    "markers": [],
                    "notes": [],
                    "tags": [],
                    "recordedAt": "2026-05-26T00:00:00.000Z",
                    "modifiedAt": "2026-05-26T00:00:00.000Z"
                }],
                "notes": [],
                "tags": [],
                "order": 0,
                "createdAt": "2026-05-26T00:00:00.000Z",
                "modifiedAt": "2026-05-26T00:00:00.000Z"
            }],
            "status": "culled",
            "exportTargets": [],
            "settings": {},
            "createdAt": "2026-05-26T00:00:00.000Z",
            "modifiedAt": "2026-05-26T00:00:00.000Z",
            "lastOpenedAt": "2026-05-26T00:00:00.000Z"
        }"#;
        let p: Project =
            serde_json::from_str(json).expect("old-shape project.json must still parse");
        assert_eq!(p.pending_press_started_ms, None);
        let take = &p.segments[0].takes[0];
        assert_eq!(take.press_started_ms, None);
        assert_eq!(take.press_ended_ms, None);
        // and it re-serializes + round-trips cleanly with the new (empty) fields
        let re = serde_json::to_string(&p).unwrap();
        let back: Project = serde_json::from_str(&re).unwrap();
        assert_eq!(back.segments[0].takes[0].duration_ms, 2000);
    }

    #[test]
    fn open_project_backup_keeps_damaged_file_aside_and_opens_valid_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let project_dir = tmp.path().join("project-2");
        let rf_dir = project_dir.join(".retakeforge");
        fs::create_dir_all(&rf_dir).unwrap();

        let mut good = rich_project();
        good.id = 2;
        good.name = "Recovered".into();
        good.modified_at = "2026-12-29T18:30:00Z".into();
        fs::write(
            rf_dir.join("project.json.bak"),
            serde_json::to_string_pretty(&good).unwrap(),
        )
        .unwrap();
        fs::write(rf_dir.join("project.json"), "{ damaged json").unwrap();

        assert_eq!(
            inspect_readable_backup(&project_dir).as_deref(),
            Some("2026-12-29T18:30:00Z")
        );

        let opened = open_project_backup(&project_dir).unwrap();
        assert_eq!(opened.project.name, "Recovered");
        assert_eq!(opened.backup_modified_at, "2026-12-29T18:30:00Z");
        let kept_name = opened.damaged_file_name.expect("damaged file kept aside");
        assert!(kept_name.starts_with("project.json.damaged-"));
        assert_eq!(
            fs::read_to_string(rf_dir.join(&kept_name)).unwrap(),
            "{ damaged json"
        );
        let reloaded = load_project(&project_dir).unwrap();
        assert_eq!(reloaded.name, "Recovered");
    }

    #[test]
    fn open_project_backup_rejects_damaged_or_missing_copy_without_touching_live_file() {
        let tmp = tempfile::tempdir().unwrap();

        // Case 1: damaged backup
        let dir1 = tmp.path().join("project-3");
        let rf1 = dir1.join(".retakeforge");
        fs::create_dir_all(&rf1).unwrap();
        fs::write(rf1.join("project.json"), "{ damaged live").unwrap();
        fs::write(rf1.join("project.json.bak"), "{ damaged bak").unwrap();
        assert_eq!(inspect_readable_backup(&dir1), None);
        assert!(open_project_backup(&dir1).is_err());
        assert_eq!(
            fs::read_to_string(rf1.join("project.json")).unwrap(),
            "{ damaged live"
        );

        // Case 2: missing backup
        let dir2 = tmp.path().join("project-4");
        let rf2 = dir2.join(".retakeforge");
        fs::create_dir_all(&rf2).unwrap();
        fs::write(rf2.join("project.json"), "{ damaged live").unwrap();
        assert_eq!(inspect_readable_backup(&dir2), None);
        assert!(open_project_backup(&dir2).is_err());
        assert_eq!(
            fs::read_to_string(rf2.join("project.json")).unwrap(),
            "{ damaged live"
        );
    }

    #[test]
    fn open_project_backup_leaves_everything_unchanged_when_disk_is_full_keeping_damaged_file() {
        let tmp = tempfile::tempdir().unwrap();
        let project_dir = tmp.path().join("project-5");
        let rf_dir = project_dir.join(".retakeforge");
        fs::create_dir_all(&rf_dir).unwrap();

        let mut good = rich_project();
        good.id = 5;
        let bak_json = serde_json::to_string_pretty(&good).unwrap();
        fs::write(rf_dir.join("project.json.bak"), &bak_json).unwrap();
        fs::write(rf_dir.join("project.json"), "{ damaged live").unwrap();

        let err = open_project_backup_with_keep_step(&project_dir, |_bytes, _dest| {
            Err(StorageError::Io(std::io::Error::from(
                ErrorKind::StorageFull,
            )))
        })
        .err()
        .expect("must fail on simulated ENOSPC");

        assert!(err.user_message().contains("drive is full"));
        assert_eq!(
            fs::read_to_string(rf_dir.join("project.json")).unwrap(),
            "{ damaged live"
        );
        assert_eq!(
            fs::read_to_string(rf_dir.join("project.json.bak")).unwrap(),
            bak_json
        );
        let extras: Vec<_> = fs::read_dir(&rf_dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|name| name != "project.json" && name != "project.json.bak")
            .collect();
        assert!(extras.is_empty(), "unexpected leftover files: {extras:?}");
    }

    #[test]
    fn permission_denied_read_error_is_never_called_damaged() {
        let err = StorageError::Io(std::io::Error::from(ErrorKind::PermissionDenied));
        assert_eq!(err.reason_kind(), "permission");
        let msg = err.read_user_message();
        assert!(msg.to_lowercase().contains("permission"));
        assert!(!msg.to_lowercase().contains("damaged"));
    }
}
