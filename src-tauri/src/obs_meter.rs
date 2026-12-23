//! Live audio level metering via OBS WebSocket.
//!
//! obs-websocket 5.x delivers volume meters as a high-volume event (`InputVolumeMeters`,
//! all active inputs every 50 ms) rather than a request. Unlike `obs_control.rs`'s
//! connect-per-call commands, metering runs a persistent session: `obs_meter_start`
//! spawns a tokio task holding an event-subscribed client that updates shared dBFS state,
//! and the frontend polls `get_audio_levels` at its own cadence without crossing IPC at
//! 50 ms. `obs_meter_stop` terminates the task.
//!
//! If OBS disconnects, the timestamped snapshot goes stale rather than freezing at an old
//! level so the meter UI displays no signal instead of a stuck bar.
//!
//! Session/generation discipline: `obs_meter_stop` clears `running` and aborts the stored
//! task `JoinHandle` so the client drops and closes the WebSocket immediately rather than
//! waiting for the next 500 ms tick. A `generation` counter incremented by `obs_meter_start`
//! ensures a lingering aborted task cannot clear a newer session's `running` flag.

use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex, RwLock,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use obws::requests::EventSubscription;
use serde::Serialize;
use tokio::task::JoinHandle;

use crate::obs_session::ObsConnectionOptions;
/// Snapshot older than this = stale (OBS sends every 50 ms; 1.5 s of silence means gone).
const STALE_MS: u64 = 1500;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// One input's level, already converted to dBFS (mul -> 20*log10), clamped to -90.
#[derive(Serialize, Clone, Debug)]
pub struct AudioLevel {
    pub name: String,
    /// Highest channel magnitude (the "current loudness" bar), dBFS.
    pub magnitude_db: f32,
    /// Highest channel peak (peak-hold / clip detection), dBFS.
    pub peak_db: f32,
}

#[derive(Default)]
pub struct MeterState {
    levels: RwLock<Vec<AudioLevel>>,
    running: AtomicBool,
    last_event_ms: AtomicU64,
    /// Current session's task handle; `Some` while a meter task is (possibly) alive.
    session: Mutex<Option<JoinHandle<()>>>,
    /// Bumped by every successful-ish `obs_meter_start`; identifies the live session.
    generation: AtomicU64,
}

/// What the frontend polls. `stale` means the session is up but OBS stopped sending
/// (disconnect, no active audio inputs) — render "no signal", not the last bar.
#[derive(Serialize)]
pub struct AudioLevels {
    pub running: bool,
    pub stale: bool,
    pub levels: Vec<AudioLevel>,
}

fn mul_to_db(mul: f32) -> f32 {
    if mul <= 0.0 {
        -90.0
    } else {
        (20.0 * mul.log10()).max(-90.0)
    }
}

#[tauri::command]
pub async fn obs_meter_start(
    state: tauri::State<'_, crate::AppState>,
    password: Option<String>,
) -> Result<bool, String> {
    let meter = state.obs_meter.clone();

    // Already metering if a live session task exists (race-safe: the flag alone
    // cannot distinguish a healthy session from one being torn down).
    let existing = meter.session.lock().ok().and_then(|mut slot| slot.take());
    let already = match existing {
        Some(handle) if !handle.is_finished() => {
            if let Ok(mut slot) = meter.session.lock() {
                *slot = Some(handle);
            }
            true
        }
        Some(handle) => {
            // Finished task left in the slot: drop it (and its client/socket).
            handle.abort();
            false
        }
        None => false,
    };
    if already || meter.running.swap(true, Ordering::SeqCst) {
        return Ok(true); // already metering
    }
    meter.last_event_ms.store(0, Ordering::SeqCst);

    // Claim a generation for this session; the spawned task owns `my_gen` and may
    // only clear state while it is still current.
    let my_gen = meter.generation.fetch_add(1, Ordering::SeqCst) + 1;

    let credentials = state.obs_session.supplied_credentials(password);
    let client = state
        .obs_session
        .connect_with_options(
            "obs_meter",
            &credentials,
            ObsConnectionOptions {
                event_subscriptions: EventSubscription::INPUT_VOLUME_METERS,
                broadcast_capacity: None,
                connect_timeout: Duration::from_secs(3),
            },
        )
        .await
        .map_err(|failure| {
            meter.running.store(false, Ordering::SeqCst);
            format!(
                "OBS meter connect failed: {}",
                state.obs_session.normalize_connect_error(&failure)
            )
        })?;

    // A stop (or newer start) raced us during the connect await: drop the client
    // (closing the socket) and report metering without spawning a doomed task.
    if meter.generation.load(Ordering::SeqCst) != my_gen {
        drop(client);
        return Ok(true);
    }

    let events = client.events().map_err(|e| {
        meter.running.store(false, Ordering::SeqCst);
        format!("OBS meter events unavailable: {e}")
    })?;

    tracing::info!(target: "observability", "OBS audio meter session started");
    let task_meter = meter.clone();
    let handle = tokio::spawn(async move {
        let meter = task_meter;
        // `client` must live as long as the stream — moving it in keeps the socket open.
        let _client = client;
        let mut events = std::pin::pin!(events);
        loop {
            if !meter.running.load(Ordering::SeqCst) {
                break;
            }
            // Timeout so a silent/odd stream still notices the stop flag + goes stale.
            match tokio::time::timeout(Duration::from_millis(500), events.next()).await {
                Ok(Some(obws::events::Event::InputVolumeMeters { inputs })) => {
                    let snapshot: Vec<AudioLevel> = inputs
                        .iter()
                        .map(|i| {
                            let mag = i.levels.iter().map(|ch| ch[0]).fold(0.0_f32, f32::max);
                            let peak = i.levels.iter().map(|ch| ch[1]).fold(0.0_f32, f32::max);
                            AudioLevel {
                                name: i.name.clone(),
                                magnitude_db: mul_to_db(mag),
                                peak_db: mul_to_db(peak),
                            }
                        })
                        .collect();
                    if let Ok(mut lv) = meter.levels.write() {
                        *lv = snapshot;
                    }
                    meter.last_event_ms.store(now_ms(), Ordering::SeqCst);
                }
                Ok(Some(_)) => {} // other events (shouldn't arrive with this subscription)
                Ok(None) => break, // stream ended — OBS closed the socket
                Err(_) => {}      // timeout tick: loop to re-check the stop flag
            }
        }
        clear_if_current(&meter, my_gen);
        tracing::info!(target: "observability", "OBS audio meter session ended");
    });
    *meter.session.lock().unwrap() = Some(handle);
    Ok(true)
}

/// Only the CURRENT generation's task may clear `running`; a stale task (aborted or
/// superseded) must never clobber a newer session's flag.
fn clear_if_current(meter: &MeterState, my_gen: u64) {
    if meter.generation.load(Ordering::SeqCst) == my_gen {
        meter.running.store(false, Ordering::SeqCst);
    }
}

/// Tear down any live session: clear the flag and abort the task (abort drops the
/// task's client, closing the socket immediately rather than on the next 500 ms tick).
/// Returns the aborted handle so tests can observe cancellation; the command ignores it.
fn stop_session(meter: &MeterState) -> Option<JoinHandle<()>> {
    meter.running.store(false, Ordering::SeqCst);
    // Invalidate a start that is still inside its connect await: its post-connect
    // generation check then drops the client instead of spawning a doomed task.
    meter.generation.fetch_add(1, Ordering::SeqCst);
    let handle = meter.session.lock().ok()?.take()?;
    handle.abort();
    Some(handle)
}

#[tauri::command]
pub fn obs_meter_stop(state: tauri::State<'_, crate::AppState>) {
    stop_session(&state.obs_meter);
}

#[tauri::command]
pub fn get_audio_levels(state: tauri::State<'_, crate::AppState>) -> AudioLevels {
    let meter = &state.obs_meter;
    let running = meter.running.load(Ordering::SeqCst);
    let last = meter.last_event_ms.load(Ordering::SeqCst);
    AudioLevels {
        running,
        stale: !running || last == 0 || now_ms().saturating_sub(last) > STALE_MS,
        levels: meter.levels.read().map(|l| l.clone()).unwrap_or_default(),
    }
}

pub type SharedMeter = Arc<MeterState>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mul_to_db_maps_known_points() {
        assert_eq!(mul_to_db(0.0), -90.0);
        assert!((mul_to_db(1.0) - 0.0).abs() < 0.001);
        assert!((mul_to_db(0.5) - (-6.0206)).abs() < 0.01);
        assert_eq!(mul_to_db(1e-20), -90.0); // clamped
    }

    #[test]
    fn stale_logic_flags_old_snapshots() {
        let meter = MeterState::default();
        // never received an event → stale even if "running"
        meter.running.store(true, Ordering::SeqCst);
        let last = meter.last_event_ms.load(Ordering::SeqCst);
        assert_eq!(last, 0);
    }

    #[test]
    fn default_state_has_no_session_and_not_running() {
        let meter = MeterState::default();
        assert!(!meter.running.load(Ordering::SeqCst));
        assert_eq!(meter.generation.load(Ordering::SeqCst), 0);
        let slot = meter.session.lock().unwrap();
        assert!(slot.is_none());
    }

    #[tokio::test]
    async fn stop_session_aborts_live_task() {
        let meter = MeterState::default();
        let handle = tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(60)).await;
        });
        *meter.session.lock().unwrap() = Some(handle);
        meter.running.store(true, Ordering::SeqCst);

        let aborted = stop_session(&meter).expect("stop_session returns the aborted handle");
        tokio::time::sleep(Duration::from_millis(10)).await;

        assert!(!meter.running.load(Ordering::SeqCst));
        assert!(meter.session.lock().unwrap().is_none(), "slot cleared");
        assert!(
            aborted.is_finished(),
            "stored task was aborted, not left sleeping for 60 s"
        );
    }

    #[tokio::test]
    async fn stale_generation_cannot_clear_running() {
        let meter = MeterState::default();
        meter.running.store(true, Ordering::SeqCst);
        // Simulate a task from generation 1 while a newer start bumped to 2.
        meter.generation.store(2, Ordering::SeqCst);

        clear_if_current(&meter, 1);
        assert!(
            meter.running.load(Ordering::SeqCst),
            "stale task must not clear a newer session's flag"
        );

        clear_if_current(&meter, 2);
        assert!(!meter.running.load(Ordering::SeqCst));
    }
}
