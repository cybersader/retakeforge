//! Delay Loop mode: pure delay-target computation core and thin Tauri command surface.
//!
//! Computes which buffered GOP to display for a configured delay `D` by walking real
//! per-GOP durations (never assuming a fixed cadence), manages the lock/warm-up/resync
//! state machine, computes pts-based drift, and checks buffer sizing. Video bytes, MSE,
//! canvas rendering, and playback-rate correction live outside this module.
//!
//! ## Invariants
//! - **Never touches `is_paused`.** Setting `is_paused = true` stops ingest outright in the
//!   RTMP GOP builder (`rtmp/server.rs`). Delay Loop reads the ring buffer and spool through
//!   `resolve_playback_gop` without inspecting or mutating `state.is_paused`.
//! - **Never touches `assignment_started` or project takes.** Delay Loop is a read-only
//!   projection over the ring buffer's raw GOP index with no calls into `project_commands`.
//! - **seq-space, not pts-space, is the addressing unit.** Ingest assigns monotonic ids and
//!   rewind removes GOPs from the back without reusing ids, so missing seqs are holes rather
//!   than positional aliases. Nothing here depends on wall-clock time.
//! - **Recompute fresh every tick.** `DelaySession` stores only `configured_delay_ms`, the last
//!   observed `DelayPhase`, and `consecutive_underruns`; every query starts from the ring's
//!   newest stored seq, so `clear_buffer` behaves like a cold start (`WarmingUp`).

pub(crate) mod awake;
pub(crate) mod awake_system;
#[cfg(all(test, target_os = "linux"))]
#[path = "capture/tests.rs"]
mod capture_tests;
pub mod fenced;
pub(crate) mod live;
mod look_back;
pub(crate) mod media;
pub(crate) mod meta;
pub(crate) mod meta_wire;
#[cfg(target_os = "linux")]
mod mirror;
#[cfg(any(test, target_os = "macos"))]
mod mirror_macos;
#[cfg(any(test, target_os = "windows"))]
mod mirror_windows;
pub(crate) mod pack_wire;
pub(crate) mod packs;
pub(crate) mod physical_remote;
pub(crate) mod physical_remote_wire;
pub(crate) mod take_thumb;
pub(crate) mod take_thumb_wire;
#[cfg(test)]
mod pilot_tests {
    include!("delay/tests.rs");
    #[cfg(target_os = "linux")]
    mod review_tests {
        include!("delay/review_tests.rs");
    }
    mod save_tests {
        include!("delay/save_tests.rs");
    }
    mod save_system_tests {
        include!("delay/save_system_tests.rs");
    }
    #[cfg(target_os = "linux")]
    mod tv_satellite_tests {
        include!("delay/tv_satellite_tests.rs");
    }
}
pub mod playhead;
pub(crate) mod remote;
pub(crate) mod remote_auth;
pub(crate) mod remote_http;
#[cfg(test)]
mod remote_tests;
pub(crate) mod remote_wire;
pub(crate) mod review;
pub(crate) mod review_wire;
mod save;
mod save_store;
pub(crate) mod save_wire;
pub(crate) mod screen_events;
pub(crate) mod start_settings;
pub(crate) mod thumb;
mod trace;
pub(crate) mod tv_clips;
pub(crate) mod tv_satellite;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod tv_screen;
pub(crate) mod wake;
pub mod wire;

use crate::AppState;
use serde::{Deserialize, Serialize};
use tauri::State;

/// Expose only the verified codec copy, never a library writer or a source path.
pub(crate) fn read_trimmed_take_slice_from_library(
    library_root: &std::path::Path,
    take_id: &str,
    expected_trim_revision: Option<u64>,
    max_bytes: usize,
) -> Result<save_store::TrimmedTakeSlice, String> {
    let library = save_store::ReadOnlyLibrary::open(library_root)
        .map_err(|_| "The saved Take library could not be opened.".to_string())?;
    library
        .read_trimmed_take_slice(take_id, expected_trim_revision, max_bytes)
        .map_err(|err| format!("Cannot share this Take: {err}."))
}

/// Remote Clip Sharing may need the library folder before the first Save creates it.
pub(crate) fn prepare_library(root: &std::path::Path) -> std::io::Result<()> {
    save_store::Store::prepare(root)
}

// Pure delay-target core

/// One resolved GOP's identity for delay walking: global seq, pts, and duration.
/// Extends `(seq, duration_ms)` with `pts_ms` so the walk can detect stream discontinuities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GopEntry {
    pub seq: u64,
    pub pts_ms: u64,
    pub duration_ms: u64,
}

/// Lock state for a computed delay target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelayLockState {
    /// `actual_delay_ms` reached the requested delay inside one continuous stream epoch.
    Locked,
    /// Not enough buffered history exists yet to reach the requested delay (cold start,
    /// recent `clear_buffer`, or `D` larger than `max_buffer_seconds`). Resolves as footage
    /// accumulates when the buffer is sized for `D`.
    WarmingUp,
    /// The walk hit a stream discontinuity (pts jump) before accumulating `D` ms; discontinuities
    /// are never bridged. `target_seq` clamps to the first GOP of the post-discontinuity epoch
    /// and `actual_delay_ms` reflects what that epoch currently holds.
    Resyncing,
}

/// Result of `walk_back_to_delay`: target seq to display now, actual delay represented
/// (which may be shorter than requested; see `state`), and lock state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DelayTarget {
    pub target_seq: u64,
    pub actual_delay_ms: u64,
    pub state: DelayLockState,
}

// Mirrors `project_commands.rs` stream-discontinuity auto-split thresholds locally so this
// module stays self-contained. The forward threshold scales with the newer GOP's duration so
// legitimately long keyframe intervals are not mistaken for reconnects.
const DISCONTINUITY_FLOOR_MS: u64 = 4000;
const DISCONTINUITY_FACTOR: u64 = 4;

/// Is there a stream discontinuity between two ADJACENT (by index in the resolved window) GOPs?
/// `older` precedes `newer`. A backward/zero pts step is always a break (a reconnect often resets
/// the encoder clock LOWER); a forward step only breaks past `max(FLOOR, FACTOR × newer's own
/// duration)`.
fn is_discontinuous(older: &GopEntry, newer: &GopEntry) -> bool {
    let delta = newer.pts_ms as i64 - older.pts_ms as i64;
    if delta <= 0 {
        return true;
    }
    let threshold =
        DISCONTINUITY_FLOOR_MS.max(DISCONTINUITY_FACTOR.saturating_mul(newer.duration_ms));
    delta as u64 > threshold
}

/// Compute the target seq for "now minus `target_delay_ms`", walking backward from the newest
/// entry in `gops` and summing each GOP's own `duration_ms` rather than assuming a fixed cadence.
///
/// `gops` must be a contiguous, ascending-by-seq, resolved window ending at "now" (built by
/// `build_gop_window`). Any hole in the middle behaves identically to a discontinuity; transient
/// fetch misses are retried by the higher serve/playback layer.
///
/// Rounding policy: stops at the first GOP where the accumulated span reaches `D`, so
/// `actual_delay_ms >= D` (rounding up by up to one GOP rather than showing footage too early).
/// For example, with 1s keyframes, `D` in 1..=999ms resolves to ~1000ms (`D == 0` is exempt).
pub fn walk_back_to_delay(gops: &[GopEntry], target_delay_ms: u64) -> DelayTarget {
    let Some(&newest) = gops.last() else {
        return DelayTarget {
            target_seq: 0,
            actual_delay_ms: 0,
            state: DelayLockState::WarmingUp,
        };
    };
    if target_delay_ms == 0 {
        return DelayTarget {
            target_seq: newest.seq,
            actual_delay_ms: 0,
            state: DelayLockState::Locked,
        };
    }

    let mut acc: u64 = 0;
    let mut target = newest;
    for i in (0..gops.len().saturating_sub(1)).rev() {
        let older = gops[i];
        let newer = gops[i + 1];
        if is_discontinuous(&older, &newer) {
            // Can't bridge past this boundary — clamp to the first GOP of the CURRENT epoch.
            return DelayTarget {
                target_seq: newer.seq,
                actual_delay_ms: acc,
                state: DelayLockState::Resyncing,
            };
        }
        acc += newer.duration_ms;
        target = older;
        if acc >= target_delay_ms {
            return DelayTarget {
                target_seq: older.seq,
                actual_delay_ms: acc,
                state: DelayLockState::Locked,
            };
        }
    }
    // Walked off the oldest available GOP without reaching D and without hitting a break.
    DelayTarget {
        target_seq: target.seq,
        actual_delay_ms: acc,
        state: DelayLockState::WarmingUp,
    }
}

/// Drift measurement: `measured_delay_ms = newest_ingest_pts_ms - displayed_pts_ms`;
/// `drift_ms = measured_delay_ms - configured_delay_ms`. Positive means running more delayed
/// than requested (safe under load); negative means running ahead of the requested delay.
/// Pure pts-based integer subtraction, immune to encode-cadence jitter.
///
/// Note: `StreamStats.latest_gop_pts_ms` starts at 0 after launch until the first live GOP
/// arrives (startup spool reseed does not backfill it), so callers should treat 0 as no reading.
pub fn compute_drift_ms(
    newest_ingest_pts_ms: u64,
    displayed_pts_ms: u64,
    configured_delay_ms: u64,
) -> i64 {
    let measured_delay_ms = newest_ingest_pts_ms as i64 - displayed_pts_ms as i64;
    measured_delay_ms - configured_delay_ms as i64
}

/// Minimum `max_buffer_seconds` needed for a Delay Loop session of `delay_ms`, including the
/// safety margin (`max(10s, 20% of D)`) that absorbs GOP-size and encoder jitter without early
/// eviction. Rounds up to whole seconds.
pub fn required_buffer_seconds_for_delay(delay_ms: u64) -> u64 {
    let margin_ms = (delay_ms / 5).max(10_000);
    let total_ms = delay_ms.saturating_add(margin_ms);
    (total_ms + 999) / 1000
}

/// Read-only check for whether the configured ring buffer covers `delay_ms` with safety margin.
/// This module never mutates `AppSettings`.
pub fn buffer_sufficient(configured_max_buffer_seconds: u64, delay_ms: u64) -> bool {
    configured_max_buffer_seconds >= required_buffer_seconds_for_delay(delay_ms)
}

// ── Lock-quality state machine ──────────────────────────────────────────────────────────────

/// Lock-quality phase for a running Delay Loop session. Distinct from `DelayLockState` (one
/// call's answer) in that a session also tracks serve-layer health (`consecutive_underruns`)
/// that a single `walk_back_to_delay` call can't see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelayPhase {
    WarmingUp,
    Locked,
    Resyncing,
}

impl DelayPhase {
    fn from_lock_state(s: DelayLockState) -> Self {
        match s {
            DelayLockState::Locked => DelayPhase::Locked,
            DelayLockState::WarmingUp => DelayPhase::WarmingUp,
            DelayLockState::Resyncing => DelayPhase::Resyncing,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            DelayPhase::WarmingUp => "warming_up",
            DelayPhase::Locked => "locked",
            DelayPhase::Resyncing => "resyncing",
        }
    }
}

/// A running Delay Loop session: the configured delay + the lock-quality state machine. Owned by
/// `AppState.delay_session` (`None` when no session is active — starting one is always an
/// EXPLICIT action via `delay_session_start`, never implicit). Its only cross-call memory is the
/// LAST observed phase and the underrun counter, both purely informational — `target_seq` itself
/// is re-derived from the current GOP window on every call (see module invariants).
pub struct DelaySession {
    configured_delay_ms: u64,
    phase: DelayPhase,
    consecutive_underruns: u32,
}

/// Stage lookahead plus a complete GOP and the partial-GOP lag.
pub const MIN_PLAY_MS: u64 = 4_000;
/// The longest delay. The buffer holds 60 seconds, and Look-Back needs some of them behind the delayed picture.
pub const MAX_PLAY_MS: u64 = 45_000;

impl DelaySession {
    pub(super) fn lock(&mut self, ms: u64) {
        debug_assert!(self.phase == DelayPhase::WarmingUp);
        self.configured_delay_ms = ms;
    }

    pub fn new(configured_delay_ms: u64) -> Self {
        Self {
            configured_delay_ms,
            phase: DelayPhase::WarmingUp,
            consecutive_underruns: 0,
        }
    }

    pub fn configured_delay_ms(&self) -> u64 {
        self.configured_delay_ms
    }

    pub fn phase(&self) -> DelayPhase {
        self.phase
    }

    pub fn consecutive_underruns(&self) -> u32 {
        self.consecutive_underruns
    }

    /// Absorb one fresh `walk_back_to_delay` result into the session's phase without smoothing
    /// or hysteresis (resync is a direct re-lock). Updates phase only so the per-tick
    /// observe-then-record order does not reset `consecutive_underruns` before `record_underrun`.
    pub fn observe(&mut self, result: DelayTarget) -> DelayTarget {
        self.phase = DelayPhase::from_lock_state(result.state);
        result
    }

    /// Clear the underrun counter after a successful fragment fetch (orthogonal to lock phase).
    pub fn record_fetch_ok(&mut self) {
        self.consecutive_underruns = 0;
    }

    /// Record a failed fragment fetch for `target_seq` (for example, a ring eviction race or
    /// spool read hiccup). Repeated underruns indicate a buffer-sizing problem. Leaves `phase`
    /// unchanged.
    pub fn record_underrun(&mut self) -> u32 {
        self.consecutive_underruns = self.consecutive_underruns.saturating_add(1);
        self.consecutive_underruns
    }

    pub fn is_underrunning(&self, threshold: u32) -> bool {
        self.consecutive_underruns >= threshold
    }
}

// Command surface

/// Safety cap on how many GOPs a single window build will walk, independent of the requested
/// span — mirrors `get_gop_durations`'s own `10_000` cap (`commands.rs`) so a corrupted/absurd
/// delay request can't spin forever.
const MAX_WINDOW_GOPS: usize = 10_000;

/// Walk backward from `now_seq`, resolving each GOP via the SAME ring-then-spool path
/// `get_gop_durations`/`serve_video_fragment` already use (`commands::resolve_playback_gop`),
/// until either `max_span_ms` of duration has accumulated, a seq fails to resolve (buffer
/// underrun / genuinely-gone footage — treated the same as running off the buffered edge), or
/// the safety cap is hit. Returns ascending-by-seq (oldest first) — the order `walk_back_to_delay`
/// expects.
fn build_gop_window(state: &AppState, now_seq: u64, max_span_ms: u64) -> Vec<GopEntry> {
    let mut entries: Vec<GopEntry> = Vec::new();
    let mut acc_ms: u64 = 0;
    let mut seq = now_seq;
    loop {
        let Some(gop) = crate::commands::resolve_playback_gop(state, seq) else {
            break;
        };
        let duration_ms = gop.first_to_last_picture().as_millis() as u64;
        entries.push(GopEntry {
            seq,
            pts_ms: gop.pts.as_millis() as u64,
            duration_ms,
        });
        acc_ms = acc_ms.saturating_add(duration_ms);
        if acc_ms >= max_span_ms || seq == 0 || entries.len() >= MAX_WINDOW_GOPS {
            break;
        }
        seq -= 1;
    }
    entries.reverse();
    entries
}

/// Margin-inclusive span to request from `build_gop_window` for a given configured delay —
/// the same `max(10s, 20% of D)` margin as `required_buffer_seconds_for_delay`, so a
/// correctly-sized buffer never clips the walk one GOP short of the true target.
fn window_span_ms(delay_ms: u64) -> u64 {
    let margin_ms = (delay_ms / 5).max(10_000);
    delay_ms.saturating_add(margin_ms)
}

/// Sync core behind every command below — kept as one function so `get_delay_target_seq` and the
/// session commands can never disagree, and so it's callable from tests without any Tauri/State
/// plumbing beyond a real `AppState`.
fn compute_raw(state: &AppState, delay_ms: u64) -> DelayTarget {
    let Some((_, now_seq)) = state.buffer.seq_bounds() else {
        return DelayTarget {
            target_seq: 0,
            actual_delay_ms: 0,
            state: DelayLockState::WarmingUp,
        };
    };
    let window = build_gop_window(state, now_seq, window_span_ms(delay_ms));
    walk_back_to_delay(&window, delay_ms)
}

fn current_buf_secs(state: &AppState) -> u64 {
    // Fall back to the 30s default on a poisoned settings lock with a warning rather than
    // failing this advisory `buffer_sufficient` read.
    state
        .settings
        .read()
        .map(|s| s.max_buffer_seconds)
        .unwrap_or_else(|e| {
            tracing::warn!(target: "retakeforge::delay", "settings lock poisoned ({e}); assuming 30s buffer");
            30
        })
}

fn to_wire(raw: DelayTarget, delay_ms: u64, buf_secs: u64) -> DelayTargetInfo {
    DelayTargetInfo {
        target_seq: raw.target_seq,
        actual_delay_ms: raw.actual_delay_ms,
        configured_delay_ms: delay_ms,
        phase: DelayPhase::from_lock_state(raw.state).as_str().to_string(),
        buffer_sufficient: buffer_sufficient(buf_secs, delay_ms),
    }
}

/// Serializable wire shape for the delay-target query/session commands.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DelayTargetInfo {
    pub target_seq: u64,
    pub actual_delay_ms: u64,
    pub configured_delay_ms: u64,
    /// `"locked" | "warming_up" | "resyncing"` — a plain string over the wire, matching this
    /// codebase's existing IPC-string conventions rather than a tagged-enum dance.
    pub phase: String,
    /// Whether `AppSettings.max_buffer_seconds` covers `configured_delay_ms` plus the safety
    /// margin. `false` prompts the UI to warn the user; this module never auto-bumps settings.
    pub buffer_sufficient: bool,
}

/// Stateless delay-target query for previewing what a given delay `D` resolves to without
/// starting a session. Thin wrapper over `compute_raw` and `walk_back_to_delay`.
#[tauri::command]
pub async fn get_delay_target_seq(
    delay_ms: u64,
    state: State<'_, AppState>,
) -> Result<DelayTargetInfo, String> {
    let raw = compute_raw(&state, delay_ms);
    Ok(to_wire(raw, delay_ms, current_buf_secs(&state)))
}

/// Start (or replace) a Delay Loop session at `delay_ms`. Guard, explicit: this NEVER touches
/// `is_paused`/`assignment_started` (see module invariants) — starting a session only means
/// "begin computing targets"; it does not change what the RTMP pipeline ingests or assigns.
#[tauri::command]
pub async fn delay_session_start(
    delay_ms: u64,
    app_handle: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<DelayTargetInfo, String> {
    let raw = compute_raw(&state, delay_ms);
    let buf_secs = current_buf_secs(&state);
    let wire = to_wire(raw, delay_ms, buf_secs);
    let mut session = DelaySession::new(delay_ms);
    session.observe(raw);
    // Latch preemption first, publish the held slot second, then enter the transcription
    // coordinator only after releasing the Delay mutex so hold registration stays race-free
    // without inverting lock order against coordinator commit paths.
    state.capture_hold.begin_hold("delay_session_start");
    {
        let mut slot = state.delay_session.lock().map_err(|e| e.to_string())?;
        *slot = Some(session);
    }
    crate::transcription::commands::preempt_for_capture(&app_handle, state.inner());
    tracing::info!(
        target: "retakeforge::delay",
        "Delay Loop session started: D={}ms phase={} buffer_sufficient={}",
        delay_ms, wire.phase, wire.buffer_sufficient
    );
    Ok(wire)
}

/// Stop the active Delay Loop session (no-op if none is running).
#[tauri::command]
pub async fn delay_session_stop(state: State<'_, AppState>) -> Result<(), String> {
    let mut slot = state.delay_session.lock().map_err(|e| e.to_string())?;
    if slot.take().is_some() {
        tracing::info!(target: "retakeforge::delay", "Delay Loop session stopped");
    }
    Ok(())
}

/// Poll the active session on the stats cadence. `fetch_failed` lets callers report when the
/// previous tick's fragment fetch for `target_seq` came back empty to update the underrun
/// counter without coupling this module to MSE. Returns `None` if no session is running.
#[tauri::command]
pub async fn delay_session_query(
    fetch_failed: Option<bool>,
    state: State<'_, AppState>,
) -> Result<Option<DelayTargetInfo>, String> {
    // Hold `delay_session` across the whole tick so a concurrent start/stop cannot apply a
    // stale-D observation to a newer session. `compute_raw` and `current_buf_secs` only read
    // stats, buffer, and settings, introducing no lock-order cycle.
    let mut slot = state.delay_session.lock().map_err(|e| e.to_string())?;
    let Some(s) = slot.as_mut() else {
        return Ok(None);
    };
    let delay_ms = s.configured_delay_ms();
    let raw = compute_raw(&state, delay_ms);
    let wire = to_wire(raw, delay_ms, current_buf_secs(&state));
    s.observe(raw);
    if fetch_failed.unwrap_or(false) {
        s.record_underrun();
    } else {
        s.record_fetch_ok();
    }
    Ok(Some(wire))
}

pub(crate) fn require_mirror() -> bool {
    #[cfg(target_os = "linux")]
    {
        mirror::require_mirror()
    }
    #[cfg(not(target_os = "linux"))]
    {
        std::env::var_os("RETAKEFORGE_DVR_REQUIRE_MIRROR").as_deref()
            == Some(std::ffi::OsStr::new("1"))
    }
}

pub(crate) fn should_start_fullscreen() -> bool {
    #[cfg(target_os = "linux")]
    {
        mirror::should_start_fullscreen()
    }
    #[cfg(target_os = "windows")]
    {
        mirror_windows::should_start_fullscreen()
    }
    #[cfg(target_os = "macos")]
    {
        mirror_macos::should_start_fullscreen()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        false
    }
}

#[tauri::command]
pub fn pilot_window_fullscreen(window: tauri::WebviewWindow) -> Result<bool, String> {
    if window.label() != "main"
        || !window
            .url()
            .is_ok_and(|url| playhead::trusted_document(&url))
    {
        return Err("Untrusted pilot window".into());
    }
    window.is_fullscreen().map_err(|error| error.to_string())
}

#[tauri::command]
pub fn toggle_pilot_fullscreen(window: tauri::WebviewWindow) -> Result<bool, String> {
    let next = !pilot_window_fullscreen(window.clone())?;
    window
        .set_fullscreen(next)
        .map_err(|error| error.to_string())?;
    Ok(next)
}

fn review_admission(
    pilot: Option<&playhead::Pilot>,
    request: &review_wire::Request,
) -> Result<review::Dispatch, review_wire::Reply> {
    let pilot = pilot.ok_or(review_wire::Reply::Disabled {
        reason: save_wire::Disabled::NotPilot,
        only_tv: false,
    })?;
    // A close only removes authority. Complete it inline even if every worker
    // is busy or the display is no longer private.
    if matches!(request, review_wire::Request::CloseMedia {}) {
        pilot.review.close_media();
        return Err(review_wire::Reply::Closed {});
    }
    pilot
        .review
        .admit(request)
        .map_err(review_wire::Code::reject)
}

#[tauri::command]
pub async fn review_step(
    request: review_wire::Request,
    window: tauri::WebviewWindow,
) -> review_wire::Reply {
    use review_wire::{Code, Reply};
    use tauri::Manager;
    let state = window.state::<AppState>();
    let ticket = match review_admission(state.pilot.as_ref(), &request) {
        Ok(ticket) => ticket,
        Err(reply) => return reply,
    };
    tokio::task::spawn_blocking(move || {
        let state = window.state::<AppState>();
        let Some(pilot) = &state.pilot else {
            return Reply::Disabled {
                reason: save_wire::Disabled::NotPilot,
                only_tv: false,
            };
        };
        let reply = pilot.dispatch_review(ticket, request, || {
            playhead::VerifiedBinding::verify_review(&window)
        });
        match &reply {
            Reply::Blocked {
                code: review_wire::BlockCode::MirroredDisplay,
                ..
            }
            | Reply::Rejected {
                code: Code::MirroredDisplay,
                ..
            } => {
                state.diag.record(
                    retakeforge::diag::schema::DiagEvent::new(
                        retakeforge::diag::schema::DiagCategory::RsDisplay,
                        retakeforge::diag::schema::DiagEventKind::DisplayMirrored,
                    )
                    .with_outcome(retakeforge::diag::schema::DiagOutcome::Rejected),
                );
            }
            Reply::Ready { .. } => {
                state.diag.record(retakeforge::diag::schema::DiagEvent::new(
                    retakeforge::diag::schema::DiagCategory::RsDisplay,
                    retakeforge::diag::schema::DiagEventKind::DisplayVerifiedDesk,
                ));
            }
            _ => {}
        }
        reply
    })
    .await
    .unwrap_or_else(|_| Code::StorageError.reject())
}

#[tauri::command]
pub async fn save_step(
    request: save_wire::Request,
    window: tauri::WebviewWindow,
) -> save_wire::Reply {
    use save_wire::{Code, Reply, Request};
    let save = match &request {
        Request::Save(intent) => Some(crate::local_log::save_id(&intent.operation_id)),
        Request::Status { operation_id } => Some(crate::local_log::save_id(operation_id)),
        Request::Describe {} => None,
    };
    if matches!(request, Request::Save(_)) {
        tracing::info!(name: "rf.save_start", save);
    }
    let reply = dispatch_save(request, window, save).await;
    match &reply {
        Reply::Saved { bytes, reused, .. } => {
            tracing::info!(name: "rf.save_committed", save, bytes, reused)
        }
        // These answers ask the page to reconcile the same press. Only the
        // page knows when the last attempt has failed, even after a sync error.
        Reply::Rejected {
            code: code @ (Code::Busy | Code::StaleSession | Code::NotReady | Code::StorageError),
            ..
        } => tracing::info!(name: "rf.save_retry", save, code=?code),
        Reply::Rejected { code, .. } => tracing::warn!(name: "rf.save_failed", save, code=?code),
        Reply::Disabled { reason } => tracing::warn!(name: "rf.save_disabled", save, code=?reason),
        Reply::NotFound { .. } => tracing::info!(name: "rf.save_retry", save, code="NotFound"),
        _ => (),
    }
    reply
}

async fn dispatch_save(
    request: save_wire::Request,
    window: tauri::WebviewWindow,
    save: Option<u64>,
) -> save_wire::Reply {
    use save_wire::{Code, Disabled, Reply};
    use tauri::Manager;
    let state = window.state::<AppState>();
    let Some(pilot) = &state.pilot else {
        return Reply::Disabled {
            reason: Disabled::NotPilot,
        };
    };
    let Ok(permit) = pilot.saves.dispatch.clone().try_acquire_owned() else {
        return Code::Busy.reject();
    };
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let Some(binding) = playhead::VerifiedBinding::verify(&window) else {
            return Code::StaleSession.reject();
        };
        let state = window.state::<AppState>();
        let Some(pilot) = &state.pilot else {
            return Reply::Disabled {
                reason: Disabled::NotPilot,
            };
        };
        let reply = save_store::with_operation(save, || pilot.save_step(request, &binding));
        let save_event = match &reply {
            Reply::Saved { .. } => Some((
                retakeforge::diag::schema::DiagEventKind::SaveCommitted,
                retakeforge::diag::schema::DiagOutcome::Ok,
            )),
            Reply::InProgress { .. } => Some((
                retakeforge::diag::schema::DiagEventKind::SaveRetry,
                retakeforge::diag::schema::DiagOutcome::Warn,
            )),
            Reply::Rejected { .. } => Some((
                retakeforge::diag::schema::DiagEventKind::SaveFailed,
                retakeforge::diag::schema::DiagOutcome::Error,
            )),
            _ => None,
        };
        if let Some((kind, outcome)) = save_event {
            state.diag.record(
                retakeforge::diag::schema::DiagEvent::new(
                    retakeforge::diag::schema::DiagCategory::RsSave,
                    kind,
                )
                .with_outcome(outcome),
            );
        }
        reply
    })
    .await
    .unwrap_or_else(|_| Code::StorageError.reject())
}

/// Pilot IPC is registered separately from legacy delay commands. Creator clients
/// may discover that the pilot is disabled but never acquire a reader.
#[tauri::command]
pub async fn delay_step(
    request: wire::Request,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<wire::Reply, String> {
    let Some(pilot) = &state.pilot else {
        return Ok(match request {
            wire::Request::Describe {} => wire::Reply::Disabled {},
            _ => wire::Reply::Rejected {
                reason: wire::Reject::Denied,
            },
        });
    };
    use wire::{Reply, Request, State};
    let action = match &request {
        Request::Start { .. } => "start",
        Request::Play { .. } => "press",
        Request::LookBack { .. } => "look_back",
        Request::ReturnLive { .. } => "return_live",
        Request::Stop { .. } => "stop",
        Request::CancelSwitch { .. } => "cancel_switch",
        _ => "poll",
    };
    let started_us = state.diag.now_us();
    let reply = pilot.step(
        request,
        || playhead::VerifiedBinding::verify(&window),
        &state.capture_hold,
        || crate::transcription::commands::preempt_for_capture(&app, state.inner()),
    );
    let elapsed_us = state.diag.now_us().saturating_sub(started_us) as i64;
    use std::sync::atomic::Ordering::Relaxed;
    match &reply {
        Reply::Snapshot {
            target,
            state,
            configured_delay_ms,
            ..
        } => {
            if action == "start" {
                tracing::debug!(name: "rf.reader_start", reader=target.reader.map(|r| r.serial));
            }
            let (phase, reason) = match state {
                State::WaitingForSource {} => (1, None),
                State::Warming { .. } => (2, None),
                State::Ready { .. } => (3, None),
                State::Discontinuity { reason } => (4 + *reason as u8, Some(reason)),
            };
            if crate::local_log::BUFFER.swap(phase, Relaxed) != phase
                || matches!(action, "return_live" | "press")
            {
                let buffer = match phase {
                    1 => "waiting",
                    2 => "warming",
                    3 => "ready",
                    _ => "discontinuity",
                };
                tracing::info!(name: "rf.delay", action, buffer, code=?reason, delay_ms=configured_delay_ms);
            }
        }
        Reply::ReplayWindow { .. } if action == "look_back" => {
            tracing::info!(name: "rf.look_back", action)
        }
        Reply::Stopped { .. } => tracing::debug!(name: "rf.reader_stop", action),
        Reply::Rejected { reason } => {
            tracing::warn!(name: "rf.delay_refused", action, code=?reason)
        }
        Reply::ReplayLost { reason, .. } | Reply::ReadFailed { reason, .. } => {
            tracing::warn!(name: "rf.read_failed", code=?reason)
        }
        _ => (),
    }
    match &reply {
        wire::Reply::Rejected { .. } => {
            state.diag.record(
                retakeforge::diag::schema::DiagEvent::new(
                    retakeforge::diag::schema::DiagCategory::IpcDelay,
                    retakeforge::diag::schema::DiagEventKind::IpcRejected,
                )
                .with_outcome(retakeforge::diag::schema::DiagOutcome::Rejected)
                .with_metrics(elapsed_us, 0, 0),
            );
        }
        _ => {
            state.diag.record(
                retakeforge::diag::schema::DiagEvent::new(
                    retakeforge::diag::schema::DiagCategory::IpcDelay,
                    retakeforge::diag::schema::DiagEventKind::IpcStep,
                )
                .with_metrics(elapsed_us, 0, 0),
            );
        }
    }
    Ok(reply)
}

// ── Tests ────────────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    /// Build a run of `count` GOPs of `duration_ms` each, contiguous pts starting at `start_pts`,
    /// seq starting at `start_seq`. The normal-cadence fixture.
    fn steady_run(start_seq: u64, start_pts: u64, count: u64, duration_ms: u64) -> Vec<GopEntry> {
        (0..count)
            .map(|i| GopEntry {
                seq: start_seq + i,
                pts_ms: start_pts + i * duration_ms,
                duration_ms,
            })
            .collect()
    }

    #[test]
    fn exact_d_lock_normal_cadence() {
        // 20 GOPs @ 1000ms cadence (seq 0..19, pts 0..19000). D=5000ms should land exactly 5
        // GOPs back from the newest with zero slop.
        let gops = steady_run(0, 0, 20, 1000);
        let result = walk_back_to_delay(&gops, 5000);
        assert_eq!(result.target_seq, 14); // 19 - 5
        assert_eq!(result.actual_delay_ms, 5000);
        assert_eq!(result.state, DelayLockState::Locked);
    }

    #[test]
    fn zero_delay_locks_at_newest() {
        let gops = steady_run(0, 0, 5, 1000);
        let result = walk_back_to_delay(&gops, 0);
        assert_eq!(result.target_seq, 4);
        assert_eq!(result.actual_delay_ms, 0);
        assert_eq!(result.state, DelayLockState::Locked);
    }

    #[test]
    fn empty_window_is_warming_up() {
        let result = walk_back_to_delay(&[], 5000);
        assert_eq!(result.state, DelayLockState::WarmingUp);
        assert_eq!(result.actual_delay_ms, 0);
    }

    #[test]
    fn d_longer_than_buffered_span_is_warm_up() {
        // Only 10s buffered (10 GOPs @ 1000ms); request a 30s delay — can't be satisfied yet.
        let gops = steady_run(0, 0, 10, 1000);
        let result = walk_back_to_delay(&gops, 30_000);
        assert_eq!(result.state, DelayLockState::WarmingUp);
        assert_eq!(result.target_seq, 0); // clamped to the oldest available GOP
        assert_eq!(result.actual_delay_ms, 9000); // sum of the 9 GOPs newer than seq 0
    }

    #[test]
    fn irregular_gop_durations_never_assume_cadence() {
        // Durations vary (not 1s each) but pts increments EXACTLY match each GOP's own
        // duration — a legitimate irregular-but-continuous keyframe cadence, not a
        // discontinuity. The walk must use the REAL durations, not assume 1 GOP = 1s.
        let durations = [800u64, 1200, 900, 1100, 1500, 700, 1000, 1300];
        let mut gops = Vec::new();
        let mut pts = 0u64;
        for (i, d) in durations.iter().enumerate() {
            gops.push(GopEntry {
                seq: i as u64,
                pts_ms: pts,
                duration_ms: *d,
            });
            pts += d;
        }
        // Total span (excluding the very first GOP's own duration, since nothing is newer than
        // it to "walk over") = sum of durations[1..] = 1200+900+1100+1500+700+1000+1300 = 7700.
        let result = walk_back_to_delay(&gops, 7700);
        assert_eq!(result.state, DelayLockState::Locked);
        assert_eq!(result.target_seq, 0);
        assert_eq!(result.actual_delay_ms, 7700);

        // A tighter D that should land mid-run: walking back from seq7, summing 1300 (seq7),
        // 1000 (seq6), 700(seq5) = 3000 lands exactly at seq4.
        let result2 = walk_back_to_delay(&gops, 3000);
        assert_eq!(result2.target_seq, 4);
        assert_eq!(result2.actual_delay_ms, 3000);
        assert_eq!(result2.state, DelayLockState::Locked);
    }

    #[test]
    fn discontinuity_relock_small_d_stays_within_new_epoch() {
        // Pre-reconnect epoch: seq 0..9, pts 0..9000 (1000ms cadence). Reconnect: seq 10 jumps to
        // pts 50000 (a huge forward jump vs seq9's 9000 — well past the adaptive threshold).
        // Post-reconnect epoch: seq 10..24 @ 1000ms (pts 50000..64000).
        let mut gops = steady_run(0, 0, 10, 1000); // seq 0..9
        gops.extend(steady_run(10, 50_000, 15, 1000)); // seq 10..24

        // D=5000 fits entirely within the post-reconnect epoch (15s available) — must lock
        // WITHOUT ever touching the pre-reconnect footage.
        let result = walk_back_to_delay(&gops, 5000);
        assert_eq!(result.state, DelayLockState::Locked);
        assert_eq!(result.target_seq, 19); // seq24 - 5
        assert_eq!(result.actual_delay_ms, 5000);
    }

    #[test]
    fn discontinuity_resync_when_d_exceeds_new_epoch_depth() {
        let mut gops = steady_run(0, 0, 10, 1000); // seq 0..9, pre-reconnect
        gops.extend(steady_run(10, 50_000, 15, 1000)); // seq 10..24, post-reconnect (15s deep)

        // D=20000 needs MORE than the 15s (14000ms of "newer than seq10" span) the new epoch can
        // supply — must clamp at the reconnect boundary (seq10) and report Resyncing, NEVER
        // reach back into the pre-reconnect footage.
        let result = walk_back_to_delay(&gops, 20_000);
        assert_eq!(result.state, DelayLockState::Resyncing);
        assert_eq!(result.target_seq, 10); // first GOP of the current epoch
        assert_eq!(result.actual_delay_ms, 14_000); // seq11..24 = 14 GOPs * 1000ms
    }

    #[test]
    fn backward_pts_jump_is_always_a_discontinuity() {
        // A reconnect that resets the encoder clock LOWER (not just "not advancing enough") must
        // still be caught — delta<=0 is unconditional, no threshold involved.
        let gops = vec![
            GopEntry {
                seq: 0,
                pts_ms: 5000,
                duration_ms: 1000,
            },
            GopEntry {
                seq: 1,
                pts_ms: 100,
                duration_ms: 1000,
            }, // pts went BACKWARD
        ];
        let result = walk_back_to_delay(&gops, 2000);
        assert_eq!(result.state, DelayLockState::Resyncing);
        assert_eq!(result.target_seq, 1);
        assert_eq!(result.actual_delay_ms, 0);
    }

    #[test]
    fn compute_drift_ms_matches_design_doc_formula() {
        // Exactly on target: measured == configured -> drift 0.
        assert_eq!(compute_drift_ms(60_000, 15_000, 45_000), 0);
        // Displayed pts closer to now than requested (ahead of schedule) yields negative drift.
        assert_eq!(compute_drift_ms(60_000, 16_000, 45_000), -1000);
        // Displayed pts is FURTHER behind than requested (running extra-delayed) -> positive
        // drift, the "safe" direction under load.
        assert_eq!(compute_drift_ms(60_000, 14_000, 45_000), 1000);
    }

    #[test]
    fn required_buffer_seconds_uses_the_design_docs_margin_formula() {
        // D=15s -> margin = max(10s, 20%*15s=3s) = 10s -> 25s required.
        assert_eq!(required_buffer_seconds_for_delay(15_000), 25);
        // D=45s -> margin = max(10s, 9s) = 10s -> 55s required.
        assert_eq!(required_buffer_seconds_for_delay(45_000), 55);
        // D=100s -> margin = max(10s, 20s) = 20s -> 120s required.
        assert_eq!(required_buffer_seconds_for_delay(100_000), 120);
    }

    #[test]
    fn buffer_sufficient_reflects_the_sizing_check() {
        assert!(buffer_sufficient(60, 15_000)); // 60s configured >= 25s required
        assert!(!buffer_sufficient(20, 15_000)); // 20s configured < 25s required
        assert!(buffer_sufficient(25, 15_000)); // exactly enough
    }

    #[test]
    fn delay_session_starts_warming_up_then_locks() {
        let mut session = DelaySession::new(5000);
        assert_eq!(session.phase(), DelayPhase::WarmingUp);
        assert_eq!(session.configured_delay_ms(), 5000);

        // Cold start: not enough footage yet.
        let cold = walk_back_to_delay(&steady_run(0, 0, 2, 1000), 5000);
        session.observe(cold);
        assert_eq!(session.phase(), DelayPhase::WarmingUp);

        // Enough footage has now accumulated.
        let warm = walk_back_to_delay(&steady_run(0, 0, 20, 1000), 5000);
        session.observe(warm);
        assert_eq!(session.phase(), DelayPhase::Locked);
    }

    #[test]
    fn underruns_saturate_until_a_successful_read() {
        let mut session = DelaySession::new(5000);
        session.consecutive_underruns = u32::MAX;
        assert_eq!(session.record_underrun(), u32::MAX);
        session.record_fetch_ok();
        assert_eq!(session.consecutive_underruns(), 0);
    }

    #[test]
    fn delay_session_tracks_and_clears_underruns() {
        let mut session = DelaySession::new(5000);
        assert_eq!(session.record_underrun(), 1);
        assert_eq!(session.record_underrun(), 2);
        assert_eq!(session.record_underrun(), 3);
        assert!(session.is_underrunning(3));
        assert!(!session.is_underrunning(4));

        // observe() is phase-only and must not clear consecutive_underruns, or the per-tick
        // observe-then-record order would reset the counter before every increment.
        let result = walk_back_to_delay(&steady_run(0, 0, 20, 1000), 5000);
        session.observe(result);
        assert_eq!(
            session.consecutive_underruns(),
            3,
            "observe must not reset the canary"
        );

        // The real per-tick command order accumulates across consecutive failed ticks...
        session.observe(result);
        session.record_underrun();
        assert_eq!(session.consecutive_underruns(), 4);

        // ...and only an explicit fetch-ok clears it.
        session.record_fetch_ok();
        assert_eq!(session.consecutive_underruns(), 0);
    }

    #[test]
    fn delay_session_relock_after_resync_is_a_fresh_observation() {
        // A session that observed a Resyncing result, then later observes a Locked result once
        // enough post-discontinuity footage exists — no lingering "stuck resyncing" state.
        let mut session = DelaySession::new(20_000);
        let mut gops = steady_run(0, 0, 10, 1000);
        gops.extend(steady_run(10, 50_000, 15, 1000));
        let resync = walk_back_to_delay(&gops, 20_000);
        session.observe(resync);
        assert_eq!(session.phase(), DelayPhase::Resyncing);

        // More post-reconnect footage accumulates (now 25 GOPs deep instead of 15).
        let mut gops2 = steady_run(0, 0, 10, 1000);
        gops2.extend(steady_run(10, 50_000, 25, 1000));
        let relocked = walk_back_to_delay(&gops2, 20_000);
        session.observe(relocked);
        assert_eq!(session.phase(), DelayPhase::Locked);
    }

    // ── AppState-backed integration tests: exercise `build_gop_window`/`compute_raw` against a
    // real ring buffer, the same harness pattern used in `commands.rs`/`project_commands.rs`
    // (`crate::AppState::new(dir)` + a temp data dir).

    fn push_gop(app: &crate::AppState, pts_ms: u64, duration_ms: u64) {
        use crate::buffer::GopBuffer as _;
        let gop = crate::video::Gop::new(
            std::time::Duration::from_millis(pts_ms),
            std::time::Duration::from_millis(pts_ms),
            std::time::Duration::from_millis(duration_ms),
        );
        let pushed = app.buffer.push_next(gop);
        app.stats
            .gops_completed
            .fetch_max(pushed.seq.saturating_add(1), Ordering::SeqCst);
    }

    fn temp_state(tag: &str) -> (crate::AppState, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("rf-delay-test-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        (app, dir)
    }

    #[test]
    fn compute_raw_against_a_real_ring_buffer() {
        let (app, dir) = temp_state("compute-raw");
        for i in 0..20u64 {
            push_gop(&app, i * 1000, 1000);
        }
        let result = compute_raw(&app, 5000);
        assert_eq!(result.state, DelayLockState::Locked);
        assert_eq!(result.target_seq, 14);
        assert_eq!(result.actual_delay_ms, 5000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compute_raw_starts_from_the_newest_stored_seq_after_rewind() {
        let (app, dir) = temp_state("rewind-now");
        for i in 0..20u64 {
            push_gop(&app, i * 1000, 1000);
        }
        use crate::buffer::GopBuffer as _;
        assert_eq!(
            app.buffer.rewind(std::time::Duration::from_secs(5)),
            std::time::Duration::from_secs(5)
        );

        let result = compute_raw(&app, 5000);
        assert_eq!(result.state, DelayLockState::Locked);
        assert_eq!(result.target_seq, 9);
        assert_eq!(result.actual_delay_ms, 5000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compute_raw_with_no_gops_yet_is_warming_up() {
        let (app, dir) = temp_state("no-gops");
        let result = compute_raw(&app, 5000);
        assert_eq!(result.state, DelayLockState::WarmingUp);
        assert_eq!(result.target_seq, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A forward-only `clear_buffer` reseed must still look like a restart to Delay Loop.
    /// `compute_raw` starts from the current ring contents, never from the counter's prior value.
    #[test]
    fn forward_seq_counter_reseed_looks_like_a_restart_not_a_crash() {
        let (app, dir) = temp_state("reseed");
        for i in 0..20u64 {
            push_gop(&app, i * 1000, 1000);
        }
        assert_eq!(compute_raw(&app, 5000).state, DelayLockState::Locked);

        // Simulate clear_buffer's effect: the ring is emptied and the allocator remains ahead of
        // every identity published before the clear.
        app.buffer.clear_and_reseed(25);
        app.stats.gops_completed.store(25, Ordering::SeqCst);
        push_gop(&app, 0, 1000); // one fresh GOP at seq 25

        let result = compute_raw(&app, 5000);
        assert_eq!(result.state, DelayLockState::WarmingUp);
        // Never panics, never resolves into the old (pre-clear) ring contents.
        let _ = std::fs::remove_dir_all(&dir);
    }
}
