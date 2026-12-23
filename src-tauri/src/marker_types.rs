//! Legacy marker type taxonomy.
//!
//! Configurable marker types defining appearance and behavior (name, icon, color, and the
//! action executed when pressed).
//!
//! # Legacy module: do not add variants here
//!
//! This module's `MarkerBehavior` is separate from the canonical `crate::types::MarkerBehavior`.
//! It powers only `commands::execute_marker` for the legacy `segment.rs`/`Session` model
//! (`?ui=legacy`). Current project commands use `project_commands::execute_marker_behavior_impl`
//! and `project_execute_marker`, which dispatch `crate::types::MarkerBehavior` onto the same
//! pure `_impl` mutations as other project verbs.
//!
//! This enum is kept separate rather than aliased to `crate::types::MarkerBehavior` because
//! `AppState.settings.marker_types` is persisted in `settings.json` under this serde shape
//! (`#[serde(tag = "type")]`, `SetTakeState { state: String }`, `CreateSegment { label }`).
//! Changing its wire format without a settings migration would break loading existing
//! `settings.json` files. Removing this module requires migrating `settings.json`, routing
//! `commands::execute_marker` onto the canonical `Project` model, and retiring legacy callers.

use serde::{Deserialize, Serialize};

/// What happens when a marker of this type is created.
/// These are the primitive operations — complex workflows
/// will be composed by chaining primitives (future v2).
///
/// LEGACY — see the module doc comment. Do not add variants here; add them to
/// `crate::types::MarkerBehavior` instead.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type")]
pub enum MarkerBehavior {
    /// Pure timestamp marker — no side effects
    None,
    /// End current segment, start a new one
    CreateSegment {
        #[serde(default)]
        label: Option<String>,
    },
    /// Supersede current take, start new take in same segment
    RetryTake,
    /// Change the current take's state
    SetTakeState { state: String },
    /// Set label on current segment
    LabelSegment { label: String },
}

/// A user-configurable marker type template
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarkerType {
    /// Unique identifier (e.g., "new-segment", "retry", "highlight", "custom-1")
    pub id: String,
    /// Display name shown on the button
    pub name: String,
    /// Emoji or icon string (e.g., "＋", "↻", "📍")
    pub icon: String,
    /// Color preset name or hex (e.g., "accent", "warning", "#f97316")
    pub color: String,
    /// Optional keyboard shortcut (display string, e.g., "Ctrl+1")
    #[serde(default)]
    pub hotkey: Option<String>,
    /// What happens when this marker is triggered
    pub behavior: MarkerBehavior,
    /// System markers can't be deleted but can be customized
    #[serde(default)]
    pub is_system: bool,
    /// Display order in the Action Bar (lower = first)
    #[serde(default)]
    pub sort_order: u32,
}

/// Result of executing a marker — the marker itself plus any side effects
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecuteMarkerResult {
    pub marker: crate::Marker,
    /// Human-readable descriptions of side effects
    pub side_effects: Vec<String>,
}

/// Returns the default marker types that ship with the app.
/// These map to the primitive sequential content creation workflow.
pub fn default_marker_types() -> Vec<MarkerType> {
    vec![
        MarkerType {
            id: "new-segment".to_string(),
            name: "New Section".to_string(),
            icon: "＋".to_string(),
            color: "accent".to_string(),
            hotkey: None,
            behavior: MarkerBehavior::CreateSegment { label: None },
            is_system: true,
            sort_order: 0,
        },
        MarkerType {
            id: "retry".to_string(),
            name: "Retry Take".to_string(),
            icon: "↻".to_string(),
            color: "warning".to_string(),
            hotkey: None,
            behavior: MarkerBehavior::RetryTake,
            is_system: true,
            sort_order: 1,
        },
        MarkerType {
            id: "bookmark".to_string(),
            name: "Bookmark".to_string(),
            icon: "📍".to_string(),
            color: "neutral".to_string(),
            hotkey: None,
            behavior: MarkerBehavior::None,
            is_system: true,
            sort_order: 2,
        },
        MarkerType {
            id: "highlight".to_string(),
            name: "Highlight".to_string(),
            icon: "⭐".to_string(),
            color: "success".to_string(),
            hotkey: None,
            behavior: MarkerBehavior::None,
            is_system: false,
            sort_order: 3,
        },
        MarkerType {
            id: "good-take".to_string(),
            name: "Good Take".to_string(),
            icon: "✓".to_string(),
            color: "success".to_string(),
            hotkey: None,
            behavior: MarkerBehavior::SetTakeState {
                state: "Active".to_string(),
            },
            is_system: false,
            sort_order: 4,
        },
        MarkerType {
            id: "discard".to_string(),
            name: "Discard".to_string(),
            icon: "✕".to_string(),
            color: "danger".to_string(),
            hotkey: None,
            behavior: MarkerBehavior::SetTakeState {
                state: "Discarded".to_string(),
            },
            is_system: false,
            sort_order: 5,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_marker_types() {
        let types = default_marker_types();
        assert_eq!(types.len(), 6);
        assert_eq!(types[0].id, "new-segment");
        assert_eq!(types[1].id, "retry");
        assert_eq!(types[2].id, "bookmark");
        assert!(types[0].is_system);
        assert!(!types[3].is_system); // highlight
    }

    #[test]
    fn test_serialization_roundtrip() {
        let types = default_marker_types();
        let json = serde_json::to_string_pretty(&types).unwrap();
        let parsed: Vec<MarkerType> = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.len(), 6);
        assert_eq!(parsed[0].id, "new-segment");
        // Verify behavior roundtrip
        match &parsed[0].behavior {
            MarkerBehavior::CreateSegment { label } => assert!(label.is_none()),
            _ => panic!("Expected CreateSegment"),
        }
        match &parsed[1].behavior {
            MarkerBehavior::RetryTake => {}
            _ => panic!("Expected RetryTake"),
        }
    }

    #[test]
    fn test_behavior_variants() {
        let none = MarkerBehavior::None;
        let create = MarkerBehavior::CreateSegment {
            label: Some("Intro".to_string()),
        };
        let retry = MarkerBehavior::RetryTake;
        let state = MarkerBehavior::SetTakeState {
            state: "Discarded".to_string(),
        };
        let label = MarkerBehavior::LabelSegment {
            label: "Chapter 1".to_string(),
        };

        // All should serialize/deserialize correctly
        for behavior in [none, create, retry, state, label] {
            let json = serde_json::to_string(&behavior).unwrap();
            let parsed: MarkerBehavior = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, behavior);
        }
    }
}
