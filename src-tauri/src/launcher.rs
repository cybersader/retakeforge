use serde::{Deserialize, Serialize};
use std::ffi::{OsStr, OsString};
use std::fmt;
use tauri::{Manager, State};

use crate::log_paths::APP_IDENTIFIER;
use crate::AppState;

pub const LAUNCHER_ENV: &str = "RETAKEFORGE_LAUNCHER";
pub const LEGACY_REPLAY_ENV: &str = "RETAKEFORGE_DVR_PILOT";
pub const STUDIO_TITLE: &str = "RetakeForge";
pub const REPLAY_TITLE: &str = "RetakeForge Replay";
pub const STUDIO_LOCK_ID: &str = "com.retakeforge.studio";
pub const REPLAY_LOCK_ID: &str = "com.retakeforge.replay";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LauncherProfile {
    Studio,
    Replay,
}

impl LauncherProfile {
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Studio => "studio",
            Self::Replay => "replay",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Studio => STUDIO_TITLE,
            Self::Replay => REPLAY_TITLE,
        }
    }

    pub const fn short_name(self) -> &'static str {
        match self {
            Self::Studio => "RetakeForge",
            Self::Replay => "RF Replay",
        }
    }

    pub const fn window_title(self) -> &'static str {
        self.display_name()
    }

    pub const fn single_instance_id(self) -> &'static str {
        match self {
            Self::Studio => STUDIO_LOCK_ID,
            Self::Replay => REPLAY_LOCK_ID,
        }
    }

    /// The file name of this launcher's menu entry without ".desktop". On Wayland, the desktop finds the icon and
    /// the name of a window only through a menu entry with exactly the name that the window sends.
    #[cfg(target_os = "linux")]
    pub const fn desktop_entry(self) -> &'static str {
        match self {
            Self::Studio => "RetakeForge",
            Self::Replay => "com.retakeforge.replay",
        }
    }

    pub const fn is_replay(self) -> bool {
        matches!(self, Self::Replay)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LauncherInfo {
    pub launcher: String,
    pub display_name: String,
    pub short_name: String,
    pub window_title: String,
    pub app_version: String,
    pub identifier: String,
    pub cross_navigation: bool,
}

impl LauncherInfo {
    pub fn for_profile(profile: LauncherProfile) -> Self {
        Self {
            launcher: profile.slug().to_string(),
            display_name: profile.display_name().to_string(),
            short_name: profile.short_name().to_string(),
            window_title: profile.window_title().to_string(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            identifier: APP_IDENTIFIER.to_string(),
            cross_navigation: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LauncherParseError {
    MissingValue,
    UnknownProfile(String),
    ConflictingFlags {
        first: LauncherProfile,
        second: LauncherProfile,
    },
}

impl fmt::Display for LauncherParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingValue => {
                write!(f, "--launcher requires a value: 'studio' or 'replay'")
            }
            Self::UnknownProfile(value) => {
                write!(
                    f,
                    "unknown launcher profile '{value}': expected 'studio' or 'replay'"
                )
            }
            Self::ConflictingFlags { first, second } => {
                write!(
                    f,
                    "conflicting launcher flags: '{}' and '{}' cannot be combined",
                    first.slug(),
                    second.slug()
                )
            }
        }
    }
}

impl std::error::Error for LauncherParseError {}

pub fn parse_profile_name(raw: &str) -> Result<LauncherProfile, LauncherParseError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(LauncherParseError::MissingValue);
    }
    if trimmed.eq_ignore_ascii_case("studio") {
        Ok(LauncherProfile::Studio)
    } else if trimmed.eq_ignore_ascii_case("replay") {
        Ok(LauncherProfile::Replay)
    } else {
        Err(LauncherParseError::UnknownProfile(raw.to_string()))
    }
}

fn record_selection(
    slot: &mut Option<LauncherProfile>,
    next: LauncherProfile,
) -> Result<(), LauncherParseError> {
    match *slot {
        None => {
            *slot = Some(next);
            Ok(())
        }
        Some(existing) if existing == next => Ok(()),
        Some(first) => Err(LauncherParseError::ConflictingFlags {
            first,
            second: next,
        }),
    }
}

pub fn resolve_profile_from_args<I, S>(
    args: I,
    launcher_env: Option<&OsStr>,
    legacy_pilot_env: Option<&OsStr>,
) -> Result<LauncherProfile, LauncherParseError>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut selected: Option<LauncherProfile> = None;
    let mut iter = args.into_iter().map(Into::into);

    while let Some(arg) = iter.next() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if text == "--" {
            break;
        }
        if text == "--studio" {
            record_selection(&mut selected, LauncherProfile::Studio)?;
            continue;
        }
        if text == "--replay" {
            record_selection(&mut selected, LauncherProfile::Replay)?;
            continue;
        }
        if text == "--launcher" {
            let Some(next) = iter.next() else {
                return Err(LauncherParseError::MissingValue);
            };
            let Some(next_str) = next.to_str() else {
                return Err(LauncherParseError::UnknownProfile(
                    next.to_string_lossy().into_owned(),
                ));
            };
            if next_str.starts_with('-') {
                return Err(LauncherParseError::MissingValue);
            }
            let parsed = parse_profile_name(next_str)?;
            record_selection(&mut selected, parsed)?;
            continue;
        }
        if let Some(value) = text.strip_prefix("--launcher=") {
            let parsed = parse_profile_name(value)?;
            record_selection(&mut selected, parsed)?;
        }
    }

    if let Some(profile) = selected {
        return Ok(profile);
    }

    if let Some(raw_env) = launcher_env {
        let Some(env_str) = raw_env.to_str() else {
            return Err(LauncherParseError::UnknownProfile(
                raw_env.to_string_lossy().into_owned(),
            ));
        };
        if !env_str.trim().is_empty() {
            return parse_profile_name(env_str);
        }
    }

    if legacy_pilot_env == Some(OsStr::new("1")) {
        Ok(LauncherProfile::Replay)
    } else {
        Ok(LauncherProfile::Studio)
    }
}

pub fn resolve_from_env() -> Result<LauncherProfile, LauncherParseError> {
    let launcher_env = std::env::var_os(LAUNCHER_ENV);
    let legacy = std::env::var_os(LEGACY_REPLAY_ENV);
    resolve_profile_from_args(
        std::env::args_os().skip(1),
        launcher_env.as_deref(),
        legacy.as_deref(),
    )
}

pub fn configure_tauri_config(
    config: &mut tauri::Config,
    profile: LauncherProfile,
) -> Result<(), String> {
    // On a Mac screen smaller than the window, Tauri would put its left edge and the close button outside. Leave
    // room for the title bar too, which Tauri does not count (28 points, so 56 pixels on a Retina screen).
    #[cfg(target_os = "macos")]
    for window in &mut config.app.windows {
        use tauri::utils::config::{PreventOverflowConfig, PreventOverflowMargin};
        window.prevent_overflow = Some(PreventOverflowConfig::Margin(PreventOverflowMargin {
            width: 0,
            height: 56,
        }));
    }
    match profile {
        LauncherProfile::Replay => {
            let [window] = config.app.windows.as_mut_slice() else {
                return Err("expected one bundled window".into());
            };
            if window.label != "main" {
                return Err("expected main window".into());
            }
            window.title = profile.window_title().to_string();
            config.identifier = profile.single_instance_id().to_string();
            Ok(())
        }
        LauncherProfile::Studio => {
            let Some(window) = config.app.windows.iter_mut().find(|w| w.label == "main") else {
                return Err("expected main window".into());
            };
            window.title = profile.window_title().to_string();
            Ok(())
        }
    }
}

fn focus_main_window(app: &tauri::AppHandle<tauri::Wry>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

pub fn single_instance_plugin(profile: LauncherProfile) -> tauri::plugin::TauriPlugin<tauri::Wry> {
    let label = profile.window_title();
    let lock_id = profile.single_instance_id();
    tauri_plugin_single_instance::Builder::new()
        .dbus_id(lock_id)
        .callback(move |app, _args, _cwd| {
            focus_main_window(app);
            tracing::info!(
                launcher = profile.slug(),
                lock_id,
                "Second {label} instance attempted; focused the existing window."
            );
        })
        .build()
}

#[tauri::command]
pub fn launcher_info(state: State<'_, AppState>) -> LauncherInfo {
    let profile = if state.pilot.is_some() {
        LauncherProfile::Replay
    } else {
        LauncherProfile::Studio
    };
    LauncherInfo::for_profile(profile)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve(
        args: &[&str],
        launcher_env: Option<&str>,
        legacy_env: Option<&str>,
    ) -> Result<LauncherProfile, LauncherParseError> {
        resolve_profile_from_args(
            args.iter().copied(),
            launcher_env.map(OsStr::new),
            legacy_env.map(OsStr::new),
        )
    }

    #[test]
    fn defaults_to_studio_without_flags_or_env() {
        assert_eq!(resolve(&[], None, None), Ok(LauncherProfile::Studio));
        assert_eq!(resolve(&[], Some(""), None), Ok(LauncherProfile::Studio));
        assert_eq!(resolve(&[], None, Some("")), Ok(LauncherProfile::Studio));
        assert_eq!(resolve(&[], None, Some("0")), Ok(LauncherProfile::Studio));
        assert_eq!(
            resolve(&[], None, Some("true")),
            Ok(LauncherProfile::Studio)
        );
    }

    #[test]
    fn supports_cli_flags_for_studio_and_replay() {
        assert_eq!(
            resolve(&["--launcher", "studio"], None, None),
            Ok(LauncherProfile::Studio)
        );
        assert_eq!(
            resolve(&["--launcher", "replay"], None, None),
            Ok(LauncherProfile::Replay)
        );
        assert_eq!(
            resolve(&["--launcher=studio"], None, None),
            Ok(LauncherProfile::Studio)
        );
        assert_eq!(
            resolve(&["--launcher=replay"], None, None),
            Ok(LauncherProfile::Replay)
        );
        assert_eq!(
            resolve(&["--launcher=REPLAY"], None, None),
            Ok(LauncherProfile::Replay)
        );
        assert_eq!(
            resolve(&["--launcher", "Studio"], None, None),
            Ok(LauncherProfile::Studio)
        );
        assert_eq!(
            resolve(&["--studio"], None, None),
            Ok(LauncherProfile::Studio)
        );
        assert_eq!(
            resolve(&["--replay"], None, None),
            Ok(LauncherProfile::Replay)
        );
        assert_eq!(
            resolve(&["--replay", "--launcher", "replay"], None, None),
            Ok(LauncherProfile::Replay)
        );
    }

    #[test]
    fn honors_launcher_env_and_legacy_dvr_pilot_precedence() {
        assert_eq!(resolve(&[], None, Some("1")), Ok(LauncherProfile::Replay));
        assert_eq!(
            resolve(&[], Some("replay"), None),
            Ok(LauncherProfile::Replay)
        );
        assert_eq!(
            resolve(&[], Some("studio"), Some("1")),
            Ok(LauncherProfile::Studio)
        );
        assert_eq!(
            resolve(&["--launcher", "studio"], Some("replay"), Some("1")),
            Ok(LauncherProfile::Studio)
        );
        assert_eq!(
            resolve(&["--studio"], Some("replay"), Some("1")),
            Ok(LauncherProfile::Studio)
        );
        assert_eq!(
            resolve(&["--replay"], Some("studio"), None),
            Ok(LauncherProfile::Replay)
        );
    }

    #[test]
    fn fails_closed_on_missing_unknown_or_conflicting_flags() {
        assert_eq!(
            resolve(&["--launcher"], None, None),
            Err(LauncherParseError::MissingValue)
        );
        assert_eq!(
            resolve(&["--launcher", "--replay"], None, None),
            Err(LauncherParseError::MissingValue)
        );
        assert_eq!(
            resolve(&["--launcher="], None, None),
            Err(LauncherParseError::MissingValue)
        );
        assert_eq!(
            resolve(&["--launcher", "diving"], None, None),
            Err(LauncherParseError::UnknownProfile("diving".to_string()))
        );
        assert_eq!(
            resolve(&[], Some("unknown"), None),
            Err(LauncherParseError::UnknownProfile("unknown".to_string()))
        );
        assert_eq!(
            resolve(&["--studio", "--replay"], None, None),
            Err(LauncherParseError::ConflictingFlags {
                first: LauncherProfile::Studio,
                second: LauncherProfile::Replay,
            })
        );
        assert_eq!(
            resolve(&["--launcher=replay", "--launcher", "studio"], None, None),
            Err(LauncherParseError::ConflictingFlags {
                first: LauncherProfile::Replay,
                second: LauncherProfile::Studio,
            })
        );
    }

    #[test]
    fn ignores_unknown_os_flags_and_stops_at_double_dash() {
        assert_eq!(
            resolve(&["-psn_0_12345", "--replay"], None, None),
            Ok(LauncherProfile::Replay)
        );
        assert_eq!(
            resolve(&["--", "--replay"], None, None),
            Ok(LauncherProfile::Studio)
        );
    }

    #[test]
    fn isolates_studio_and_replay_single_instance_ids_and_info() {
        assert_ne!(
            LauncherProfile::Studio.single_instance_id(),
            LauncherProfile::Replay.single_instance_id()
        );
        assert_eq!(
            LauncherProfile::Studio.single_instance_id(),
            "com.retakeforge.studio"
        );
        assert_eq!(
            LauncherProfile::Replay.single_instance_id(),
            "com.retakeforge.replay"
        );

        let studio = LauncherInfo::for_profile(LauncherProfile::Studio);
        let replay = LauncherInfo::for_profile(LauncherProfile::Replay);
        assert_eq!(studio.launcher, "studio");
        assert_eq!(studio.display_name, "RetakeForge");
        assert_eq!(studio.short_name, "RetakeForge");
        assert_eq!(studio.window_title, "RetakeForge");
        assert!(!studio.cross_navigation);
        assert_eq!(replay.launcher, "replay");
        assert_eq!(replay.display_name, "RetakeForge Replay");
        assert_eq!(replay.short_name, "RF Replay");
        assert_eq!(replay.window_title, "RetakeForge Replay");
        assert!(!replay.cross_navigation);
        assert_eq!(studio.identifier, "com.retakeforge.app");
        assert_eq!(studio.identifier, replay.identifier);
    }

    #[test]
    fn preserves_serialized_profile_names() {
        for (profile, slug) in [
            (LauncherProfile::Studio, "studio"),
            (LauncherProfile::Replay, "replay"),
        ] {
            let json = serde_json::to_string(&profile).unwrap();
            assert_eq!(json, format!("\"{slug}\""));
            assert_eq!(
                serde_json::from_str::<LauncherProfile>(&json).unwrap(),
                profile
            );
        }
    }

    #[test]
    fn configures_titles_without_changing_app_data_identifiers() {
        let bundled: tauri::Config =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(bundled.identifier, "com.retakeforge.app");

        let mut studio = bundled.clone();
        configure_tauri_config(&mut studio, LauncherProfile::Studio).unwrap();
        assert_eq!(studio.identifier, "com.retakeforge.app");
        assert_eq!(studio.app.windows[0].title, "RetakeForge");

        let mut replay = bundled;
        configure_tauri_config(&mut replay, LauncherProfile::Replay).unwrap();
        assert_eq!(replay.identifier, "com.retakeforge.replay");
        assert_eq!(replay.app.windows[0].title, "RetakeForge Replay");
    }
}
