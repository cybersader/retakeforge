//! Tauri IPC boundary for the opt-in signed updater client.
//!
//! Enforces two mechanical gates before any update network/file operation:
//! 1. Private Desk gate on Replay (`VerifiedBinding::verify_review`): mirrored Room TV fails closed.
//! 2. Practice-safe Maintenance Interlock: refuses staging or installation during active capture,
//!    RTMP ingest, Live Delay, Delay Loop, or Studio recording.

use crate::delay::playhead::VerifiedBinding;
use crate::AppState;
use retakeforge::settings::{UpdateChannel, UpdateSettings};
use retakeforge::updater::interlock::{InterlockBlocker, InterlockSnapshot, InterlockStatus};
use retakeforge::updater::manifest::normalize_mirror_base_url;
use retakeforge::updater::state::{LastCheckRecord, StagedUpdate, UpdaterLedger};
use retakeforge::updater::verify::{parse_public_key, verify_and_stage_local_bundle};
use retakeforge::updater::{
    current_target_platform, default_github_channel_url, pubkey_info, resolve_trusted_pubkey_raw,
    PubkeyInfo, UpdaterError,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tauri::Manager;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdaterStatusDto {
    pub current_version: String,
    pub target_platform: String,
    pub installs_in_place: bool,
    pub remote_updates_compiled: bool,
    pub settings: UpdateSettings,
    pub default_github_url: Option<String>,
    pub pubkey: PubkeyInfo,
    pub interlock: InterlockStatus,
    pub staged: Option<StagedUpdate>,
    pub previous_version: Option<String>,
    pub highest_seen_version: Option<String>,
    pub last_check: Option<LastCheckRecord>,
    pub blocked_by_display: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UpdaterActionReply {
    BlockedByDisplay,
    Disabled,
    PausedForPractice {
        blockers: Vec<InterlockBlocker>,
        blocker_labels: Vec<String>,
    },
    UpToDate {
        current_version: String,
        manifest_version: String,
    },
    UpdateAvailable {
        current_version: String,
        candidate_version: String,
        channel: UpdateChannel,
        manifest_url: String,
        artifact_filename: String,
        notes: String,
        pub_date: String,
    },
    NothingOnChannel {
        channel: UpdateChannel,
    },
    RefusedDowngrade {
        candidate_version: String,
        floor_version: String,
    },
    Staged {
        staged: StagedUpdate,
    },
    Applied {
        mode: String,
        staged_path: String,
        message: String,
        requires_restart: bool,
    },
    /// The waiting download is missing or no longer what was verified. It has to be removed.
    DownloadUnusable {
        message: String,
    },
    Error {
        message: String,
    },
}

/// The AppImage file this app runs from, if any. It is the only install that can replace itself.
fn running_appimage() -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let path = PathBuf::from(std::env::var("APPIMAGE").ok()?.trim());
    path.is_file().then_some(path)
}

/// Says what the person must do when the app cannot replace itself.
fn handoff_message(version: &str, staged_path: &Path) -> String {
    let steps = if cfg!(target_os = "windows") {
        "Close RetakeForge, and then open the file below to install it. Windows may show a warning first."
    } else if cfg!(target_os = "macos") {
        "Close RetakeForge, and then open the file below to unpack it. Move the new RetakeForge app to your Applications folder and replace the old one. macOS may show a warning the first time you open it."
    } else {
        // Opened without arguments, the AppImage starts the recorder even for someone who uses Replay.
        "Get the newer .rpm or .deb package from github.com/cybersader/retakeforge/releases and install it the same way as before. You can remove this download.\nFor technicians: The downloaded file is an AppImage. Once it is allowed to run as a program, it runs without installation. Opening it starts the RetakeForge recorder. To start RetakeForge Replay, run it with --launcher replay."
    };
    format!(
        "Version {version} passed its safety check, but it is not installed yet. {steps}\nFile: {}",
        staged_path.display()
    )
}

fn check_private_gate(window: &tauri::WebviewWindow, state: &AppState) -> bool {
    if state.pilot.is_none() {
        return true;
    }
    VerifiedBinding::verify_review(window)
        .map(|b| b.private_review_allowed())
        .unwrap_or(false)
}

fn collect_interlock(state: &AppState, private_allowed: bool) -> InterlockSnapshot {
    state.interlock_snapshot(private_allowed)
}

fn build_status(state: &AppState, private_allowed: bool) -> UpdaterStatusDto {
    let settings = state
        .settings
        .read()
        .map(|s| s.updates.clone())
        .unwrap_or_default();
    let ledger = UpdaterLedger::load(&state.data_dir);
    let interlock = collect_interlock(state, private_allowed).status();
    let default_github_url = default_github_channel_url(settings.channel);
    UpdaterStatusDto {
        current_version: env!("CARGO_PKG_VERSION").to_string(),
        target_platform: current_target_platform().to_string(),
        installs_in_place: running_appimage().is_some(),
        remote_updates_compiled: cfg!(feature = "remote-updates"),
        settings,
        default_github_url,
        pubkey: pubkey_info(),
        interlock,
        staged: ledger.staged,
        previous_version: ledger.previous_version,
        highest_seen_version: ledger.highest_seen_version,
        last_check: ledger.last_check,
        blocked_by_display: !private_allowed,
    }
}

fn map_updater_err(err: UpdaterError) -> UpdaterActionReply {
    match err {
        UpdaterError::UpdatesDisabled => UpdaterActionReply::Disabled,
        UpdaterError::AlreadyUpToDate(v) => UpdaterActionReply::UpToDate {
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            manifest_version: v,
        },
        UpdaterError::NothingOnChannel(channel) => UpdaterActionReply::NothingOnChannel { channel },
        UpdaterError::DowngradeRefused { candidate, floor } => {
            UpdaterActionReply::RefusedDowngrade {
                candidate_version: candidate,
                floor_version: floor,
            }
        }
        other => UpdaterActionReply::Error {
            message: other.to_string(),
        },
    }
}

const PRIVATE_SCREEN_NEEDED: &str = "Updates can only be changed on a private screen. This screen is shared or mirrored, or RetakeForge could not confirm that it is private.";

fn stopped_message(err: &impl std::fmt::Display) -> String {
    format!("{}\nTechnical detail: {err}", UpdaterError::TaskStopped)
}

/// A panic in the network code would otherwise leave the window waiting for a reply forever.
#[cfg(feature = "remote-updates")]
async fn finished<T>(
    job: tauri::async_runtime::JoinHandle<Result<T, UpdaterError>>,
) -> Result<T, UpdaterError> {
    job.await.unwrap_or(Err(UpdaterError::TaskStopped))
}

#[tauri::command]
pub async fn updater_status(window: tauri::WebviewWindow) -> Result<UpdaterStatusDto, String> {
    tokio::task::spawn_blocking(move || {
        let state = window.state::<AppState>();
        let private_allowed = check_private_gate(&window, &state);
        Ok(build_status(&state, private_allowed))
    })
    .await
    .map_err(|e| format!("Close this window and open it again.\nTechnical detail: {e}"))?
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateConfigInput {
    pub channel: UpdateChannel,
    pub custom_mirror_url: Option<String>,
    pub auto_check_on_idle: bool,
}

#[tauri::command]
pub async fn updater_set_config(
    config: UpdateConfigInput,
    window: tauri::WebviewWindow,
) -> Result<UpdaterStatusDto, String> {
    tokio::task::spawn_blocking(move || {
        let state = window.state::<AppState>();
        let private_allowed = check_private_gate(&window, &state);
        if !private_allowed {
            return Err(PRIVATE_SCREEN_NEEDED.into());
        }

        let normalized_mirror = match config
            .custom_mirror_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => Some(normalize_mirror_base_url(raw)?),
            None => None,
        };

        let next = UpdateSettings {
            channel: config.channel,
            custom_mirror_url: normalized_mirror,
            auto_check_on_idle: config.channel != UpdateChannel::Off && config.auto_check_on_idle,
        };

        let snapshot = {
            let mut settings = state.settings.write().map_err(|_| {
                "RetakeForge could not change its settings. Restart it and try again.".to_string()
            })?;
            settings.updates = next;
            settings.clone()
        };
        snapshot.save(&state.data_dir)?;
        Ok(build_status(&state, private_allowed))
    })
    .await
    .map_err(|e| format!("Something stopped unexpectedly. Try again.\nTechnical detail: {e}"))?
}

#[tauri::command]
pub async fn updater_check(window: tauri::WebviewWindow) -> UpdaterActionReply {
    let state_window = window.clone();
    let prep = tokio::task::spawn_blocking(move || {
        let state = state_window.state::<AppState>();
        let private_allowed = check_private_gate(&state_window, &state);
        if !private_allowed {
            return Err(UpdaterActionReply::BlockedByDisplay);
        }
        let interlock = collect_interlock(&state, private_allowed);
        if let Err(blockers) = interlock.check_maintenance_safe() {
            let blocker_labels = blockers.iter().map(|b| b.label().to_string()).collect();
            return Err(UpdaterActionReply::PausedForPractice {
                blockers,
                blocker_labels,
            });
        }
        let settings = state
            .settings
            .read()
            .map(|s| s.updates.clone())
            .unwrap_or_default();
        if settings.channel == UpdateChannel::Off {
            return Err(UpdaterActionReply::Disabled);
        }
        Ok((settings, state.data_dir.clone()))
    })
    .await;

    let (settings, data_dir) = match prep {
        Ok(Ok(v)) => v,
        Ok(Err(reply)) => return reply,
        Err(e) => {
            return UpdaterActionReply::Error {
                message: stopped_message(&e),
            }
        }
    };

    #[cfg(feature = "remote-updates")]
    {
        use retakeforge::updater::fetch::{check_for_updates, CheckDecisionKind};
        let checked = finished(tauri::async_runtime::spawn(async move {
            let mut ledger = UpdaterLedger::load(&data_dir);
            let checked = check_for_updates(
                &settings,
                env!("CARGO_PKG_VERSION"),
                current_target_platform(),
                &mut ledger,
                &data_dir,
            )
            .await;
            checked.map(|res| (res, ledger))
        }))
        .await;
        match checked {
            Ok((res, ledger)) => match res.decision {
                CheckDecisionKind::UpdateAvailable => UpdaterActionReply::UpdateAvailable {
                    current_version: res.current_version,
                    candidate_version: res.candidate_version,
                    channel: res.channel,
                    manifest_url: res.manifest_url,
                    artifact_filename: res.artifact_filename,
                    notes: res.notes,
                    pub_date: res.pub_date,
                },
                CheckDecisionKind::UpToDate => UpdaterActionReply::UpToDate {
                    current_version: res.current_version,
                    manifest_version: res.candidate_version,
                },
                CheckDecisionKind::RefusedDowngrade => UpdaterActionReply::RefusedDowngrade {
                    candidate_version: res.candidate_version,
                    floor_version: ledger
                        .highest_seen_version
                        .unwrap_or_else(|| res.current_version),
                },
            },
            Err(err) => map_updater_err(err),
        }
    }

    #[cfg(not(feature = "remote-updates"))]
    {
        let _ = (settings, data_dir);
        UpdaterActionReply::Error {
            message: "This copy of RetakeForge was built without online updates. You can still use an update from a folder or USB drive.".into(),
        }
    }
}

#[tauri::command]
pub async fn updater_stage(window: tauri::WebviewWindow) -> UpdaterActionReply {
    let state_window = window.clone();
    let prep = tokio::task::spawn_blocking(move || {
        let state = state_window.state::<AppState>();
        let private_allowed = check_private_gate(&state_window, &state);
        if !private_allowed {
            return Err(UpdaterActionReply::BlockedByDisplay);
        }
        let interlock = collect_interlock(&state, private_allowed);
        if let Err(blockers) = interlock.check_maintenance_safe() {
            let blocker_labels = blockers.iter().map(|b| b.label().to_string()).collect();
            return Err(UpdaterActionReply::PausedForPractice {
                blockers,
                blocker_labels,
            });
        }
        let settings = state
            .settings
            .read()
            .map(|s| s.updates.clone())
            .unwrap_or_default();
        if settings.channel == UpdateChannel::Off {
            return Err(UpdaterActionReply::Disabled);
        }
        let (_, raw_key) = resolve_trusted_pubkey_raw();
        let pk = match raw_key.as_deref() {
            Some(k) => parse_public_key(k).map_err(map_updater_err)?,
            None => return Err(map_updater_err(UpdaterError::PublicKeyNotConfigured)),
        };
        Ok((settings, state.data_dir.clone(), pk))
    })
    .await;

    let (settings, data_dir, pk) = match prep {
        Ok(Ok(v)) => v,
        Ok(Err(reply)) => return reply,
        Err(e) => {
            return UpdaterActionReply::Error {
                message: stopped_message(&e),
            }
        }
    };

    #[cfg(feature = "remote-updates")]
    {
        use retakeforge::updater::fetch::download_and_stage_update;
        let staged = finished(tauri::async_runtime::spawn(async move {
            let mut ledger = UpdaterLedger::load(&data_dir);
            download_and_stage_update(
                &settings,
                env!("CARGO_PKG_VERSION"),
                current_target_platform(),
                &pk,
                &mut ledger,
                &data_dir,
            )
            .await
        }))
        .await;
        match staged {
            Ok(staged) => UpdaterActionReply::Staged { staged },
            Err(err) => map_updater_err(err),
        }
    }

    #[cfg(not(feature = "remote-updates"))]
    {
        let _ = (settings, data_dir, pk);
        UpdaterActionReply::Error {
            message: "This copy of RetakeForge was built without online updates. You can still use an update from a folder or USB drive.".into(),
        }
    }
}

#[tauri::command]
pub async fn updater_verify_local_bundle(
    bundle_dir: String,
    window: tauri::WebviewWindow,
) -> UpdaterActionReply {
    tokio::task::spawn_blocking(move || {
        let state = window.state::<AppState>();
        let private_allowed = check_private_gate(&window, &state);
        if !private_allowed {
            return UpdaterActionReply::BlockedByDisplay;
        }
        let interlock = collect_interlock(&state, private_allowed);
        if let Err(blockers) = interlock.check_maintenance_safe() {
            let blocker_labels = blockers.iter().map(|b| b.label().to_string()).collect();
            return UpdaterActionReply::PausedForPractice {
                blockers,
                blocker_labels,
            };
        }
        let (_, raw_key) = resolve_trusted_pubkey_raw();
        let pk = match raw_key.as_deref() {
            Some(k) => match parse_public_key(k) {
                Ok(pk) => pk,
                Err(err) => return map_updater_err(err),
            },
            None => return map_updater_err(UpdaterError::PublicKeyNotConfigured),
        };
        let preferred_channel = state
            .settings
            .read()
            .map(|s| s.updates.channel)
            .unwrap_or(UpdateChannel::Off);
        let mut ledger = UpdaterLedger::load(&state.data_dir);
        match verify_and_stage_local_bundle(
            Path::new(&bundle_dir),
            &state.data_dir,
            env!("CARGO_PKG_VERSION"),
            current_target_platform(),
            &pk,
            preferred_channel,
            &mut ledger,
        ) {
            Ok(staged) => UpdaterActionReply::Staged { staged },
            Err(err) => map_updater_err(err),
        }
    })
    .await
    .unwrap_or_else(|e| UpdaterActionReply::Error {
        message: stopped_message(&e),
    })
}

#[tauri::command]
pub async fn updater_set_defer_apply(
    defer: bool,
    window: tauri::WebviewWindow,
) -> Result<UpdaterStatusDto, String> {
    tokio::task::spawn_blocking(move || {
        let state = window.state::<AppState>();
        let private_allowed = check_private_gate(&window, &state);
        if !private_allowed {
            return Err(PRIVATE_SCREEN_NEEDED.into());
        }
        UpdaterLedger::update(&state.data_dir, |ledger| {
            if let Some(staged) = ledger.staged.as_mut() {
                staged.apply_after_practice = defer;
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        Ok(build_status(&state, private_allowed))
    })
    .await
    .map_err(|e| format!("Something stopped unexpectedly. Try again.\nTechnical detail: {e}"))?
}

#[tauri::command]
pub async fn updater_discard_staged(
    window: tauri::WebviewWindow,
) -> Result<UpdaterStatusDto, String> {
    tokio::task::spawn_blocking(move || {
        let state = window.state::<AppState>();
        let private_allowed = check_private_gate(&window, &state);
        if !private_allowed {
            return Err(PRIVATE_SCREEN_NEEDED.into());
        }
        UpdaterLedger::update(&state.data_dir, |ledger| {
            ledger.discard_staged(&state.data_dir)
        })
        .map_err(|e| e.to_string())?;
        Ok(build_status(&state, private_allowed))
    })
    .await
    .map_err(|e| format!("Something stopped unexpectedly. Try again.\nTechnical detail: {e}"))?
}

#[tauri::command]
pub async fn updater_apply_staged(window: tauri::WebviewWindow) -> UpdaterActionReply {
    tokio::task::spawn_blocking(move || {
        let state = window.state::<AppState>();
        let private_allowed = check_private_gate(&window, &state);
        if !private_allowed {
            return UpdaterActionReply::BlockedByDisplay;
        }
        let interlock = collect_interlock(&state, private_allowed);
        if let Err(blockers) = interlock.check_maintenance_safe() {
            let blocker_labels = blockers.iter().map(|b| b.label().to_string()).collect();
            return UpdaterActionReply::PausedForPractice {
                blockers,
                blocker_labels,
            };
        }
        let ledger = UpdaterLedger::load(&state.data_dir);
        let staged = match ledger
            .verify_staged_integrity(env!("CARGO_PKG_VERSION"), current_target_platform())
        {
            Ok(s) => s.clone(),
            Err(
                err @ (UpdaterError::ArtifactMissing(_)
                | UpdaterError::ChecksumMismatch { .. }
                | UpdaterError::ReleaseMismatch(_)
                | UpdaterError::UnsafePath(_)),
            ) => {
                return UpdaterActionReply::DownloadUnusable {
                    message: err.to_string(),
                }
            }
            Err(err) => return map_updater_err(err),
        };
        let staged_path = PathBuf::from(&staged.staged_path);

        // Atomic Linux AppImage swap with `.prev` rollback backup when running from an AppImage.
        #[cfg(target_os = "linux")]
        if staged.artifact_filename.ends_with(".AppImage") {
            if let Some(current_appimage) = running_appimage() {
                let backup_path = current_appimage.with_extension("AppImage.prev");
                let tmp_target = current_appimage.with_extension("AppImage.new");
                if let Err(e) = std::fs::copy(&staged_path, &tmp_target) {
                    return UpdaterActionReply::Error {
                        message: format!("The new version could not be copied next to your current one, so nothing was changed. Check that there is enough space and that you may change files in that folder.\nTechnical detail: {e}"),
                    };
                }
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(
                    &tmp_target,
                    std::fs::Permissions::from_mode(0o755),
                );
                if let Err(e) = std::fs::copy(&current_appimage, &backup_path) {
                    let _ = std::fs::remove_file(&tmp_target);
                    return UpdaterActionReply::Error {
                        message: format!("RetakeForge could not make a backup of your current version, so it did not install the new one. Check that there is enough space.\nTechnical detail: {e}"),
                    };
                }
                if let Err(e) = std::fs::rename(&tmp_target, &current_appimage) {
                    let _ = std::fs::remove_file(&tmp_target);
                    return UpdaterActionReply::Error {
                        message: format!("The new version could not be put in place. Your current version is unchanged.\nTechnical detail: {e}"),
                    };
                }
                let _ = UpdaterLedger::update(&state.data_dir, |ledger| {
                    ledger.previous_version = Some(env!("CARGO_PKG_VERSION").to_string());
                    if ledger.staged.as_ref() == Some(&staged) {
                        ledger.staged = None;
                    }
                    Ok(())
                });
                return UpdaterActionReply::Applied {
                    mode: "appimage_atomic_swap".into(),
                    staged_path: current_appimage.to_string_lossy().to_string(),
                    message: format!(
                        "Version {} is installed, and you are still using the old version until you close and reopen RetakeForge. The file keeps its old name, even if that name contains the old version number.\nBackup of your old version: {}",
                        staged.version,
                        backup_path.display()
                    ),
                    requires_restart: true,
                };
            }
        }

        // Portable verified handoff for non-AppImage Linux builds, Windows NSIS, and macOS archives:
        // record rollback metadata and return the verified staged path for controlled OS install.
        let _ = UpdaterLedger::update(&state.data_dir, |ledger| {
            ledger.previous_version = Some(env!("CARGO_PKG_VERSION").to_string());
            Ok(())
        });
        UpdaterActionReply::Applied {
            mode: "staged_verified_handoff".into(),
            staged_path: staged_path.to_string_lossy().to_string(),
            message: handoff_message(&staged.version, &staged_path),
            requires_restart: true,
        }
    })
    .await
    .unwrap_or_else(|e| UpdaterActionReply::Error {
        message: format!("The update stopped unexpectedly. Close RetakeForge and open it again to see which version you have.\nTechnical detail: {e}"),
    })
}

#[cfg(all(test, feature = "remote-updates"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_crashed_update_task_is_reported_instead_of_waiting_forever() {
        let job = tauri::async_runtime::spawn(async {
            if true {
                panic!("the network code failed");
            }
            Ok::<(), UpdaterError>(())
        });
        let reply = finished(job).await.map_err(map_updater_err).unwrap_err();
        assert!(
            matches!(reply, UpdaterActionReply::Error { message } if message.contains("Nothing was installed"))
        );
    }
}
