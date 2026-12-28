use std::path::Path;

use retakeforge::diag::bundle::BundleWriteError;
use retakeforge::diag::schema::{
    ArchKind, DiagBlockReason, DiagCategory, DiagClockReply, DiagEvent, DiagEventKind,
    DiagExportErrorCode, DiagExportReply, DiagFreezeReply, DiagOutcome, FeBundleInput,
    PlatformKind,
};
use retakeforge::diag::DiagRecorder;
use tauri::Manager;

use crate::delay::playhead::VerifiedBinding;
use crate::AppState;

fn check_private_gate(
    is_pilot: bool,
    private_allowed: Option<bool>,
) -> Result<(), DiagBlockReason> {
    if !is_pilot {
        return Ok(());
    }
    match private_allowed {
        Some(true) => Ok(()),
        Some(false) => Err(DiagBlockReason::MirroredDisplay),
        None => Err(DiagBlockReason::Denied),
    }
}

pub(crate) fn run_freeze_with_gate(
    recorder: &DiagRecorder,
    is_pilot: bool,
    private_allowed: Option<bool>,
) -> DiagFreezeReply {
    match check_private_gate(is_pilot, private_allowed) {
        Ok(()) => {
            if is_pilot {
                recorder.record(DiagEvent::new(
                    DiagCategory::RsDisplay,
                    DiagEventKind::DisplayVerifiedDesk,
                ));
            }
            let Ok(snap) = recorder.freeze() else {
                return DiagFreezeReply::Blocked {
                    reason: DiagBlockReason::Unavailable,
                };
            };
            let dropped_total = snap.dropped_by_category.values().copied().sum();
            let rust_bytes = snap.rust_ndjson.len();
            DiagFreezeReply::Frozen {
                freeze_id: snap.freeze_id,
                launcher: snap.launcher,
                platform: PlatformKind::current(),
                arch: ArchKind::current(),
                app_version: env!("CARGO_PKG_VERSION").to_string(),
                captured_day: snap.captured_day,
                captured_node_us: snap.captured_node_us,
                window_ms: snap.window_ms,
                rust_event_count: snap.rust_event_count,
                rust_sticky_count: snap.sticky_count,
                rust_stream_count: snap.stream_count,
                rust_ndjson: snap.rust_ndjson,
                rust_bytes,
                dropped_total,
                dropped_by_category: snap.dropped_by_category,
                stream_shed_active: snap.stream_shed_active,
                recovered_mirrored: snap.recovered_mirrored,
            }
        }
        Err(reason) => {
            let kind = match reason {
                DiagBlockReason::MirroredDisplay => DiagEventKind::DisplayMirrored,
                DiagBlockReason::Denied | DiagBlockReason::Unavailable => {
                    DiagEventKind::DisplayRevoked
                }
            };
            recorder.record(
                DiagEvent::new(DiagCategory::RsDisplay, kind).with_outcome(DiagOutcome::Rejected),
            );
            // Retain one bounded pending incident in RAM with TTL for recovery on Desk,
            // while returning zero counts and refusing UI on Room TV.
            recorder.freeze_pending_mirrored();
            DiagFreezeReply::Blocked { reason }
        }
    }
}

pub(crate) fn run_export_with_gate(
    recorder: &DiagRecorder,
    log_root: &Path,
    freeze_id: u64,
    fe: &FeBundleInput,
    is_pilot: bool,
    private_allowed: Option<bool>,
) -> DiagExportReply {
    if let Err(reason) = check_private_gate(is_pilot, private_allowed) {
        recorder.record(
            DiagEvent::new(DiagCategory::RsDisplay, DiagEventKind::DisplayRevoked)
                .with_outcome(DiagOutcome::Rejected),
        );
        return DiagExportReply::Blocked { reason };
    }
    match recorder
        .export_frozen(log_root, freeze_id, fe)
        .inspect_err(|code| tracing::warn!(name: "rf.report_write", code=?code))
    {
        Ok(written) => DiagExportReply::Exported {
            bundle_name: written.bundle_name,
            relative_path: written.relative_path,
            total_events: written.total_events,
            total_bytes: written.total_bytes,
            file_count: written.file_count,
        },
        Err(BundleWriteError::ValidationFailed) => DiagExportReply::Error {
            code: DiagExportErrorCode::ValidationFailed,
        },
        Err(BundleWriteError::IoFailed) => DiagExportReply::Error {
            code: DiagExportErrorCode::IoFailed,
        },
    }
}

#[tauri::command]
pub fn diag_clock(state: tauri::State<'_, AppState>) -> DiagClockReply {
    state.diag.clock()
}

#[tauri::command]
pub async fn diag_freeze_bundle(window: tauri::WebviewWindow) -> DiagFreezeReply {
    tokio::task::spawn_blocking(move || {
        let state = window.state::<AppState>();
        let is_pilot = state.pilot.is_some();
        let private_allowed = if is_pilot {
            VerifiedBinding::verify_review(&window).map(|b| b.private_review_allowed())
        } else {
            Some(true)
        };
        run_freeze_with_gate(&state.diag, is_pilot, private_allowed)
    })
    .await
    .unwrap_or(DiagFreezeReply::Blocked {
        reason: DiagBlockReason::Unavailable,
    })
}

#[tauri::command]
pub fn diag_discard_bundle(freeze_id: Option<u64>, state: tauri::State<'_, AppState>) {
    state.diag.discard_frozen(freeze_id);
}

#[tauri::command]
pub async fn diag_export_bundle(
    freeze_id: u64,
    fe: FeBundleInput,
    window: tauri::WebviewWindow,
) -> DiagExportReply {
    tokio::task::spawn_blocking(move || {
        let state = window.state::<AppState>();
        let is_pilot = state.pilot.is_some();
        let private_allowed = if is_pilot {
            VerifiedBinding::verify_review(&window).map(|b| b.private_review_allowed())
        } else {
            Some(true)
        };
        run_export_with_gate(
            &state.diag,
            &state.log_dir,
            freeze_id,
            &fe,
            is_pilot,
            private_allowed,
        )
    })
    .await
    .unwrap_or(DiagExportReply::Blocked {
        reason: DiagBlockReason::Unavailable,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use retakeforge::diag::schema::{
        ClockSyncMode, DomSkeletonPayload, FeClockSyncSummary, FeDroppedCounts, LauncherKind,
    };
    use retakeforge::diag::PressureProbe;
    use std::sync::Arc;
    use tempfile::TempDir;

    struct QuietPressure;
    impl PressureProbe for QuietPressure {
        fn memory_pressure_high(&self) -> bool {
            false
        }
    }

    fn empty_fe() -> FeBundleInput {
        FeBundleInput {
            clock_sync: FeClockSyncSummary {
                mode: ClockSyncMode::TauriMinRtt,
                offset_us: 0,
                min_rtt_us: 100,
                sample_count: 3,
            },
            events: Vec::new(),
            rects: Vec::new(),
            skeleton: DomSkeletonPayload {
                viewport_w: 1440,
                viewport_h: 900,
                dpr_x100: 100,
                captured_node_us: 100,
                nodes: Vec::new(),
            },
            symptoms: Vec::new(),
            dropped: FeDroppedCounts::default(),
        }
    }

    #[test]
    fn replay_mirrored_display_blocks_ui_and_recovers_pending_incident_on_desk() {
        let tmp = TempDir::new().unwrap();
        let recorder =
            DiagRecorder::start_with_probe(LauncherKind::Replay, Arc::new(QuietPressure));
        recorder.record(DiagEvent::new(
            DiagCategory::RsSave,
            DiagEventKind::SaveFailed,
        ));

        let reply = run_freeze_with_gate(&recorder, true, Some(false));
        assert_eq!(
            reply,
            DiagFreezeReply::Blocked {
                reason: DiagBlockReason::MirroredDisplay
            }
        );

        let export = run_export_with_gate(&recorder, tmp.path(), 1, &empty_fe(), true, Some(false));
        assert_eq!(
            export,
            DiagExportReply::Blocked {
                reason: DiagBlockReason::MirroredDisplay
            }
        );
        assert!(!tmp.path().join("issue-reports").exists());

        // Returning to verified Desk recovers the pending mirrored incident.
        match run_freeze_with_gate(&recorder, true, Some(true)) {
            DiagFreezeReply::Frozen {
                recovered_mirrored,
                rust_ndjson,
                ..
            } => {
                assert!(recovered_mirrored);
                assert!(rust_ndjson.contains("save_failed"));
            }
            other => panic!("expected Frozen recovery on Desk, got {other:?}"),
        }
        recorder.shutdown();
    }

    #[test]
    fn replay_private_desk_allows_freeze_then_revocation_blocks_export() {
        let tmp = TempDir::new().unwrap();
        let recorder =
            DiagRecorder::start_with_probe(LauncherKind::Replay, Arc::new(QuietPressure));

        let freeze_id = match run_freeze_with_gate(&recorder, true, Some(true)) {
            DiagFreezeReply::Frozen { freeze_id, .. } => freeze_id,
            other => panic!("expected Frozen on private Desk, got {other:?}"),
        };

        let revoked = run_export_with_gate(
            &recorder,
            tmp.path(),
            freeze_id,
            &empty_fe(),
            true,
            Some(false),
        );
        assert_eq!(
            revoked,
            DiagExportReply::Blocked {
                reason: DiagBlockReason::MirroredDisplay
            }
        );
        assert!(!tmp.path().join("issue-reports").exists());

        let allowed = run_export_with_gate(
            &recorder,
            tmp.path(),
            freeze_id,
            &empty_fe(),
            true,
            Some(true),
        );
        match allowed {
            DiagExportReply::Exported {
                file_count,
                relative_path,
                ..
            } => {
                assert_eq!(file_count, 6);
                assert!(relative_path.starts_with("issue-reports/rfbug-"));
                assert!(tmp
                    .path()
                    .join(&relative_path)
                    .join("manifest.json")
                    .is_file());
            }
            other => panic!("expected Exported, got {other:?}"),
        }
        recorder.shutdown();
    }

    #[test]
    fn studio_launcher_freezes_and_exports_directly() {
        let tmp = TempDir::new().unwrap();
        let recorder =
            DiagRecorder::start_with_probe(LauncherKind::Studio, Arc::new(QuietPressure));
        let freeze_id = match run_freeze_with_gate(&recorder, false, None) {
            DiagFreezeReply::Frozen {
                freeze_id,
                launcher,
                ..
            } => {
                assert_eq!(launcher, LauncherKind::Studio);
                freeze_id
            }
            other => panic!("expected Frozen in Studio, got {other:?}"),
        };
        let exported =
            run_export_with_gate(&recorder, tmp.path(), freeze_id, &empty_fe(), false, None);
        assert!(matches!(exported, DiagExportReply::Exported { .. }));
        recorder.shutdown();
    }
}
