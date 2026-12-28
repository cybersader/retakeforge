//! Keeps the screen on and the computer awake while Live Delay runs, and at no other time.
//!
//! The window reports whether Live Delay runs, and repeats that while it does. The reader shows
//! whether delayed video is really on screen. One task compares both with what the system holds,
//! so there is a single place that asks and lets go. The system ties the request to this process
//! and drops it if the process dies.
use super::awake_system::{Hold, System};
use super::fenced::Clock;
use retakeforge::host_sleep::MIN_SLEEP_MS;
use std::sync::{
    atomic::{AtomicBool, Ordering::SeqCst},
    Arc, Mutex, MutexGuard, PoisonError,
};
use std::time::Duration;
use tokio::{sync::Notify, time::Instant};

/// The window repeats its report every 5 seconds. A window that hangs or crashes goes quiet.
const REPORT_MS: u64 = 20_000;
/// Without delayed video for this long, the screen may go dark again. That is longer than the five
/// minutes in which Live Delay tries to come back after a sleep, and leaves time to fix a cable or
/// restart OBS. After that nobody is likely to be watching, and a laptop should not run all night.
const NO_PICTURE_MS: u64 = 15 * 60_000;
/// How often to ask again after a refusal, and to check that the desktop still knows the request.
const CHECK: Duration = Duration::from_secs(10);
/// A desktop that does not answer must not hold up the release after Stop.
const ANSWER: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Stage {
    running: bool,
    closed: bool,
    reported: u64,
    /// The last delayed picture, or the start if there was none yet.
    picture: u64,
    slept: u64,
}

pub(crate) struct Awake {
    clock: Arc<dyn Clock>,
    stage: Mutex<Stage>,
    changed: Notify,
    refused: AtomicBool,
}

impl Awake {
    pub(super) fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            stage: Mutex::default(),
            changed: Notify::new(),
            refused: AtomicBool::new(false),
        }
    }
    fn stage(&self) -> MutexGuard<'_, Stage> {
        self.stage.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Live Delay is filling, playing, in Look-Back or coming back by itself, or it is not.
    pub(super) fn report(&self, running: bool) {
        let now = self.clock.now();
        let mut stage = self.stage();
        if running && !stage.running {
            stage.picture = now;
            stage.slept = self.clock.slept();
        }
        stage.reported = now;
        if std::mem::replace(&mut stage.running, running) != running {
            self.changed.notify_one();
        }
    }
    /// Delayed video was on screen just now.
    pub(super) fn picture(&self) {
        self.stage().picture = self.clock.now();
    }
    #[cfg(test)]
    pub(super) fn last_picture(&self) -> u64 {
        self.stage().picture
    }
    /// The window is gone for good.
    pub(super) fn close(&self) {
        self.stage().closed = true;
        self.changed.notify_one();
    }
    fn wanted(&self) -> bool {
        let (now, slept) = (self.clock.now(), self.clock.slept());
        let mut stage = self.stage();
        if slept.saturating_sub(stage.slept) >= MIN_SLEEP_MS {
            // Live Delay gets its full time to come back after a sleep.
            stage.slept = slept;
            stage.picture = now;
        }
        stage.running
            && !stage.closed
            && now.saturating_sub(stage.reported) < REPORT_MS
            && now.saturating_sub(stage.picture) < NO_PICTURE_MS
    }
    /// The only place that asks the system and lets go again. Ends when the window is gone.
    pub(crate) async fn run<S: System>(self: Arc<Self>, system: S) {
        let mut held: Option<S::Hold> = None;
        let mut next = Instant::now();
        let mut logged = false;
        loop {
            if !self.wanted() {
                if let Some(hold) = held.take() {
                    // Letting go of the hold ends the request too, even without an answer.
                    let _ = tokio::time::timeout(ANSWER, hold.release()).await;
                }
                if self.stage().closed {
                    return;
                }
                next = Instant::now();
            } else if Instant::now() >= next {
                if let Some(hold) = &held {
                    // A desktop service that restarted has forgotten the request.
                    if !matches!(tokio::time::timeout(ANSWER, hold.alive()).await, Ok(true)) {
                        held = None;
                    }
                }
                if held.is_none() {
                    let answer = tokio::time::timeout(ANSWER, system.hold())
                        .await
                        .unwrap_or_else(|_| Err("no answer".into()));
                    self.refused.store(answer.is_err(), SeqCst);
                    match answer {
                        Ok(hold) => held = Some(hold),
                        Err(error) if !logged => {
                            logged = true;
                            tracing::warn!(name: "rf.awake_failed", code="screen_inhibit");
                            eprintln!("The screen may go dark during Live Delay: {error}");
                        }
                        Err(_) => {}
                    }
                }
                next = Instant::now() + CHECK;
            }
            tokio::select! {
                _ = self.changed.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }
    }
}

/// True if this computer refused to keep the screen on. Playback goes on either way.
#[tauri::command]
pub(crate) fn stage_running(
    running: bool,
    window: tauri::WebviewWindow,
    state: tauri::State<'_, crate::AppState>,
) -> bool {
    let Some(pilot) = state.pilot.as_ref().filter(|_| window.label() == "main") else {
        return false;
    };
    pilot.awake.report(running);
    pilot.awake.refused.load(SeqCst)
}

#[cfg(test)]
#[path = "awake_tests.rs"]
mod tests;
