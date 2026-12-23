//! Settings scope resolution: collapses 3-tier `ScopedSettings` (global -> workspace -> project).
//! (global → workspace → project) into effective SettingsValues.
//!
//! Mirrors the TS `effective()` resolver (src/types/primitives.ts) but resolves
//! the WHOLE value at once. Resolution is per top-level group (matching the
//! shallow `Partial<SettingsValues>` semantics): the most-specific tier that
//! provides a group wins; otherwise fall back to defaults.
//!
//! Separate from the legacy `settings.rs` (single-file panel persistence):
//! this is the scoped settings model. Pure, with no Tauri deps, and unit-tested in isolation.

use crate::types::{
    BufferSettings, LayoutSettings, MarkerSettings, ObsSettings, ScopedSettings, SettingsPatch,
    SettingsValues, SplitSettings, ViewportSettings,
};
use std::collections::HashMap;

/// Canonical built-in defaults (mirror src/test-utils/fixtures.ts `defaultSettings`).
pub fn default_settings() -> SettingsValues {
    SettingsValues {
        viewport: ViewportSettings {
            size: "m".into(),
            force_aspect: "auto".into(),
            stats_overlay: true,
        },
        layout: LayoutSettings {
            force2_col: false,
            theme: "dark".into(),
        },
        buffer: BufferSettings {
            size_seconds: 30,
            non_destructive: true,
        },
        markers: MarkerSettings {
            default_color: HashMap::new(),
            custom_types: vec![],
        },
        split: SplitSettings {
            default_note_propagation: "both".into(),
            default_state_propagation: "inherit".into(),
            skip_confirm_modal: false,
        },
        obs: ObsSettings {
            websocket_url: "ws://127.0.0.1:4455".into(),
            websocket_password: None,
            auto_connect: false,
        },
        hotkeys: HashMap::new(),
    }
}

/// Resolve effective settings: project ?? workspace ?? global ?? defaults, per group.
pub fn resolve(s: &ScopedSettings, defaults: &SettingsValues) -> SettingsValues {
    // For each group, walk tiers most-specific first; clone the first present,
    // else the default. `tier.as_ref().and_then(|p| p.GROUP.clone())` yields
    // Some only when that tier supplies that group.
    macro_rules! pick {
        ($group:ident, $default:expr) => {
            s.project
                .as_ref()
                .and_then(|p| p.$group.clone())
                .or_else(|| s.workspace.as_ref().and_then(|w| w.$group.clone()))
                .or_else(|| s.global.as_ref().and_then(|g| g.$group.clone()))
                .unwrap_or_else(|| $default)
        };
    }

    SettingsValues {
        viewport: pick!(viewport, defaults.viewport.clone()),
        layout: pick!(layout, defaults.layout.clone()),
        buffer: pick!(buffer, defaults.buffer.clone()),
        markers: pick!(markers, defaults.markers.clone()),
        split: pick!(split, defaults.split.clone()),
        obs: pick!(obs, defaults.obs.clone()),
        hotkeys: pick!(hotkeys, defaults.hotkeys.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vp(size: &str) -> ViewportSettings {
        ViewportSettings {
            size: size.into(),
            force_aspect: "auto".into(),
            stats_overlay: true,
        }
    }

    #[test]
    fn empty_scoped_yields_defaults() {
        let d = default_settings();
        let eff = resolve(&ScopedSettings::default(), &d);
        assert_eq!(eff.viewport.size, "m");
        assert_eq!(eff.layout.theme, "dark");
        assert_eq!(eff.buffer.size_seconds, 30);
    }

    #[test]
    fn project_overrides_workspace_overrides_global() {
        let d = default_settings();
        let s = ScopedSettings {
            global: Some(SettingsPatch {
                viewport: Some(vp("s")),
                ..Default::default()
            }),
            workspace: Some(SettingsPatch {
                viewport: Some(vp("m")),
                ..Default::default()
            }),
            project: Some(SettingsPatch {
                viewport: Some(vp("l")),
                ..Default::default()
            }),
        };
        assert_eq!(resolve(&s, &d).viewport.size, "l"); // project wins
    }

    #[test]
    fn falls_through_to_lower_tier_when_higher_absent() {
        let d = default_settings();
        // only global sets viewport; project/workspace silent on it
        let s = ScopedSettings {
            global: Some(SettingsPatch {
                viewport: Some(vp("s")),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(resolve(&s, &d).viewport.size, "s"); // global, since others absent
    }

    #[test]
    fn groups_resolve_independently() {
        let d = default_settings();
        // project sets only viewport; workspace sets only layout; rest default
        let s = ScopedSettings {
            workspace: Some(SettingsPatch {
                layout: Some(LayoutSettings {
                    force2_col: true,
                    theme: "light".into(),
                }),
                ..Default::default()
            }),
            project: Some(SettingsPatch {
                viewport: Some(vp("l")),
                ..Default::default()
            }),
            ..Default::default()
        };
        let eff = resolve(&s, &d);
        assert_eq!(eff.viewport.size, "l"); // from project
        assert_eq!(eff.layout.theme, "light"); // from workspace
        assert!(eff.layout.force2_col);
        assert_eq!(eff.buffer.size_seconds, 30); // default (no tier set it)
    }
}
