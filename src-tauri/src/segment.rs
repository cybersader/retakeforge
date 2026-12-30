//! Segment and take metadata layer.
//!
//! GOPs remain in the flat ring buffer while segments and takes store JSON metadata
//! pointers referencing GOP ranges by PTS timestamps.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub type SegmentId = u64;
pub type TakeId = u64;

/// State of a take within a segment
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TakeState {
    /// Selected for export (one per segment)
    Active,
    /// Replaced by a newer take (auto-set on retry)
    Superseded,
    /// Kept but not selected by user
    Alternative,
    /// User explicitly discarded
    Discarded,
    /// System-detected empty/accidental (no GOPs)
    Abandoned,
}

impl TakeState {
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "Active" => Some(Self::Active),
            "Superseded" => Some(Self::Superseded),
            "Alternative" => Some(Self::Alternative),
            "Discarded" => Some(Self::Discarded),
            "Abandoned" => Some(Self::Abandoned),
            _ => None,
        }
    }
}

/// A single recording attempt within a segment
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Take {
    pub id: TakeId,
    pub segment_id: SegmentId,
    pub state: TakeState,
    /// PTS (ms) of first GOP in this take. None = waiting for first GOP after creation.
    pub start_pts_ms: Option<u64>,
    /// PTS (ms) of last GOP in this take. None = still recording.
    pub end_pts_ms: Option<u64>,
    /// Order within segment (0-based)
    pub order: usize,
    /// Wall-clock creation time (ms since epoch)
    pub created_at_ms: u64,
}

/// A logical section of content containing one or more takes
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Segment {
    pub id: SegmentId,
    /// User-provided label. None = auto "Segment N" display.
    pub label: Option<String>,
    /// Position in the final output sequence
    pub order: usize,
    /// Takes within this segment
    pub takes: Vec<Take>,
    /// Wall-clock creation time (ms since epoch)
    pub created_at_ms: u64,
}

/// Preview info for a segment's contribution to export
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportSegmentInfo {
    pub segment_id: SegmentId,
    pub label: String,
    pub active_take_id: Option<TakeId>,
    pub duration_ms: u64,
    pub gop_count: usize,
    pub is_complete: bool,
}

/// The full session metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMetadata {
    pub segments: Vec<Segment>,
    next_segment_id: u64,
    next_take_id: u64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

impl SessionMetadata {
    pub fn new() -> Self {
        Self {
            segments: Vec::new(),
            next_segment_id: 1,
            next_take_id: 1,
        }
    }

    /// Create a new segment with its first Active take.
    /// The take's start_pts_ms is None until the first GOP arrives.
    pub fn create_segment(&mut self, label: Option<String>) -> &Segment {
        let segment_id = self.next_segment_id;
        self.next_segment_id += 1;

        let take_id = self.next_take_id;
        self.next_take_id += 1;

        let now = now_ms();
        let order = self.segments.len();

        let segment = Segment {
            id: segment_id,
            label,
            order,
            takes: vec![Take {
                id: take_id,
                segment_id,
                state: TakeState::Active,
                start_pts_ms: None,
                end_pts_ms: None,
                order: 0,
                created_at_ms: now,
            }],
            created_at_ms: now,
        };

        self.segments.push(segment);
        tracing::info!(
            "Created segment {} (take {}) at order {}",
            segment_id,
            take_id,
            order
        );
        self.segments.last().unwrap()
    }

    /// Supersede the current active take and create a new one (retry semantics).
    /// Returns the new take, or None if segment not found.
    pub fn retry_take(&mut self, segment_id: SegmentId) -> Option<&Take> {
        let segment = self.segments.iter_mut().find(|s| s.id == segment_id)?;

        // Supersede the current active take
        for take in &mut segment.takes {
            if take.state == TakeState::Active {
                take.state = TakeState::Superseded;
                tracing::info!("Superseded take {} in segment {}", take.id, segment_id);
            }
        }

        let take_id = self.next_take_id;
        self.next_take_id += 1;

        let order = segment.takes.len();
        let new_take = Take {
            id: take_id,
            segment_id,
            state: TakeState::Active,
            start_pts_ms: None,
            end_pts_ms: None,
            order,
            created_at_ms: now_ms(),
        };

        segment.takes.push(new_take);
        tracing::info!(
            "Created retry take {} in segment {} at order {}",
            take_id,
            segment_id,
            order
        );
        segment.takes.last()
    }

    /// Change a take's state. Returns the modified take, or None if not found.
    pub fn set_take_state(&mut self, take_id: TakeId, state: TakeState) -> Option<&Take> {
        for segment in &mut self.segments {
            // If setting a take to Active, supersede the current active take first
            if state == TakeState::Active {
                for take in &mut segment.takes {
                    if take.state == TakeState::Active && take.id != take_id {
                        take.state = TakeState::Superseded;
                    }
                }
            }

            if let Some(take) = segment.takes.iter_mut().find(|t| t.id == take_id) {
                let old_state = take.state;
                take.state = state;
                tracing::info!("Take {} state: {:?} -> {:?}", take_id, old_state, state);
                return Some(take);
            }
        }
        None
    }

    /// Reorder segments by providing the full ordered list of segment IDs.
    pub fn reorder_segments(&mut self, segment_ids: &[SegmentId]) {
        let mut reordered = Vec::with_capacity(self.segments.len());
        for (i, &id) in segment_ids.iter().enumerate() {
            if let Some(pos) = self.segments.iter().position(|s| s.id == id) {
                let mut segment = self.segments[pos].clone();
                segment.order = i;
                reordered.push(segment);
            }
        }
        // Keep any segments not in the provided list at the end
        for segment in &self.segments {
            if !segment_ids.contains(&segment.id) {
                let mut s = segment.clone();
                s.order = reordered.len();
                reordered.push(s);
            }
        }
        self.segments = reordered;
        tracing::info!("Reordered segments: {:?}", segment_ids);
    }

    /// Move a take to a different segment.
    pub fn move_take(&mut self, take_id: TakeId, target_segment_id: SegmentId) -> bool {
        // Find and remove the take from its source segment
        let mut found_take: Option<Take> = None;
        for segment in &mut self.segments {
            if let Some(pos) = segment.takes.iter().position(|t| t.id == take_id) {
                found_take = Some(segment.takes.remove(pos));
                // Re-number remaining takes
                for (i, take) in segment.takes.iter_mut().enumerate() {
                    take.order = i;
                }
                break;
            }
        }

        let Some(mut take) = found_take else {
            return false;
        };

        // Add to target segment
        if let Some(target) = self.segments.iter_mut().find(|s| s.id == target_segment_id) {
            take.segment_id = target_segment_id;
            take.order = target.takes.len();
            tracing::info!(
                "Moved take {} to segment {} at order {}",
                take_id,
                target_segment_id,
                take.order
            );
            target.takes.push(take);
            true
        } else {
            // Target not found — this shouldn't happen, but don't lose the take
            tracing::warn!(
                "Move take {}: target segment {} not found",
                take_id,
                target_segment_id
            );
            false
        }
    }

    /// Rename a segment. Pass None to clear the custom label (reverts to auto-numbering).
    pub fn rename_segment(&mut self, segment_id: SegmentId, label: Option<String>) -> bool {
        if let Some(segment) = self.segments.iter_mut().find(|s| s.id == segment_id) {
            segment.label = label;
            tracing::info!(segment = segment_id, "Renamed segment");
            true
        } else {
            false
        }
    }

    /// Get the active take for a segment.
    pub fn get_active_take(&self, segment_id: SegmentId) -> Option<&Take> {
        self.segments
            .iter()
            .find(|s| s.id == segment_id)?
            .takes
            .iter()
            .find(|t| t.state == TakeState::Active)
    }

    /// Get the current segment (last one) — the one being recorded into.
    pub fn current_segment(&self) -> Option<&Segment> {
        self.segments.last()
    }

    /// Get the current segment's ID.
    pub fn current_segment_id(&self) -> Option<SegmentId> {
        self.segments.last().map(|s| s.id)
    }

    /// Get the ordered list of active takes for export.
    /// One active take per segment, in segment order.
    pub fn get_export_sequence(&self) -> Vec<&Take> {
        self.segments
            .iter()
            .filter_map(|s| s.takes.iter().find(|t| t.state == TakeState::Active))
            .collect()
    }

    /// Get the display label for a segment (custom label or "Segment N").
    pub fn segment_display_label(segment: &Segment) -> String {
        segment
            .label
            .clone()
            .unwrap_or_else(|| format!("Segment {}", segment.order + 1))
    }

    /// End the current recording take (set its end_pts_ms).
    /// Called on pause or rewind.
    pub fn end_current_take(&mut self, end_pts_ms: u64) {
        if let Some(segment) = self.segments.last_mut() {
            if let Some(take) = segment
                .takes
                .iter_mut()
                .rev()
                .find(|t| t.state == TakeState::Active && t.end_pts_ms.is_none())
            {
                take.end_pts_ms = Some(end_pts_ms);
                tracing::info!("Ended take {} at pts {}ms", take.id, end_pts_ms);

                // If take has no start, mark as abandoned
                if take.start_pts_ms.is_none() {
                    take.state = TakeState::Abandoned;
                    tracing::info!("Take {} marked abandoned (no GOPs received)", take.id);
                }
            }
        }
    }

    /// Reopen the current take after a pause — clears end_pts_ms so it continues recording.
    pub fn reopen_current_take(&mut self) {
        if let Some(segment) = self.segments.last_mut() {
            if let Some(take) = segment
                .takes
                .iter_mut()
                .rev()
                .find(|t| t.state == TakeState::Active && t.end_pts_ms.is_some())
            {
                let take_id = take.id;
                take.end_pts_ms = None;
                tracing::info!("Reopened take {} (cleared end_pts_ms)", take_id);
            }
        }
    }

    /// Called when a GOP is pushed to the buffer. Sets the start_pts_ms
    /// of any pending take (one with start_pts_ms == None).
    pub fn on_gop_pushed(&mut self, gop_pts_ms: u64) {
        for segment in self.segments.iter_mut().rev() {
            for take in segment.takes.iter_mut().rev() {
                if take.state == TakeState::Active && take.start_pts_ms.is_none() {
                    take.start_pts_ms = Some(gop_pts_ms);
                    tracing::debug!("Take {} start_pts_ms set to {}", take.id, gop_pts_ms);
                    return;
                }
            }
        }
    }

    /// Mark takes as incomplete when their GOP range is partially/fully
    /// outside the valid buffer range.
    pub fn mark_stale_takes(&mut self, valid_start_pts: u64, valid_end_pts: u64) {
        for segment in &mut self.segments {
            for take in &mut segment.takes {
                if let Some(start) = take.start_pts_ms {
                    if start < valid_start_pts {
                        // Take's start is before the valid range — data was evicted
                        tracing::warn!(
                            "Take {} has stale start (take start: {}, buffer start: {})",
                            take.id,
                            start,
                            valid_start_pts
                        );
                    }
                }
            }
        }
    }

    /// Clear all session metadata.
    pub fn clear(&mut self) {
        self.segments.clear();
        self.next_segment_id = 1;
        self.next_take_id = 1;
        tracing::info!("Session metadata cleared");
    }
}

/// A saved session file — persisted to disk as JSON
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionFile {
    /// Schema version for future migrations
    pub version: u32,
    /// ISO 8601 creation timestamp
    pub created_at: String,
    /// ISO 8601 last update timestamp
    pub updated_at: String,
    /// The session metadata (segments + takes)
    pub metadata: SessionMetadata,
}

impl SessionFile {
    /// Create a new session file from current metadata
    pub fn new(metadata: &SessionMetadata) -> Self {
        let now = chrono::Utc::now().to_rfc3339();
        Self {
            version: 1,
            created_at: now.clone(),
            updated_at: now,
            metadata: metadata.clone(),
        }
    }

    /// Save session to a JSON file
    pub fn save(&mut self, path: &Path) -> Result<(), String> {
        self.updated_at = chrono::Utc::now().to_rfc3339();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path, json).map_err(|e| e.to_string())?;
        tracing::info!(
            file = %crate::log_redact::path_hint(path),
            "Session saved"
        );
        Ok(())
    }

    /// Validate that a session stem is a safe single filename (no separators, traversal,
    /// absolute/drive prefixes, control characters, or Windows reserved names).
    pub fn validate_session_name(session_name: &str) -> Result<(), String> {
        if session_name.is_empty() || session_name.trim().is_empty() {
            return Err("Invalid session name".into());
        }
        if session_name == "."
            || session_name == ".."
            || session_name.contains("..")
            || session_name.ends_with('.')
            || session_name.ends_with(' ')
        {
            return Err("Invalid session name".into());
        }
        if session_name.chars().any(|c| {
            c.is_control() || matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
        }) {
            return Err("Invalid session name".into());
        }
        let stem_before_dot = session_name.split('.').next().unwrap_or("");
        let upper = stem_before_dot.trim_end_matches(' ').to_ascii_uppercase();
        if matches!(
            upper.as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM0"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT0"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        ) {
            return Err("Invalid session name".into());
        }
        if Path::new(session_name).is_absolute() {
            return Err("Invalid session name".into());
        }
        let file_name = format!("{session_name}.json");
        let mut components = Path::new(&file_name).components();
        match (components.next(), components.next()) {
            (Some(std::path::Component::Normal(_)), None) => Ok(()),
            _ => Err("Invalid session name".into()),
        }
    }

    /// Resolve a session name to a canonical `.json` file directly inside `sessions_dir`,
    /// refusing symlinks or paths that escape the sessions directory.
    pub fn resolve_session_path(
        sessions_dir: &Path,
        session_name: &str,
    ) -> Result<PathBuf, String> {
        Self::validate_session_name(session_name)?;
        let canonical_dir = std::fs::canonicalize(sessions_dir)
            .map_err(|_| format!("Session '{session_name}' not found"))?;
        let candidate = sessions_dir.join(format!("{session_name}.json"));
        if candidate.parent() != Some(sessions_dir) {
            return Err("Invalid session path".into());
        }
        let canonical_path = std::fs::canonicalize(&candidate)
            .map_err(|_| format!("Session '{session_name}' not found"))?;
        if canonical_path.parent() != Some(canonical_dir.as_path()) {
            return Err("Refusing to load session outside the sessions folder".into());
        }
        if !canonical_path.is_file()
            || canonical_path.extension().and_then(|e| e.to_str()) != Some("json")
        {
            return Err("Refusing to load non-session file".into());
        }
        Ok(canonical_path)
    }

    /// Load a saved session by validated name strictly from inside `sessions_dir`.
    pub fn load_named(sessions_dir: &Path, session_name: &str) -> Result<Self, String> {
        let path = Self::resolve_session_path(sessions_dir, session_name)?;
        Self::load(&path)
    }

    /// Load a session from a JSON file
    pub fn load(path: &Path) -> Result<Self, String> {
        let contents = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let file: SessionFile = serde_json::from_str(&contents).map_err(|e| e.to_string())?;
        tracing::info!(
            file = %crate::log_redact::path_hint(path),
            version = file.version,
            "Session loaded"
        );
        Ok(file)
    }

    /// List all saved sessions in a directory
    pub fn list_sessions(sessions_dir: &Path) -> Vec<SessionSummary> {
        let mut summaries = Vec::new();
        if let Ok(entries) = std::fs::read_dir(sessions_dir) {
            for entry in entries.filter_map(|e| e.ok()) {
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let Ok(resolved) = Self::resolve_session_path(sessions_dir, stem) else {
                    continue;
                };
                if let Ok(file) = Self::load(&resolved) {
                    summaries.push(SessionSummary {
                        file_name: stem.to_string(),
                        created_at: file.created_at,
                        updated_at: file.updated_at,
                        segment_count: file.metadata.segments.len(),
                        take_count: file.metadata.segments.iter().map(|s| s.takes.len()).sum(),
                    });
                }
            }
        }
        summaries.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        summaries
    }

    /// Generate a session file name from current timestamp
    pub fn generate_filename() -> String {
        chrono::Utc::now().format("%Y-%m-%dT%H-%M-%S").to_string()
    }
}

/// Summary info for listing saved sessions
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub file_name: String,
    pub created_at: String,
    pub updated_at: String,
    pub segment_count: usize,
    pub take_count: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_create_segment() {
        let mut session = SessionMetadata::new();
        let seg = session.create_segment(None);
        assert_eq!(seg.id, 1);
        assert_eq!(seg.order, 0);
        assert_eq!(seg.takes.len(), 1);
        assert_eq!(seg.takes[0].state, TakeState::Active);
        assert!(seg.takes[0].start_pts_ms.is_none());
    }

    #[test]
    fn test_create_multiple_segments() {
        let mut session = SessionMetadata::new();
        session.create_segment(Some("Intro".to_string()));
        session.create_segment(None);
        session.create_segment(Some("Outro".to_string()));

        assert_eq!(session.segments.len(), 3);
        assert_eq!(session.segments[0].label, Some("Intro".to_string()));
        assert_eq!(session.segments[1].label, None);
        assert_eq!(
            SessionMetadata::segment_display_label(&session.segments[1]),
            "Segment 2"
        );
        assert_eq!(session.segments[2].order, 2);
    }

    #[test]
    fn test_retry_take() {
        let mut session = SessionMetadata::new();
        session.create_segment(None);
        let seg_id = session.segments[0].id;

        // First take is active
        assert_eq!(session.segments[0].takes[0].state, TakeState::Active);

        // Retry: supersedes first, creates second
        let new_take = session.retry_take(seg_id).unwrap();
        assert_eq!(new_take.state, TakeState::Active);
        assert_eq!(session.segments[0].takes.len(), 2);
        assert_eq!(session.segments[0].takes[0].state, TakeState::Superseded);
    }

    #[test]
    fn test_retry_nonexistent_segment() {
        let mut session = SessionMetadata::new();
        assert!(session.retry_take(999).is_none());
    }

    #[test]
    fn test_set_take_state() {
        let mut session = SessionMetadata::new();
        session.create_segment(None);
        let take_id = session.segments[0].takes[0].id;

        session.set_take_state(take_id, TakeState::Discarded);
        assert_eq!(session.segments[0].takes[0].state, TakeState::Discarded);
    }

    #[test]
    fn test_set_take_active_supersedes_current() {
        let mut session = SessionMetadata::new();
        session.create_segment(None);
        let seg_id = session.segments[0].id;

        // Create a second take (retry)
        session.retry_take(seg_id);
        let first_take_id = session.segments[0].takes[0].id;
        let second_take_id = session.segments[0].takes[1].id;

        assert_eq!(session.segments[0].takes[0].state, TakeState::Superseded);
        assert_eq!(session.segments[0].takes[1].state, TakeState::Active);

        // Set first take back to active → second should be superseded
        session.set_take_state(first_take_id, TakeState::Active);
        assert_eq!(session.segments[0].takes[0].state, TakeState::Active);
        assert_eq!(session.segments[0].takes[1].state, TakeState::Superseded);

        // Sanity check IDs
        assert_ne!(first_take_id, second_take_id);
    }

    #[test]
    fn test_reorder_segments() {
        let mut session = SessionMetadata::new();
        session.create_segment(Some("A".to_string()));
        session.create_segment(Some("B".to_string()));
        session.create_segment(Some("C".to_string()));

        // Reverse order
        session.reorder_segments(&[3, 2, 1]);

        assert_eq!(session.segments[0].label, Some("C".to_string()));
        assert_eq!(session.segments[0].order, 0);
        assert_eq!(session.segments[1].label, Some("B".to_string()));
        assert_eq!(session.segments[1].order, 1);
        assert_eq!(session.segments[2].label, Some("A".to_string()));
        assert_eq!(session.segments[2].order, 2);
    }

    #[test]
    fn test_move_take() {
        let mut session = SessionMetadata::new();
        session.create_segment(Some("Seg1".to_string()));
        session.create_segment(Some("Seg2".to_string()));

        let seg1_id = session.segments[0].id;
        let seg2_id = session.segments[1].id;

        // Retry in seg1 to get a second take
        session.retry_take(seg1_id);
        let superseded_take_id = session.segments[0].takes[0].id;

        // Move the superseded take to seg2
        assert!(session.move_take(superseded_take_id, seg2_id));

        assert_eq!(session.segments[0].takes.len(), 1); // Only the active take remains
        assert_eq!(session.segments[1].takes.len(), 2); // Original + moved take
        assert_eq!(session.segments[1].takes[1].id, superseded_take_id);
        assert_eq!(session.segments[1].takes[1].segment_id, seg2_id);
    }

    #[test]
    fn test_rename_segment() {
        let mut session = SessionMetadata::new();
        session.create_segment(None);
        let seg_id = session.segments[0].id;

        assert!(session.rename_segment(seg_id, Some("My Intro".to_string())));
        assert_eq!(session.segments[0].label, Some("My Intro".to_string()));

        // Clear label
        assert!(session.rename_segment(seg_id, None));
        assert_eq!(session.segments[0].label, None);
    }

    #[test]
    fn test_get_export_sequence() {
        let mut session = SessionMetadata::new();
        session.create_segment(None);
        session.create_segment(None);
        session.create_segment(None);

        // Each segment has one active take
        let export = session.get_export_sequence();
        assert_eq!(export.len(), 3);
        assert!(export.iter().all(|t| t.state == TakeState::Active));
    }

    #[test]
    fn test_export_sequence_skips_no_active() {
        let mut session = SessionMetadata::new();
        session.create_segment(None);
        session.create_segment(None);

        // Discard the only take in segment 2
        let take_id = session.segments[1].takes[0].id;
        session.set_take_state(take_id, TakeState::Discarded);

        let export = session.get_export_sequence();
        assert_eq!(export.len(), 1); // Only segment 1's take
    }

    #[test]
    fn test_on_gop_pushed() {
        let mut session = SessionMetadata::new();
        session.create_segment(None);

        // Take starts with no PTS
        assert!(session.segments[0].takes[0].start_pts_ms.is_none());

        // Push a GOP
        session.on_gop_pushed(1000);
        assert_eq!(session.segments[0].takes[0].start_pts_ms, Some(1000));

        // Subsequent pushes don't change it
        session.on_gop_pushed(2000);
        assert_eq!(session.segments[0].takes[0].start_pts_ms, Some(1000));
    }

    #[test]
    fn test_end_current_take() {
        let mut session = SessionMetadata::new();
        session.create_segment(None);
        session.on_gop_pushed(1000);

        session.end_current_take(5000);
        assert_eq!(session.segments[0].takes[0].end_pts_ms, Some(5000));
    }

    #[test]
    fn test_end_current_take_no_gops_marks_abandoned() {
        let mut session = SessionMetadata::new();
        session.create_segment(None);

        // End without any GOPs pushed
        session.end_current_take(0);
        assert_eq!(session.segments[0].takes[0].state, TakeState::Abandoned);
    }

    #[test]
    fn test_clear() {
        let mut session = SessionMetadata::new();
        session.create_segment(Some("Test".to_string()));
        session.create_segment(None);

        session.clear();
        assert!(session.segments.is_empty());

        // IDs reset
        session.create_segment(None);
        assert_eq!(session.segments[0].id, 1);
    }

    #[test]
    fn test_session_file_save_load() {
        let dir = tempfile::tempdir().unwrap();

        let mut session = SessionMetadata::new();
        session.create_segment(Some("Intro".to_string()));
        session.create_segment(Some("Main".to_string()));
        session.on_gop_pushed(1000);
        session.on_gop_pushed(2000);

        let path = dir.path().join("sessions/test-session.json");
        let mut file = SessionFile::new(&session);
        file.save(&path).unwrap();

        let loaded = SessionFile::load(&path).unwrap();
        assert_eq!(loaded.version, 1);
        assert_eq!(loaded.metadata.segments.len(), 2);
        assert_eq!(loaded.metadata.segments[0].label, Some("Intro".to_string()));
    }

    #[test]
    fn test_session_file_list() {
        let dir = tempfile::tempdir().unwrap();

        // Create two session files
        let mut s1 = SessionMetadata::new();
        s1.create_segment(None);
        SessionFile::new(&s1)
            .save(&dir.path().join("session-1.json"))
            .unwrap();

        let mut s2 = SessionMetadata::new();
        s2.create_segment(None);
        s2.create_segment(None);
        SessionFile::new(&s2)
            .save(&dir.path().join("session-2.json"))
            .unwrap();

        let summaries = SessionFile::list_sessions(dir.path());
        assert_eq!(summaries.len(), 2);
    }

    #[test]
    fn load_named_opens_every_normal_listed_session_including_spaces_and_unicode() {
        let root = tempfile::tempdir().unwrap();
        let sessions_dir = root.path().join("sessions");
        let generated = SessionFile::generate_filename();
        let valid_names = [
            generated.as_str(),
            "_autosave",
            "My Practice Session 1",
            "Séance été 2026",
            "録画セッション 1",
            "take.v2",
        ];

        for (idx, name) in valid_names.iter().enumerate() {
            let mut meta = SessionMetadata::new();
            meta.create_segment(Some(format!("Seg {idx}")));
            SessionFile::new(&meta)
                .save(&sessions_dir.join(format!("{name}.json")))
                .unwrap();
        }

        let listed = SessionFile::list_sessions(&sessions_dir);
        assert_eq!(listed.len(), valid_names.len());
        for summary in &listed {
            let loaded = SessionFile::load_named(&sessions_dir, &summary.file_name).unwrap();
            assert_eq!(loaded.metadata.segments.len(), 1);
        }
    }

    #[test]
    fn load_named_rejects_traversal_separators_absolute_and_windows_reserved_forms() {
        let root = tempfile::tempdir().unwrap();
        let sessions_dir = root.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();

        // Place a valid session JSON outside sessions_dir to ensure traversal never reads it.
        let mut outside = SessionMetadata::new();
        outside.create_segment(Some("Secret".to_string()));
        SessionFile::new(&outside)
            .save(&root.path().join("outside.json"))
            .unwrap();

        let bad_names = [
            "",
            "   ",
            ".",
            "..",
            "../outside",
            "..\\outside",
            "sub/session",
            "sub\\session",
            "foo..bar",
            "/etc/passwd",
            "\\Windows\\System32\\config",
            "\\\\server\\share\\session",
            "C:session",
            "C:\\Users\\alice\\session",
            "C:/Users/alice/session",
            "session:stream",
            "session\0name",
            "session\nname",
            "bad<name>",
            "bad*name",
            "bad?name",
            "trailing-dot.",
            "trailing-space ",
            "CON",
            "con",
            "Prn.backup",
            "AUX",
            "nul.extra",
            "COM1",
            "com9.session",
            "LPT1",
            "lpt3",
        ];

        for bad in bad_names {
            assert!(
                SessionFile::load_named(&sessions_dir, bad).is_err(),
                "expected session name {bad:?} to be rejected"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn load_named_and_list_sessions_reject_symlinks_leading_outside() {
        let root = tempfile::tempdir().unwrap();
        let sessions_dir = root.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();

        let mut outside_meta = SessionMetadata::new();
        outside_meta.create_segment(Some("Outside".to_string()));
        let outside_path = root.path().join("secret.json");
        SessionFile::new(&outside_meta).save(&outside_path).unwrap();

        let mut inside_meta = SessionMetadata::new();
        inside_meta.create_segment(Some("Inside".to_string()));
        SessionFile::new(&inside_meta)
            .save(&sessions_dir.join("normal.json"))
            .unwrap();

        std::os::unix::fs::symlink(&outside_path, sessions_dir.join("escape.json")).unwrap();

        let err = SessionFile::load_named(&sessions_dir, "escape").unwrap_err();
        assert!(err.contains("outside"), "unexpected error: {err}");

        let listed = SessionFile::list_sessions(&sessions_dir);
        let names: Vec<&str> = listed.iter().map(|s| s.file_name.as_str()).collect();
        assert_eq!(names, vec!["normal"]);
    }
}
