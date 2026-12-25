//! What the window needs to know to start Live Delay again after the computer slept: how long it
//! slept, and whether this is still the same display in the same role.
use super::playhead::VerifiedBinding;
use retakeforge::host_sleep::host_times;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{sync::mpsc, time::Duration};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Display {
    /// A shared TV that shows the same picture as this computer. Otherwise a private Desk screen.
    shared: bool,
    /// Only for comparing with an earlier answer. It names nothing.
    id: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct SleepStatus {
    awake_ms: u64,
    slept_ms: u64,
    minimized: bool,
    /// Absent unless the display and its role are both certain right now.
    display: Option<Display>,
}

/// `output` is evidence about a mirrored TV or a visible window. `private` is affirmative evidence
/// that nobody else sees this screen. Neither one means that mirroring is unknown.
fn evidence(
    output: Option<&str>,
    shared: bool,
    private: impl FnOnce() -> bool,
    monitor: impl FnOnce() -> Option<String>,
) -> Option<Display> {
    let output = output?;
    let name = if shared {
        format!("tv:{output}")
    } else if private() {
        format!("desk:{}", monitor()?)
    } else {
        return None;
    };
    Some(Display {
        shared,
        id: format!("{:x}", Sha256::digest(name)),
    })
}

/// Ask the window on its own thread, but never wait long for a busy one.
fn on_window<T: Send + 'static>(
    window: &tauri::WebviewWindow,
    ask: impl FnOnce(&tauri::WebviewWindow) -> Option<T> + Send + 'static,
) -> Option<T> {
    let (tx, rx) = mpsc::sync_channel(1);
    let main = window.clone();
    window
        .run_on_main_thread(move || {
            let _ = tx.send(ask(&main));
        })
        .ok()?;
    rx.recv_timeout(Duration::from_millis(250)).ok()?
}

fn display(window: &tauri::WebviewWindow) -> Option<Display> {
    let binding = VerifiedBinding::verify(window)?;
    evidence(
        binding.output(),
        binding.is_hdmi_mirror(),
        || VerifiedBinding::verify_review(window).is_some_and(|b| b.private_review_allowed()),
        || {
            on_window(window, |main| {
                let m = main.current_monitor().ok()??;
                Some(format!(
                    "{:?}:{:?}:{:?}:{}",
                    m.name(),
                    m.position(),
                    m.size(),
                    m.scale_factor()
                ))
            })
        },
    )
}

#[tauri::command]
pub(crate) async fn sleep_status(window: tauri::WebviewWindow) -> Result<SleepStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let display = display(&window);
        let minimized = on_window(&window, |main| main.is_minimized().ok()).unwrap_or(false);
        // Read the clocks last, so a sleep during the questions above is part of the answer.
        let times = host_times().unwrap_or_default();
        SleepStatus {
            awake_ms: times.awake_ms,
            slept_ms: times.slept_ms,
            minimized,
            display,
        }
    })
    .await
    .map_err(|_| "Sleep status unavailable".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real clocks. Runs on every supported system, because each one has its own.
    #[test]
    fn this_computer_can_tell_a_pause_from_sleep() {
        let before = host_times().expect("this system reports sleep");
        std::thread::sleep(Duration::from_millis(60));
        let after = host_times().unwrap();
        assert!(after.awake_ms >= before.awake_ms + 50);
        assert!(after.slept_ms.abs_diff(before.slept_ms) < 500);
    }

    #[test]
    fn a_display_counts_only_when_its_role_is_certain() {
        let monitor = || Some("TV at 0,0".to_string());
        let shared = evidence(Some("hdmi-mirror:a"), true, || panic!(), || panic!()).unwrap();
        let other = evidence(Some("hdmi-mirror:b"), true, || panic!(), || panic!()).unwrap();
        let desk = evidence(Some("desk-window:main"), false, || true, monitor).unwrap();
        assert!(shared.shared && !desk.shared);
        assert_ne!(shared.id, other.id);
        assert_ne!(shared.id, desk.id);
        assert_eq!(
            Some(desk),
            evidence(Some("desk-window:main"), false, || true, monitor)
        );
        // A hidden window, unknown mirroring and an unknown monitor all count as no evidence.
        assert_eq!(evidence(None, false, || true, monitor), None);
        assert_eq!(evidence(Some("desk"), false, || false, monitor), None);
        assert_eq!(evidence(Some("desk"), false, || true, || None), None);
    }
}
