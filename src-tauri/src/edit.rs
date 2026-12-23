//! Edit Decision List (EDL) — Non-destructive editing layer
//!
//! Tracks which segments are excluded/included without modifying the raw buffer.
//! Provides full undo/redo history.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Stable segment identifier — PTS in milliseconds.
/// VecDeque indices shift on eviction, but PTS never changes.
pub type GopId = u64;

/// A single editing operation (stored in the history stack)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum EditOp {
    /// Exclude segments (soft delete)
    Exclude { gop_ids: Vec<GopId> },
    /// Re-include previously excluded segments
    Include { gop_ids: Vec<GopId> },
    /// Truncation rewind — destructive, removes segments after a point.
    /// Stored in history so it can be displayed, but NOT undoable
    /// (the buffer data is gone).
    TruncateAfter { keep_until_gop_id: GopId },
}

/// The full editing state with undo/redo history
pub struct EditState {
    /// Set of currently excluded segment IDs
    excluded: HashSet<GopId>,
    /// Undo stack: past operations (newest on top)
    undo_stack: Vec<EditOp>,
    /// Redo stack: undone operations (cleared on new edit)
    redo_stack: Vec<EditOp>,
}

/// Serializable snapshot of edit state for the frontend
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditStateInfo {
    pub excluded_ids: Vec<GopId>,
    pub excluded_count: usize,
    pub undo_available: usize,
    pub redo_available: usize,
}

/// Result of an edit operation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditResult {
    pub excluded_count: usize,
    pub undo_available: usize,
    pub redo_available: usize,
}

impl EditState {
    pub fn new() -> Self {
        Self {
            excluded: HashSet::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    /// Get a snapshot of the current state for the frontend
    pub fn info(&self) -> EditStateInfo {
        let mut excluded_ids: Vec<GopId> = self.excluded.iter().copied().collect();
        excluded_ids.sort_unstable();
        EditStateInfo {
            excluded_count: self.excluded.len(),
            excluded_ids,
            undo_available: self.undo_stack.len(),
            redo_available: self.redo_stack.len(),
        }
    }

    /// Get a result summary (used after mutations)
    fn result(&self) -> EditResult {
        EditResult {
            excluded_count: self.excluded.len(),
            undo_available: self.undo_stack.len(),
            redo_available: self.redo_stack.len(),
        }
    }

    /// Check if a segment is excluded
    pub fn is_excluded(&self, gop_id: GopId) -> bool {
        self.excluded.contains(&gop_id)
    }

    /// Exclude segments by their PTS IDs. Only excludes segments that aren't already excluded.
    pub fn exclude(&mut self, gop_ids: Vec<GopId>) -> EditResult {
        // Filter to only IDs that aren't already excluded
        let newly_excluded: Vec<GopId> = gop_ids
            .into_iter()
            .filter(|id| !self.excluded.contains(id))
            .collect();

        if newly_excluded.is_empty() {
            return self.result();
        }

        for &id in &newly_excluded {
            self.excluded.insert(id);
        }

        self.undo_stack.push(EditOp::Exclude {
            gop_ids: newly_excluded,
        });
        self.redo_stack.clear();

        tracing::info!(
            "Excluded {} segments, total excluded: {}",
            self.undo_stack
                .last()
                .map(|op| match op {
                    EditOp::Exclude { gop_ids } => gop_ids.len(),
                    _ => 0,
                })
                .unwrap_or(0),
            self.excluded.len()
        );

        self.result()
    }

    /// Re-include previously excluded segments.
    pub fn include(&mut self, gop_ids: Vec<GopId>) -> EditResult {
        // Filter to only IDs that are actually excluded
        let newly_included: Vec<GopId> = gop_ids
            .into_iter()
            .filter(|id| self.excluded.contains(id))
            .collect();

        if newly_included.is_empty() {
            return self.result();
        }

        for &id in &newly_included {
            self.excluded.remove(&id);
        }

        self.undo_stack.push(EditOp::Include {
            gop_ids: newly_included,
        });
        self.redo_stack.clear();

        tracing::info!(
            "Included {} segments, total excluded: {}",
            self.undo_stack
                .last()
                .map(|op| match op {
                    EditOp::Include { gop_ids } => gop_ids.len(),
                    _ => 0,
                })
                .unwrap_or(0),
            self.excluded.len()
        );

        self.result()
    }

    /// Undo the last edit operation. Returns None if nothing to undo.
    pub fn undo(&mut self) -> Option<EditResult> {
        let op = self.undo_stack.pop()?;

        match &op {
            EditOp::Exclude { gop_ids } => {
                // Undo exclude = re-include
                for id in gop_ids {
                    self.excluded.remove(id);
                }
            }
            EditOp::Include { gop_ids } => {
                // Undo include = re-exclude
                for id in gop_ids {
                    self.excluded.insert(*id);
                }
            }
            EditOp::TruncateAfter { .. } => {
                // Truncation is destructive — can't undo (data is gone)
                // Push it back and return None
                self.undo_stack.push(op);
                tracing::warn!("Cannot undo truncation — buffer data was permanently removed");
                return None;
            }
        }

        tracing::info!(
            "Undo: {:?}, excluded now: {}",
            match &op {
                EditOp::Exclude { gop_ids } => format!("un-exclude {} segments", gop_ids.len()),
                EditOp::Include { gop_ids } => format!("un-include {} segments", gop_ids.len()),
                EditOp::TruncateAfter { .. } => "truncate (blocked)".to_string(),
            },
            self.excluded.len()
        );

        self.redo_stack.push(op);
        Some(self.result())
    }

    /// Redo the last undone operation. Returns None if nothing to redo.
    pub fn redo(&mut self) -> Option<EditResult> {
        let op = self.redo_stack.pop()?;

        match &op {
            EditOp::Exclude { gop_ids } => {
                for id in gop_ids {
                    self.excluded.insert(*id);
                }
            }
            EditOp::Include { gop_ids } => {
                for id in gop_ids {
                    self.excluded.remove(id);
                }
            }
            EditOp::TruncateAfter { .. } => {
                // Should not appear in redo stack, but handle gracefully
                self.redo_stack.push(op);
                return None;
            }
        }

        tracing::info!(
            "Redo: {:?}, excluded now: {}",
            match &op {
                EditOp::Exclude { gop_ids } => format!("re-exclude {} segments", gop_ids.len()),
                EditOp::Include { gop_ids } => format!("re-include {} segments", gop_ids.len()),
                EditOp::TruncateAfter { .. } => "truncate (blocked)".to_string(),
            },
            self.excluded.len()
        );

        self.undo_stack.push(op);
        Some(self.result())
    }

    /// Record a truncation in history (not undoable, but tracked)
    pub fn record_truncation(&mut self, keep_until_gop_id: GopId) {
        // Remove any excluded IDs that no longer exist in the buffer
        // (they were truncated away)
        // The caller should provide which IDs remain valid
        self.undo_stack
            .push(EditOp::TruncateAfter { keep_until_gop_id });
        self.redo_stack.clear();
    }

    /// Remove excluded IDs that are no longer in the buffer
    /// (called after rewind/truncation when segments are permanently removed)
    pub fn cleanup_stale_ids(&mut self, valid_ids: &HashSet<GopId>) {
        let before = self.excluded.len();
        self.excluded.retain(|id| valid_ids.contains(id));
        let removed = before - self.excluded.len();
        if removed > 0 {
            tracing::info!("Cleaned up {} stale excluded IDs", removed);
        }
    }

    /// Get the set of excluded IDs (for export filtering)
    pub fn excluded_set(&self) -> &HashSet<GopId> {
        &self.excluded
    }

    /// Clear all editing state
    pub fn clear(&mut self) {
        let had_state =
            !self.excluded.is_empty() || !self.undo_stack.is_empty() || !self.redo_stack.is_empty();
        self.excluded.clear();
        self.undo_stack.clear();
        self.redo_stack.clear();
        if had_state {
            tracing::info!("Edit state cleared");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_exclude_and_info() {
        let mut state = EditState::new();

        let result = state.exclude(vec![100, 200, 300]);
        assert_eq!(result.excluded_count, 3);
        assert_eq!(result.undo_available, 1);
        assert_eq!(result.redo_available, 0);

        assert!(state.is_excluded(100));
        assert!(state.is_excluded(200));
        assert!(!state.is_excluded(999));
    }

    #[test]
    fn test_exclude_idempotent() {
        let mut state = EditState::new();

        state.exclude(vec![100, 200]);
        // Excluding same IDs again should be a no-op (no new undo entry)
        let result = state.exclude(vec![100, 200]);
        assert_eq!(result.excluded_count, 2);
        assert_eq!(result.undo_available, 1); // Only one undo entry
    }

    #[test]
    fn test_exclude_partial_overlap() {
        let mut state = EditState::new();

        state.exclude(vec![100, 200]);
        let result = state.exclude(vec![200, 300]); // 200 already excluded
        assert_eq!(result.excluded_count, 3);
        assert_eq!(result.undo_available, 2); // Two undo entries
    }

    #[test]
    fn test_include() {
        let mut state = EditState::new();

        state.exclude(vec![100, 200, 300]);
        let result = state.include(vec![200]);
        assert_eq!(result.excluded_count, 2);
        assert!(!state.is_excluded(200));
        assert!(state.is_excluded(100));
    }

    #[test]
    fn test_undo_exclude() {
        let mut state = EditState::new();

        state.exclude(vec![100, 200]);
        assert_eq!(state.info().excluded_count, 2);

        let result = state.undo().unwrap();
        assert_eq!(result.excluded_count, 0);
        assert_eq!(result.undo_available, 0);
        assert_eq!(result.redo_available, 1);
    }

    #[test]
    fn test_undo_include() {
        let mut state = EditState::new();

        state.exclude(vec![100, 200, 300]);
        state.include(vec![200]);
        assert_eq!(state.info().excluded_count, 2);

        // Undo the include → 200 should be excluded again
        let result = state.undo().unwrap();
        assert_eq!(result.excluded_count, 3);
        assert!(state.is_excluded(200));
    }

    #[test]
    fn test_redo() {
        let mut state = EditState::new();

        state.exclude(vec![100, 200]);
        state.undo();
        assert_eq!(state.info().excluded_count, 0);

        let result = state.redo().unwrap();
        assert_eq!(result.excluded_count, 2);
        assert_eq!(result.redo_available, 0);
    }

    #[test]
    fn test_redo_cleared_on_new_edit() {
        let mut state = EditState::new();

        state.exclude(vec![100]);
        state.undo();
        assert_eq!(state.info().redo_available, 1);

        // New edit should clear redo stack
        state.exclude(vec![200]);
        assert_eq!(state.info().redo_available, 0);
    }

    #[test]
    fn test_undo_empty() {
        let mut state = EditState::new();
        assert!(state.undo().is_none());
    }

    #[test]
    fn test_redo_empty() {
        let mut state = EditState::new();
        assert!(state.redo().is_none());
    }

    #[test]
    fn test_full_undo_redo_chain() {
        let mut state = EditState::new();

        // Build up history
        state.exclude(vec![100, 200]);
        state.exclude(vec![300]);
        state.include(vec![100]);
        assert_eq!(state.info().excluded_count, 2); // 200, 300

        // Undo include → 100 back to excluded
        state.undo();
        assert_eq!(state.info().excluded_count, 3);

        // Undo second exclude → 300 back to included
        state.undo();
        assert_eq!(state.info().excluded_count, 2); // 100, 200

        // Undo first exclude → all included
        state.undo();
        assert_eq!(state.info().excluded_count, 0);

        // Redo all three
        state.redo(); // exclude 100, 200
        assert_eq!(state.info().excluded_count, 2);
        state.redo(); // exclude 300
        assert_eq!(state.info().excluded_count, 3);
        state.redo(); // include 100
        assert_eq!(state.info().excluded_count, 2);

        // No more redo
        assert!(state.redo().is_none());
    }

    #[test]
    fn test_cleanup_stale_ids() {
        let mut state = EditState::new();

        state.exclude(vec![100, 200, 300, 400]);

        // Simulate buffer truncation — only 100 and 200 remain
        let valid: HashSet<GopId> = [100, 200].into_iter().collect();
        state.cleanup_stale_ids(&valid);

        assert_eq!(state.info().excluded_count, 2);
        assert!(state.is_excluded(100));
        assert!(state.is_excluded(200));
        assert!(!state.is_excluded(300));
        assert!(!state.is_excluded(400));
    }

    #[test]
    fn test_clear() {
        let mut state = EditState::new();

        state.exclude(vec![100, 200]);
        state.undo();
        state.clear();

        assert_eq!(state.info().excluded_count, 0);
        assert_eq!(state.info().undo_available, 0);
        assert_eq!(state.info().redo_available, 0);
    }

    #[test]
    fn test_info_sorted() {
        let mut state = EditState::new();
        state.exclude(vec![300, 100, 200]);
        let info = state.info();
        assert_eq!(info.excluded_ids, vec![100, 200, 300]);
    }
}
