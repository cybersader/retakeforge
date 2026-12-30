//! Privacy-safe path/error log redaction and repeat counting shared by the library and app crates.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Safe log label for a filesystem path: keeps only known app-generated names (project IDs,
/// spool files, settings/project JSON) and collapses user-chosen paths to their file extension
/// so user filenames and directory paths never enter the log.
pub fn path_hint(path: &Path) -> String {
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        if name.starts_with("project-")
            || name.starts_with("spool-")
            || name.ends_with(".gopspool")
            || matches!(
                name,
                "project.json"
                    | "project.json.bak"
                    | "settings.json"
                    | "projects"
                    | "autosave"
                    | "archived-projects"
            )
        {
            return name.to_string();
        }
    }
    match path.extension().and_then(|ext| ext.to_str()) {
        Some(ext)
            if !ext.is_empty()
                && ext.len() <= 12
                && ext.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            format!(".{}", ext.to_ascii_lowercase())
        }
        _ => "file".to_string(),
    }
}

/// Reduce FFmpeg stderr to a system-level error label without paths, filenames, or chapter titles.
pub fn sanitize_ffmpeg_error(stderr: &str) -> &'static str {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("no space left")
        || lower.contains("disk full")
        || lower.contains("disk quota exceeded")
    {
        "No space left on device"
    } else if lower.contains("permission denied") || lower.contains("read-only file system") {
        "Permission denied"
    } else if lower.contains("no such file or directory") {
        "No such file or directory"
    } else if lower.contains("invalid data found") {
        "Invalid media data"
    } else if lower.contains("error writing")
        || lower.contains("error closing file")
        || lower.contains("error muxing")
    {
        "Write failed"
    } else if lower.contains("input/output error") {
        "Input/output error"
    } else {
        "FFmpeg exited with error"
    }
}

/// Count repeated failures from a background loop or poll so the log writes one line on first
/// failure and reports the repeat count when the failure clears instead of repeating each poll.
#[derive(Default)]
pub struct RepeatCounter {
    count: AtomicU64,
}

impl RepeatCounter {
    pub const fn new() -> Self {
        Self {
            count: AtomicU64::new(0),
        }
    }

    /// Record one failure. Returns true only on the first failure of a streak.
    pub fn record_failure(&self) -> bool {
        self.count.fetch_add(1, Relaxed) == 0
    }

    /// Clear the streak after a success. Returns how many repeated failures were suppressed.
    pub fn record_recovery(&self) -> u64 {
        self.count.swap(0, Relaxed).saturating_sub(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_hint_and_ffmpeg_sanitizer_drop_user_names_and_paths() {
        assert_eq!(
            path_hint(Path::new("/home/alice/Videos/CANARY_EXPORT_99.mp4")),
            ".mp4"
        );
        assert_eq!(
            path_hint(Path::new("/tmp/data/projects/project-4")),
            "project-4"
        );
        assert_eq!(
            path_hint(Path::new("/tmp/data/spool/spool-123.gopspool")),
            "spool-123.gopspool"
        );
        let stderr =
            "Chapter #0:0: title : CANARY_CHAP_99\n/home/alice/CANARY_EXPORT_99.mp4: Permission denied";
        let summary = sanitize_ffmpeg_error(stderr);
        assert_eq!(summary, "Permission denied");
        assert!(!summary.contains("CANARY"));
        assert!(!summary.contains("/home/"));
    }

    #[test]
    fn repeat_counter_logs_first_failure_and_counts_suppressed_repeats() {
        let counter = RepeatCounter::new();
        assert!(counter.record_failure());
        assert!(!counter.record_failure());
        assert!(!counter.record_failure());
        assert_eq!(counter.record_recovery(), 2);
        assert_eq!(counter.record_recovery(), 0);
        assert!(counter.record_failure());
        assert_eq!(counter.record_recovery(), 0);
    }
}
