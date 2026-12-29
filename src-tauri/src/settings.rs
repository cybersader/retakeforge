//! Application Settings
//!
//! Persistent user configuration stored as JSON in the app data directory.

use crate::marker_types::MarkerType;
use crate::media_backend::MediaBackend;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorFollowBindingPreference {
    pub output_key: String,
    pub scene_name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObsAutomationSettings {
    pub last_topology_fingerprint: Option<String>,
    pub monitor_follow_bindings: Vec<MonitorFollowBindingPreference>,
}

/// Opt-in update release channel (defaults to `Off`, zero network egress).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    #[default]
    Off,
    Stable,
    Beta,
    Alpha,
}

impl UpdateChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Stable => "stable",
            Self::Beta => "beta",
            Self::Alpha => "alpha",
        }
    }

    pub fn manifest_filename(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Stable => Some("latest-stable.json"),
            Self::Beta => Some("latest-beta.json"),
            Self::Alpha => Some("latest-alpha.json"),
        }
    }

    pub fn holder_tag(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Stable => Some("channel-stable"),
            Self::Beta => Some("channel-beta"),
            Self::Alpha => Some("channel-alpha"),
        }
    }
}

/// Persisted opt-in updater preferences. Never stores secrets or transient runtime state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSettings {
    #[serde(default)]
    pub channel: UpdateChannel,
    /// Optional local LAN, Tailscale, or self-hosted static mirror base URL
    /// (for example `http://192.168.1.42:8092` from `scripts/alpha-mirror.mjs`).
    #[serde(default)]
    pub custom_mirror_url: Option<String>,
    /// When true and channel != Off, Desk/Studio may check for updates while idle.
    #[serde(default)]
    pub auto_check_on_idle: bool,
}

/// User-configurable application settings
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    /// Rewind duration for the global hotkey (seconds)
    pub default_rewind_seconds: f32,
    /// Maximum buffer duration (seconds)
    pub max_buffer_seconds: u64,
    /// Whether to show keyframe thumbnails on the timeline
    pub show_thumbnails: bool,
    /// Global hotkey for rewind (display string, not yet rebindable)
    pub hotkey_rewind: String,
    /// Global hotkey for marker (display string, not yet rebindable)
    pub hotkey_marker: String,
    /// Auto-save interval in seconds (0 = disabled)
    pub auto_save_interval_seconds: u64,
    /// Whether onboarding has been completed
    pub onboarding_complete: bool,
    /// Layout orientation: "HV", "VH", or "VV"
    pub layout_orientation: String,
    /// Tip IDs the user has dismissed
    pub dismissed_tips: Vec<String>,
    /// OBS WebSocket host (default: localhost)
    #[serde(default = "default_obs_host")]
    pub obs_host: String,
    /// OBS WebSocket port (default: 4455)
    #[serde(default = "default_obs_port")]
    pub obs_port: u16,
    /// OBS WebSocket password (empty = no auth)
    #[serde(default)]
    pub obs_password: String,
    /// Auto-connect to OBS on launch
    #[serde(default = "default_true")]
    pub obs_auto_connect: bool,
    /// Whether pausing and resuming creates a new segment (true) or continues the current one (false, default)
    #[serde(default)]
    pub pause_creates_segment: bool,
    /// Whether Start Recording opens a NEW segment (true) or appends a take to the last segment
    /// (false, default — a segment is a sequence of takes; New Segment is the explicit verb).
    #[serde(default)]
    pub start_recording_new_segment: bool,
    /// Only for the older page (`?ui=legacy`); `rewind.rs` never deletes anything.
    /// Rewind mode: "non-destructive" (default, keeps all GOPs) or "destructive" (deletes rewound GOPs)
    #[serde(default = "default_rewind_mode")]
    pub rewind_mode: String,
    /// Configurable marker types (actions + topics)
    #[serde(default = "crate::marker_types::default_marker_types")]
    pub marker_types: Vec<MarkerType>,
    /// Local OBS automation preferences. Runtime permits, authorization, nonces, leases, raw
    /// topology evidence, and controller generations are deliberately never persisted.
    #[serde(default)]
    pub obs_automation: ObsAutomationSettings,
    /// Global desktop codec backend; existing settings default to the FFmpeg program.
    #[serde(default, deserialize_with = "deserialize_media_backend")]
    pub media_backend: MediaBackend,
    /// Opt-in remote update channel and optional venue mirror URL (defaults to Off).
    #[serde(default)]
    pub updates: UpdateSettings,
}

fn deserialize_media_backend<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<MediaBackend, D::Error> {
    let raw = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(raw).unwrap_or_else(|_| {
        tracing::warn!(target: "retakeforge::media_backend", "Unrecognized media backend setting; using the FFmpeg program");
        MediaBackend::default()
    }))
}

fn default_rewind_mode() -> String {
    "non-destructive".to_string()
}
fn default_obs_host() -> String {
    "localhost".to_string()
}
fn default_obs_port() -> u16 {
    4455
}
fn default_true() -> bool {
    true
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            default_rewind_seconds: 10.0,
            max_buffer_seconds: 30,
            show_thumbnails: true,
            hotkey_rewind: "Ctrl+Shift+R".to_string(),
            hotkey_marker: "Ctrl+Shift+M".to_string(),
            auto_save_interval_seconds: 60,
            onboarding_complete: false,
            layout_orientation: "HV".to_string(),
            dismissed_tips: Vec::new(),
            obs_host: "localhost".to_string(),
            obs_port: 4455,
            obs_password: String::new(),
            obs_auto_connect: true,
            pause_creates_segment: false,
            start_recording_new_segment: false,
            rewind_mode: "non-destructive".to_string(),
            marker_types: crate::marker_types::default_marker_types(),
            obs_automation: ObsAutomationSettings::default(),
            media_backend: MediaBackend::default(),
            updates: UpdateSettings::default(),
        }
    }
}

impl AppSettings {
    /// Load settings from disk, or return defaults if file doesn't exist
    pub fn load(data_dir: &PathBuf) -> Self {
        let path = data_dir.join("settings.json");
        match std::fs::read_to_string(&path) {
            Ok(contents) => match serde_json::from_str::<AppSettings>(&contents) {
                Ok(settings) => {
                    tracing::info!("Loaded settings from {}", path.display());
                    settings
                }
                Err(e) => {
                    tracing::warn!("Failed to parse settings ({}), using defaults", e);
                    Self::default()
                }
            },
            Err(_) => {
                tracing::info!("No settings file found, using defaults");
                Self::default()
            }
        }
    }

    /// Save settings to disk
    pub fn save(&self, data_dir: &PathBuf) -> Result<(), String> {
        std::fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
        let path = data_dir.join("settings.json");
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&path, json).map_err(|e| e.to_string())?;
        tracing::info!("Saved settings to {}", path.display());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn unknown_backend_preserves_other_settings_across_save() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let path = root.join("settings.json");
        let initial = AppSettings {
            max_buffer_seconds: 55,
            onboarding_complete: true,
            ..AppSettings::default()
        };
        let mut raw = serde_json::to_value(initial).unwrap();
        raw["media_backend"] = serde_json::json!("future-engine");
        std::fs::write(&path, raw.to_string()).unwrap();
        let loaded = AppSettings::load(&root);
        assert_eq!(loaded.media_backend, MediaBackend::FfmpegCli);
        assert_eq!(loaded.max_buffer_seconds, 55);
        assert!(loaded.onboarding_complete);
        loaded.save(&root).unwrap();
        let reloaded = AppSettings::load(&root);
        assert_eq!(reloaded.max_buffer_seconds, 55);
        assert!(reloaded.onboarding_complete);
    }

    #[test]
    fn test_defaults() {
        let s = AppSettings::default();
        assert_eq!(s.default_rewind_seconds, 10.0);
        assert_eq!(s.max_buffer_seconds, 30);
        assert!(s.show_thumbnails);
        assert_eq!(s.media_backend, MediaBackend::FfmpegCli);
        let mut legacy = serde_json::to_value(s).unwrap();
        legacy.as_object_mut().unwrap().remove("media_backend");
        let loaded: AppSettings = serde_json::from_value(legacy).unwrap();
        assert_eq!(loaded.media_backend, MediaBackend::FfmpegCli);
    }

    #[test]
    fn test_save_and_load() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("settings");

        let settings = AppSettings {
            default_rewind_seconds: 5.0,
            max_buffer_seconds: 60,
            show_thumbnails: false,
            hotkey_rewind: "Ctrl+R".to_string(),
            hotkey_marker: "Ctrl+M".to_string(),
            auto_save_interval_seconds: 30,
            onboarding_complete: true,
            layout_orientation: "VH".to_string(),
            dismissed_tips: vec!["tip1".to_string()],
            obs_host: "localhost".to_string(),
            obs_port: 4455,
            obs_password: "testpw".to_string(),
            obs_auto_connect: true,
            pause_creates_segment: false,
            start_recording_new_segment: false,
            rewind_mode: "non-destructive".to_string(),
            marker_types: crate::marker_types::default_marker_types(),
            media_backend: MediaBackend::Artcraft,
            obs_automation: ObsAutomationSettings {
                last_topology_fingerprint: Some("synthetic-topology".to_string()),
                monitor_follow_bindings: vec![MonitorFollowBindingPreference {
                    output_key: "synthetic-output".to_string(),
                    scene_name: "Synthetic Scene".to_string(),
                }],
            },
            updates: UpdateSettings::default(),
        };

        settings.save(&dir).unwrap();
        let loaded = AppSettings::load(&dir);

        assert_eq!(loaded.default_rewind_seconds, 5.0);
        assert_eq!(loaded.max_buffer_seconds, 60);
        assert!(!loaded.show_thumbnails);
        assert_eq!(loaded.media_backend, MediaBackend::Artcraft);
        assert_eq!(
            loaded.obs_automation.last_topology_fingerprint.as_deref(),
            Some("synthetic-topology")
        );
        assert_eq!(loaded.obs_automation.monitor_follow_bindings.len(), 1);

        let json = serde_json::to_value(&loaded).unwrap();
        assert_eq!(
            json["obs_automation"]["monitorFollowBindings"][0]["outputKey"],
            "synthetic-output"
        );
        assert!(json["obs_automation"].get("permitAllowed").is_none());
        assert!(json["obs_automation"].get("sensorNonce").is_none());
    }

    #[test]
    fn test_load_missing_file() {
        let dir = tempfile::tempdir().unwrap();

        let loaded = AppSettings::load(&dir.path().join("missing"));
        assert_eq!(loaded.default_rewind_seconds, 10.0); // default
    }

    #[test]
    fn test_load_corrupt_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("settings.json"), "not valid json").unwrap();

        let loaded = AppSettings::load(&dir.path().to_path_buf());
        assert_eq!(loaded.default_rewind_seconds, 10.0); // falls back to default
    }
}
