//! When recording stops, why, and how it can go on.
//!
//! The page may say "recording" only while groups of pictures reach the disk. Everything that ends
//! that comes through here: the project becomes a draft again, the reason and the last saved time
//! stay in `AppState::recording_stop` until the person starts again, opens another project or closes
//! the message, and the log gets one line.

use crate::buffer::SourceId;
use crate::project_commands::{self, EndedTake};
use crate::rewind::SavedGroup;
use crate::rtmp::CameraTurn;
use crate::spool::GopSpool;
use crate::types::{Project, ProjectStatus, TakeState};
use crate::video::Gop;
use crate::AppState;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::time::{Duration, Instant};

/// Recording stops while this much is still free. The project file and the index of the footage have
/// to fit after the last group, and a write that meets a full disk leaves a torn group behind.
const KEEP_FREE: u64 = 8 * 1024 * 1024;

/// A new recording needs a little more than that, or it would end with its first groups.
const TO_START: u64 = KEEP_FREE + 2 * 1024 * 1024;

/// How long a press on Start Recording waits for the disk to say how much is free.
const ASK_FOR: Duration = Duration::from_secs(1);

/// `recording_space_left_s` while nobody knows.
pub const SPACE_UNKNOWN: u64 = u64::MAX;

#[cfg(all(test, unix))]
pub const DISK_FULL: i32 = libc::ENOSPC;
#[cfg(all(test, windows))]
pub const DISK_FULL: i32 = 112;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopCause {
    DiskFull,
    /// The system refused the write for another reason.
    WriteFailed,
    /// The video belongs to another source than the Take.
    SourceChanged,
    /// Groups arrived faster than they could be handled, and some are gone.
    TooSlow,
    /// OBS stopped sending. Not a failure.
    StreamEnded,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingStop {
    /// A new number for every message, so that closing one does not hide the next.
    pub id: u64,
    pub cause: StopCause,
    /// How much of the Take that ended is on the disk. `None` if it has nothing.
    pub saved_ms: Option<u64>,
    /// Start Recording was pressed, and the recording did not begin.
    pub refused: bool,
}

/// Why a group could not be saved. `step` is a fixed word for the log, never a path or a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failure {
    pub cause: StopCause,
    pub step: &'static str,
    pub os_error: Option<i32>,
}

impl Failure {
    fn new(cause: StopCause, step: &'static str) -> Self {
        Self {
            cause,
            step,
            os_error: None,
        }
    }

    fn io(step: &'static str, error: &io::Error) -> Self {
        let os_error = error.raw_os_error();
        let cause = match os_error {
            Some(code) if means_full(code) => StopCause::DiskFull,
            Some(_) => StopCause::WriteFailed,
            None => StopCause::Unknown,
        };
        Self {
            cause,
            step,
            os_error,
        }
    }
}

/// The disk is full, or this account may not use more of it.
fn means_full(code: i32) -> bool {
    #[cfg(unix)]
    return code == libc::ENOSPC || code == libc::EDQUOT;
    // ERROR_HANDLE_DISK_FULL, ERROR_DISK_FULL, ERROR_DISK_QUOTA_EXCEEDED
    #[cfg(windows)]
    return matches!(code, 39 | 112 | 1295);
}

/// Bytes this account can still write on the disk that holds `path`. `None` if the system does not
/// say, as some network drives do.
pub fn free_space(path: &Path) -> Option<u64> {
    disk_space(path).map(|(_, free)| free)
}

/// Do both folders take their space from the same disk? Parts of one disk can look like several
/// (btrfs subvolumes), so equal numbers count as well.
pub fn same_disk(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let device = |path: &Path| std::fs::metadata(path).ok().map(|info| info.dev());
        if device(a).is_some_and(|dev| device(b) == Some(dev)) {
            return true;
        }
    }
    const WRITTEN_MEANWHILE: u64 = 64 * 1024 * 1024;
    match (disk_space(a), disk_space(b)) {
        (Some(a), Some(b)) => a.0 == b.0 && a.1.abs_diff(b.1) < WRITTEN_MEANWHILE,
        _ => false,
    }
}

/// The size of the disk that holds `path`, and what this account can still write there.
#[cfg(unix)]
fn disk_space(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: path ends with a zero byte, and statvfs fills stat when it returns 0.
    let stat = unsafe {
        if libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) != 0 {
            return None;
        }
        stat.assume_init()
    };
    let unit = match stat.f_frsize as u64 {
        0 => stat.f_bsize as u64,
        unit => unit,
    };
    (stat.f_blocks != 0 && unit != 0).then(|| {
        let bytes = |blocks: u64| blocks.saturating_mul(unit);
        (bytes(stat.f_blocks as u64), bytes(stat.f_bavail as u64))
    })
}

#[cfg(windows)]
fn disk_space(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    let mut total = 0u64;
    // SAFETY: path ends with a zero, both numbers outlive the call, and the last result may be null.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut free,
            &mut total,
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some((total, free))
}

/// The last answer of the disk that holds the footage. A network drive can take minutes to answer, so
/// the question is asked on a thread of its own, one at a time, and nobody who receives groups waits.
pub struct DiskWatch {
    free: AtomicU64,
    asking: AtomicBool,
}

impl Default for DiskWatch {
    fn default() -> Self {
        Self {
            free: AtomicU64::new(SPACE_UNKNOWN),
            asking: AtomicBool::new(false),
        }
    }
}

impl DiskWatch {
    fn last(&self) -> Option<u64> {
        Some(self.free.load(SeqCst)).filter(|free| *free != SPACE_UNKNOWN)
    }
}

fn ask_the_disk(app: &AppState) {
    if app.disk.asking.swap(true, SeqCst) {
        return;
    }
    let (watch, ask, data_dir) = (app.disk.clone(), app.free_space, app.data_dir.clone());
    let asked = std::thread::Builder::new()
        .name("rf-disk-space".into())
        .spawn(move || {
            // The footage can lie on another disk than the projects, for example through a link.
            let footage = data_dir.join("spool");
            let free = ask(&footage).or_else(|| ask(&data_dir));
            watch.free.store(free.unwrap_or(SPACE_UNKNOWN), SeqCst);
            watch.asking.store(false, SeqCst);
        });
    if asked.is_err() {
        app.disk.asking.store(false, SeqCst);
    }
}

/// An answer from now, if the disk gives one in time.
fn free_now(app: &AppState) -> Option<u64> {
    let until = Instant::now() + ASK_FOR;
    ask_the_disk(app);
    while app.disk.asking.load(SeqCst) {
        if Instant::now() > until {
            return None;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    app.disk.last()
}

/// Tracks pre-pause groups and deferred resume boundaries draining through the RTMP event queue
/// so Pause returns to the UI at once while capture commands wait (in FIFO order, with a bounded
/// timeout, only for the ticket newest at press time) and run before the next post-pause group.
#[derive(Default)]
pub struct PauseBarrier {
    state: std::sync::Mutex<BarrierState>,
    notify: tokio::sync::Notify,
}

#[derive(Default)]
struct BarrierState {
    requested: u64,
    settled: u64,
    started_ms: u64,
    next_id: u64,
    /// FIFO queue of waiting commands: `(target_ticket, waiter_id)`. Because `requested` only
    /// grows under this mutex, entries are always non-decreasing in `target_ticket`.
    waiters: std::collections::VecDeque<(u64, u64)>,
    /// True while a command holds the turn to apply its in-memory mutation after settling.
    active: bool,
}

fn epoch_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PauseStart {
    pub epoch: u64,
    pub ticket: u64,
}

/// Held by a capture command from the moment its barrier ticket settles until its in-memory
/// project mutation finishes (released before slow disk I/O).
pub struct BarrierGuard<'a> {
    barrier: Option<&'a PauseBarrier>,
}

impl Drop for BarrierGuard<'_> {
    fn drop(&mut self) {
        if let Some(barrier) = self.barrier.take() {
            let mut st = barrier.state();
            st.active = false;
            drop(st);
            barrier.notify.notify_waiters();
        }
    }
}

/// Removes a queued waiter entry if the awaiting future times out or is cancelled.
struct WaiterRegistration<'a> {
    barrier: &'a PauseBarrier,
    id: u64,
    armed: bool,
}

impl Drop for WaiterRegistration<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut st = self.barrier.state();
            st.waiters.retain(|&(_, wid)| wid != self.id);
            drop(st);
            self.barrier.notify.notify_waiters();
        }
    }
}

impl PauseBarrier {
    fn state(&self) -> std::sync::MutexGuard<'_, BarrierState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn request_next(&self) -> u64 {
        let mut st = self.state();
        st.requested += 1;
        let ticket = st.requested;
        if st.started_ms == 0 {
            st.started_ms = epoch_now_ms();
        }
        ticket
    }

    pub fn settle(&self, ticket: u64) {
        let mut st = self.state();
        st.settled = st.settled.max(ticket);
        if st.settled >= st.requested {
            st.started_ms = 0;
        }
        drop(st);
        self.notify.notify_waiters();
    }

    pub fn cancel_all(&self) {
        let mut st = self.state();
        st.settled = st.requested;
        st.started_ms = 0;
        drop(st);
        self.notify.notify_waiters();
    }

    pub fn is_pending(&self) -> bool {
        let st = self.state();
        st.settled < st.requested
    }

    pub fn pending_elapsed_ms(&self) -> u64 {
        let st = self.state();
        if st.settled >= st.requested || st.started_ms == 0 {
            0
        } else {
            epoch_now_ms().saturating_sub(st.started_ms)
        }
    }

    /// Enter the FIFO command turn for the ticket that was newest when this command was pressed.
    /// Waits without holding any lock until all earlier commands finish and that ticket settles,
    /// or recording ends, or `limit` elapses. Hold the returned guard only for the in-memory
    /// project change, never across disk I/O.
    pub async fn enter<'a>(
        &'a self,
        app: &AppState,
        limit: Duration,
    ) -> Result<BarrierGuard<'a>, String> {
        let (target, id) = {
            let mut st = self.state();
            if !app.assignment_started.load(SeqCst) && !st.active && st.waiters.is_empty() {
                return Ok(BarrierGuard { barrier: None });
            }
            let target = st.requested;
            let id = st.next_id;
            st.next_id += 1;
            st.waiters.push_back((target, id));
            (target, id)
        };
        let mut reg = WaiterRegistration {
            barrier: self,
            id,
            armed: true,
        };
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let notified = self.notify.notified();
            {
                let mut st = self.state();
                if !app.assignment_started.load(SeqCst) {
                    st.waiters.retain(|&(_, wid)| wid != id);
                    reg.armed = false;
                    drop(st);
                    self.notify.notify_waiters();
                    return Ok(BarrierGuard { barrier: None });
                }
                if !st.active && st.waiters.front() == Some(&(target, id)) && st.settled >= target {
                    st.waiters.pop_front();
                    st.active = true;
                    reg.armed = false;
                    return Ok(BarrierGuard {
                        barrier: Some(self),
                    });
                }
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                let mut st = self.state();
                if !app.assignment_started.load(SeqCst) {
                    st.waiters.retain(|&(_, wid)| wid != id);
                    reg.armed = false;
                    drop(st);
                    self.notify.notify_waiters();
                    return Ok(BarrierGuard { barrier: None });
                }
                if !st.active && st.waiters.front() == Some(&(target, id)) && st.settled >= target {
                    st.waiters.pop_front();
                    st.active = true;
                    reg.armed = false;
                    return Ok(BarrierGuard {
                        barrier: Some(self),
                    });
                }
                return Err(crate::project_commands::PAUSE_FINISHING_REASON.into());
            }
        }
    }

    /// Wait without holding any lock until every command whose target ticket is already settled
    /// has finished its in-memory mutation, so the next post-pause group sees their changes.
    /// Never waits for commands targeting a later ticket that only this receiver can reach.
    pub async fn yield_to_commands(&self) {
        loop {
            let notified = self.notify.notified();
            {
                let st = self.state();
                let ready = st.active
                    || st
                        .waiters
                        .front()
                        .is_some_and(|&(target, _)| target <= st.settled);
                if !ready {
                    return;
                }
            }
            notified.await;
        }
    }

    #[cfg(test)]
    pub async fn wait(&self, app: &AppState, limit: Duration) -> Result<(), String> {
        let _guard = self.enter(app, limit).await?;
        Ok(())
    }
}

/// One finished group, as the receiver published it.
pub struct IncomingGop<'a> {
    pub seq: u64,
    pub epoch_id: u32,
    pub source_id: SourceId,
    pub pts_ms: u64,
    /// True when delivered from the RTMP capture queue (where paused packets never build a group,
    /// so every queued group belongs to the unpaused recording even if Pause was pressed since).
    pub from_queue: bool,
    /// Pause epoch on the first complete group built after a pause/resume transition (`None` otherwise).
    pub after_pause_epoch: Option<u64>,
    pub gop: &'a Gop,
}

#[derive(Default)]
pub struct Committed {
    /// The project if it changed. The caller saves it and tells the page.
    pub project: Option<Project>,
    /// Recording has just ended because this group could not be saved.
    pub stopped: bool,
}

/// Save one group and let the Take grow by it, or end the recording.
pub fn commit(app: &AppState, incoming: IncomingGop<'_>) -> Committed {
    let armed = app.assignment_started.load(SeqCst);
    // Groups already built before Pause and delivered via the capture queue still belong to the
    // Take. Direct sync callers without the queue keep legacy `is_paused` gating.
    let paused = !incoming.from_queue && app.is_paused.load(SeqCst);
    let saved = if armed && !paused {
        save(app, &incoming)
    } else {
        Ok(())
    };
    let mut steps = Vec::new();
    let applied = project_commands::after_durable_gop_commit(
        &app.assignment_started,
        &app.recording_integrity_error,
        armed,
        paused,
        saved,
        || {
            let length_ms = incoming.gop.duration.as_millis() as u64;
            if !armed || paused {
                app.last_group_end_ms
                    .store(incoming.pts_ms + length_ms, SeqCst);
                return Ok(None);
            }
            // The first group after Resume continues the Take. Queued events carry the pause epoch
            // they resumed from, so pre-pause groups cannot steal `resume_pending` and an earlier
            // Resume's first group cannot clear a later Resume's `resume_pending`.
            let resume_continue = if incoming.from_queue {
                if let Some(epoch) = incoming.after_pause_epoch {
                    let _ = app
                        .resume_pending
                        .compare_exchange(epoch, 0, SeqCst, SeqCst);
                    true
                } else {
                    false
                }
            } else {
                incoming.after_pause_epoch.is_some() || app.resume_pending.swap(0, SeqCst) != 0
            };
            let mut project = app
                .project
                .write()
                .map_err(|_| Failure::new(StopCause::Unknown, "project_lock"))?;
            let mut last_end_ms = None;
            if let Ok(mut groups) = app.saved_groups.lock() {
                last_end_ms = groups.end_of_running(&project);
                groups.push(SavedGroup {
                    seq: incoming.seq,
                    source: incoming.source_id,
                    pts_ms: incoming.pts_ms,
                    length_ms,
                    after_pause: resume_continue,
                });
            }
            // The Take is bound to the source of this group, never to whichever is active now.
            project_commands::live_apply_gop(
                &mut project,
                false,
                incoming.seq,
                incoming.pts_ms,
                length_ms,
                last_end_ms,
                resume_continue,
                incoming.source_id,
                &now(),
            )
            .map(|changed| {
                changed.then(|| {
                    steps = crate::marks::settle(
                        app,
                        &mut project,
                        incoming.seq,
                        incoming.pts_ms,
                        length_ms,
                    );
                    project.clone()
                })
            })
            .map_err(|_| Failure::new(StopCause::SourceChanged, "take_source"))
        },
    );
    // The list of steps is locked before the project everywhere, so not inside.
    for before in steps {
        project_commands::push_undo(app, before);
    }
    match applied.and_then(|applied| applied) {
        Ok(project) => {
            if project.is_some() {
                note_space_left(app);
            }
            settle(app);
            Committed {
                project,
                stopped: false,
            }
        }
        Err(failure) => Committed {
            project: fail(app, &failure),
            stopped: true,
        },
    }
}

fn save(app: &AppState, incoming: &IncomingGop<'_>) -> Result<(), Failure> {
    let mut slot = app
        .spool
        .lock()
        .map_err(|_| Failure::new(StopCause::Unknown, "footage_lock"))?;
    let spool = slot
        .as_mut()
        .ok_or(Failure::new(StopCause::Unknown, "footage_missing"))?;
    // The answer is from the last group. If the disk filled up since, the write itself fails.
    let needed = KEEP_FREE + incoming.gop.total_size() as u64;
    if app.disk.last().is_some_and(|free| free < needed) {
        return Err(Failure::new(StopCause::DiskFull, "space"));
    }
    let epoch = app
        .buffer
        .codec_epoch(incoming.epoch_id)
        .ok_or(Failure::new(StopCause::Unknown, "codec_missing"))?;
    // The spool refuses groups of another source, so a Take never grows by footage it cannot prove.
    spool
        .append_evidenced_from_source(
            incoming.seq,
            incoming.epoch_id,
            incoming.gop,
            &epoch,
            incoming.source_id,
        )
        .map_err(|error| Failure::io("write", &error))
}

/// End the recording because of a failure.
fn fail(app: &AppState, failure: &Failure) -> Option<Project> {
    app.recording_integrity_error.store(true, SeqCst);
    // With "a new Segment for every start", the place of the last Take does not matter.
    let new_segment = app
        .settings
        .read()
        .is_ok_and(|settings| settings.start_recording_new_segment);
    let (project, ended) = end(app, None, !new_segment);
    tell(app, failure.cause, ended, false);
    log_stop(failure.cause, failure.step, failure.os_error, ended);
    project
}

/// Events were lost on the way from the receiver, so there may be a hole in the Take.
/// Returns whether a recording ended, and the project to save and show.
pub fn events_lost(app: &AppState) -> (bool, Option<Project>) {
    if !app.assignment_started.load(SeqCst) {
        return (false, None);
    }
    let failure = Failure::new(StopCause::TooSlow, "events_lost");
    (true, fail(app, &failure))
}

/// OBS stopped sending.
pub fn stream_stopped(app: &AppState, last_pts_ms: u64) -> Option<Project> {
    let was_recording = app.assignment_started.load(SeqCst);
    let finished = finish_index(app);
    let (project, ended) = end(app, Some(last_pts_ms), false);
    let (cause, step, os_error) = match finished {
        Ok(()) => (StopCause::StreamEnded, "stream", None),
        Err(failure) => {
            app.recording_integrity_error.store(true, SeqCst);
            (failure.cause, failure.step, failure.os_error)
        }
    };
    if was_recording {
        tell(app, cause, ended, false);
    }
    if was_recording || cause != StopCause::StreamEnded {
        log_stop(cause, step, os_error, ended);
    }
    project
}

/// How long quitting waits in total for queued footage to drain and the final project save.
pub const EXIT_LIMIT: Duration = Duration::from_secs(10);

/// Quitting ends the connection to OBS, so that the pictures since the last keyframe become a group too
/// and the recording ends like any other. No new stream comes in while the result is held. Waits
/// while recording is still armed (including when OBS already stopped while groups drain in the queue).
pub async fn end_the_stream(app: &AppState, deadline: Instant) -> CameraTurn {
    let held = app.rtmp_server.camera_turn();
    while app.assignment_started.load(SeqCst) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    held
}

/// The last word before the app ends: no Take grows, the index is complete, and the newest project is on
/// the disk. A save that is still running comes first.
pub fn finish(app: &AppState) {
    if app.assignment_started.load(SeqCst) {
        stream_stopped(app, app.stats.last_timestamp_ms.load(SeqCst));
    } else if let Err(failure) = finish_index(app) {
        log_stop(failure.cause, failure.step, failure.os_error, None);
    }
    settle(app);
    app.saver.close();
    project_commands::autosave_project(app);
}

/// Do blocking work, but wait for it no longer than `limit`. Returns whether it was done by then.
pub async fn in_time(limit: Duration, work: impl FnOnce() + Send + 'static) -> bool {
    let done = tokio::time::timeout(limit, tokio::task::spawn_blocking(work)).await;
    matches!(done, Ok(Ok(())))
}

/// Late codec headers and the last assignments go into the index beside the footage.
fn finish_index(app: &AppState) -> Result<(), Failure> {
    let mut slot = app
        .spool
        .lock()
        .map_err(|_| Failure::new(StopCause::Unknown, "footage_lock"))?;
    let Some(spool) = slot.as_mut() else {
        return Ok(());
    };
    spool
        .merge_codec_sidecar(&app.buffer.codec_epochs())
        .and_then(|()| spool.flush_codec_sidecar())
        .map_err(|error| Failure::io("index", &error))
}

/// No Take grows after this, and nothing of the pause survives it: Resume could not continue anything.
fn end(
    app: &AppState,
    ended_ms: Option<u64>,
    keep_place: bool,
) -> (Option<Project>, Option<EndedTake>) {
    // The flag and the project change under one lock, here and in `arm`. A start that comes at the
    // same moment is either before or after this, never half.
    let project = app.project.write();
    app.assignment_started.store(false, SeqCst);
    app.resume_pending.store(0, SeqCst);
    app.is_paused.store(false, SeqCst);
    app.pause_barrier.cancel_all();
    app.recording_space_left_s.store(SPACE_UNKNOWN, SeqCst);
    let Ok(mut project) = project else {
        return (None, None);
    };
    crate::marks::end(app, &mut project);
    let ended = project_commands::live_end_recording(&mut project, ended_ms, keep_place, &now());
    (Some(project.clone()), ended)
}

fn tell(app: &AppState, cause: StopCause, ended: Option<EndedTake>, refused: bool) {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    if let Ok(mut stop) = app.recording_stop.lock() {
        *stop = Some(RecordingStop {
            id: NEXT.fetch_add(1, SeqCst),
            cause,
            saved_ms: ended.map(|take| take.saved_ms),
            refused,
        });
    }
}

pub fn forget_stop(app: &AppState) {
    if let Ok(mut stop) = app.recording_stop.lock() {
        *stop = None;
    }
}

fn log_stop(cause: StopCause, step: &'static str, os_error: Option<i32>, ended: Option<EndedTake>) {
    let last_group = ended.map(|take| take.last_group);
    let saved_ms = ended.map(|take| take.saved_ms);
    if cause == StopCause::StreamEnded {
        tracing::info!(name: "rf.recording_end", code=?cause, step, last_group, saved_ms, "Recording ended with the stream");
    } else {
        tracing::error!(name: "rf.recording_failed", code=?cause, step, os_error, last_group, saved_ms, "Recording is not possible");
    }
}

/// Make sure that the next group can be saved, before the project says that it is recording.
///
/// A file with a failed write is never continued. It keeps every group that was saved and moves to
/// the read-only ones, and a new file takes over. Both belong to the same source, and group numbers
/// only go up, so a Take finds its footage in either.
pub fn prepare(app: &AppState) -> Result<(), Failure> {
    if free_now(app).is_some_and(|free| free < TO_START) {
        return Err(Failure::new(StopCause::DiskFull, "space"));
    }
    let source = app.buffer.source_id();
    let mut active = app
        .spool
        .lock()
        .map_err(|_| Failure::new(StopCause::Unknown, "footage_lock"))?;
    let usable = active
        .as_ref()
        .is_some_and(|spool| spool.can_append() && spool.source_id() == Some(source));
    if !usable {
        if let Some(old) = active.as_mut() {
            if let Err(error) = old.flush_codec_sidecar() {
                let failure = Failure::io("index", &error);
                if failure.cause == StopCause::DiskFull {
                    return Err(failure);
                }
                // The footage is safe, and a disk that stays broken shows with the next file.
                tracing::warn!(name: "rf.recording_index", os_error=failure.os_error);
            }
        }
        let fresh = GopSpool::create_session(&app.data_dir, source)
            .map_err(|error| Failure::io("create", &error))?;
        if let Some(old) = active.replace(fresh) {
            app.archived_spools
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(old);
        }
    }
    let Some(spool) = active.as_mut() else {
        return Err(Failure::new(StopCause::Unknown, "footage_missing"));
    };
    // With the headers known so far, the first group can already belong to a later codec epoch.
    spool
        .merge_codec_sidecar(&app.buffer.codec_epochs())
        .map_err(|error| Failure::io("index", &error))
}

/// Start Recording was pressed, and nothing could be saved. Every press gets its own answer.
pub fn refused(app: &AppState, failure: &Failure) {
    tell(app, failure.cause, None, true);
    log_stop(failure.cause, failure.step, failure.os_error, None);
}

/// Recording begins with the next group. Returns whether it was going on already.
pub fn arm(app: &AppState, new_segment: bool) -> Result<bool, String> {
    let mut project = app.project.write().map_err(|error| error.to_string())?;
    if app.assignment_started.swap(true, SeqCst) {
        return Ok(true);
    }
    // Nothing of an earlier pause may hold back the first group.
    app.is_paused.store(false, SeqCst);
    app.resume_pending.store(0, SeqCst);
    project_commands::live_start_segment(&mut project, new_segment, &now());
    // The Take comes with its first group and is stamped with this press then.
    if let Some(press) = project_commands::press_stream_ms(app) {
        project.pending_press_started_ms = Some(press);
    }
    started(app);
    Ok(false)
}

/// Begin a pause immediately without waiting on disk writes: sets `is_paused`, bumps the pause
/// epoch, and arms `pause_barrier`. The caller sends `PauseReached { epoch, ticket }` through the
/// event queue so already-built pre-pause groups commit before `pause_reached` clamps open marks.
pub fn begin_pause(app: &AppState, only_a_recording: bool) -> Result<Option<PauseStart>, String> {
    if only_a_recording && !app.assignment_started.load(SeqCst) {
        return Ok(None);
    }
    app.resume_pending.store(0, SeqCst);
    let paused_now = !app.is_paused.swap(true, SeqCst);
    if !paused_now {
        return Ok(None);
    }
    // The receiver compares this, so it also notices a pause during which nothing arrived.
    let epoch = app.stats.pauses.fetch_add(1, SeqCst) + 1;
    let ticket = app.pause_barrier.request_next();
    Ok(Some(PauseStart { epoch, ticket }))
}

/// Called once every complete group built before Pause `epoch` has committed from the queue.
/// Holds marks from the discarded partial open group and wakes commands waiting on the barrier.
pub fn pause_reached(app: &AppState, epoch: u64, ticket: u64) -> Option<Project> {
    let mut changed = None;
    if let Ok(mut project) = app.project.write() {
        if crate::marks::hold(app, &mut project, epoch) {
            changed = Some(project.clone());
        }
    }
    app.pause_barrier.settle(ticket);
    changed
}

/// Apply a deferred "Pause creates a Segment" boundary once queued pre-pause groups have landed in
/// the Segment before the pause, and settle its barrier ticket. Skips opening a segment if a newer
/// recording run has already started.
pub fn resume_reached(
    app: &AppState,
    new_segment: bool,
    press_ms: Option<u64>,
    ticket: u64,
    recording_run: u64,
) -> Option<Project> {
    let mut changed = None;
    if new_segment && app.assignment_started.load(SeqCst) {
        if let Ok(mut project) = app.project.write() {
            if project.recording_run == recording_run {
                let before = project.clone();
                project_commands::live_resume(&mut project, true, &now());
                project_commands::stamp_press_boundary(&before, &mut project, press_ms);
                changed = Some(project.clone());
            }
        }
    }
    app.pause_barrier.settle(ticket);
    changed
}

/// Hold the groups back synchronously (for callers without an async event queue).
pub fn pause(app: &AppState, only_a_recording: bool) -> Result<bool, String> {
    let Some(started) = begin_pause(app, only_a_recording)? else {
        return Ok(false);
    };
    let _ = pause_reached(app, started.epoch, started.ticket);
    Ok(true)
}

pub struct Resumed {
    pub was_paused: bool,
    /// The project if Resume opened a new Segment.
    pub project: Option<Project>,
}

/// Let the groups through again. Only a recording gets a new Segment from this.
pub fn resume(app: &AppState, new_segment: bool) -> Result<Resumed, String> {
    let press = project_commands::press_stream_ms(app);
    let mut project = app.project.write().map_err(|error| error.to_string())?;
    let armed = app.assignment_started.load(SeqCst);
    // The latch comes first, stamped with this pause epoch so an earlier Resume's first group
    // cannot clear it.
    let epoch = if armed && !new_segment {
        app.stats.pauses.load(SeqCst).max(1)
    } else {
        0
    };
    app.resume_pending.store(epoch, SeqCst);
    if !app.is_paused.swap(false, SeqCst) {
        app.resume_pending.store(0, SeqCst);
        return Ok(Resumed {
            was_paused: false,
            project: None,
        });
    }
    let mut changed = None;
    if armed && new_segment {
        let before = project.clone();
        project_commands::live_resume(&mut project, true, &now());
        // Like the other actions that begin a new Take, it is stamped with the press.
        project_commands::stamp_press_boundary(&before, &mut project, press);
        changed = Some(project.clone());
    }
    Ok(Resumed {
        was_paused: true,
        project: changed,
    })
}

/// The project after an action, as it is now. A recording can have ended since the action changed it,
/// and an action that began a Take can even have come after that. Nothing may look recorded then.
pub fn after_action(app: &AppState) -> Result<Project, String> {
    let mut project = app.project.write().map_err(|error| error.to_string())?;
    let claims =
        project.recording_take_id.is_some() || matches!(project.status, ProjectStatus::Recording);
    if claims && !app.assignment_started.load(SeqCst) {
        project_commands::live_end_recording(&mut project, None, true, &now());
    }
    Ok(project.clone())
}

fn started(app: &AppState) {
    forget_stop(app);
    app.recording_integrity_error.store(false, SeqCst);
    app.recording_space_left_s.store(SPACE_UNKNOWN, SeqCst);
    let next_group = app.stats.gops_completed.load(SeqCst);
    tracing::info!(name: "rf.recording_start", next_group, "Recording started");
}

/// After a failure the index of the footage may only exist in memory. Write it as soon as there is room.
pub fn settle(app: &AppState) {
    // A file that was replaced after a failure can still owe a part of its index. Without it, the last
    // groups in it could not be used after the next launch.
    if let Ok(mut archived) = app.archived_spools.lock() {
        archived.iter_mut().for_each(write_index);
    }
    if !app.assignment_started.load(SeqCst) && app.recording_integrity_error.load(SeqCst) {
        if let Ok(mut slot) = app.spool.lock() {
            slot.iter_mut().for_each(write_index);
        }
    }
}

fn write_index(spool: &mut GopSpool) {
    if spool.sidecar_pending() {
        // It is tried again with the next group and at exit.
        let _ = spool.flush_codec_sidecar();
    }
}

/// How long the disk lasts at the bitrate of this stream.
fn note_space_left(app: &AppState) {
    let bytes = app.stats.bytes_received.load(SeqCst);
    let ms = app.stats.streaming_duration_ms();
    let left = app.disk.last().filter(|_| bytes > 0 && ms > 0);
    let seconds = left.map_or(SPACE_UNKNOWN, |free| {
        let usable = u128::from(free.saturating_sub(KEEP_FREE));
        (usable * u128::from(ms) / (u128::from(bytes) * 1000)) as u64
    });
    app.recording_space_left_s.store(seconds, SeqCst);
    ask_the_disk(app);
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// Count again if an action could have changed the number.
pub fn check_footage_again(app: &AppState) {
    if app.takes_missing_footage.load(SeqCst) > 0 {
        check_footage(app);
    }
}

/// Count the Takes of the open project that lost footage. The first and the last group tell: a Take is
/// one piece of one file, and damage hides everything behind it.
pub fn check_footage(app: &AppState) {
    let takes: Vec<_> = match app.project.read() {
        Ok(project) => project
            .segments
            .iter()
            .flat_map(|segment| &segment.takes)
            .filter(|take| {
                take.duration_ms > 0
                    && take.media_source_id.is_some()
                    && !matches!(take.state, TakeState::Discarded | TakeState::Abandoned)
            })
            .map(|take| (take.media_source_id.clone(), take.buffer_range.clone()))
            .collect(),
        Err(_) => return,
    };
    let active = app.spool.lock();
    let archived = app.archived_spools.lock();
    let (Ok(active), Ok(archived)) = (active, archived) else {
        return;
    };
    let holds = |source: &Option<String>, seq: u64| {
        active
            .iter()
            .chain(archived.iter())
            .any(|spool| spool.source_id().map(|id| id.to_hex()) == *source && spool.holds(seq))
    };
    let missing = takes
        .iter()
        .filter(|(source, range)| {
            !holds(source, range.first_gop_index) || !holds(source, range.last_gop_index)
        })
        .count() as u32;
    if missing > 0 {
        tracing::warn!(name: "rf.footage_missing", takes = missing, "Footage of the open project is missing");
    }
    app.takes_missing_footage.store(missing, SeqCst);
}

/// The person has read why recording stopped.
#[tauri::command]
pub async fn recording_stop_dismiss(app: tauri::State<'_, AppState>) -> Result<(), String> {
    forget_stop(&app);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::GopBuffer as _;
    use crate::video::MediaFrame;

    const PLENTY: u64 = 1 << 40;

    struct Recorder {
        app: AppState,
        dir: tempfile::TempDir,
        pts_ms: u64,
        saves_itself: bool,
    }

    impl Recorder {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let mut app = AppState::new(dir.path().to_path_buf());
            app.free_space = |_| Some(PLENTY);
            free_now(&app);
            app.buffer.set_avc_sequence_header(vec![1, 2, 3]);
            app.buffer.set_aac_sequence_header(vec![4, 5]);
            Self {
                app,
                dir,
                pts_ms: 0,
                saves_itself: true,
            }
        }

        /// What Start Recording does with the state.
        fn press_start(&self) -> Result<(), Failure> {
            prepare(&self.app).inspect_err(|failure| refused(&self.app, failure))?;
            assert_eq!(arm(&self.app, false), Ok(false));
            Ok(())
        }

        /// One second of video arrives. Large frames go to the file directly, small ones through
        /// the write buffer, so a full disk can meet either.
        fn second(&mut self) -> Committed {
            let frame = |data: Vec<u8>, is_video| MediaFrame {
                data,
                timestamp_ms: self.pts_ms as u32,
                is_video,
            };
            let mark = (self.pts_ms / 1000) as u8;
            let gop = Gop {
                frames: vec![
                    frame(vec![mark; 40_000], true),
                    frame(vec![mark; 90], false),
                    frame(vec![mark; 700], true),
                ],
                pts: Duration::from_millis(self.pts_ms),
                dts: Duration::from_millis(self.pts_ms),
                duration: Duration::from_millis(1000),
                video_codec: Default::default(),
                audio_codec: Default::default(),
                arrival_time_us: 0,
            };
            let pushed = self.app.buffer.push_next(gop.clone());
            let committed = commit(
                &self.app,
                IncomingGop {
                    seq: pushed.seq,
                    epoch_id: pushed.epoch_id,
                    source_id: pushed.source_id,
                    pts_ms: self.pts_ms,
                    from_queue: false,
                    after_pause_epoch: None,
                    gop: &gop,
                },
            );
            if self.saves_itself && committed.project.is_some() {
                project_commands::autosave_project(&self.app);
            }
            self.pts_ms += 1000;
            committed
        }

        fn free(&mut self, ask: fn(&Path) -> Option<u64>) {
            free_now(&self.app);
            self.app.free_space = ask;
            free_now(&self.app);
        }

        fn disk_takes(&self, bytes: Option<usize>) {
            self.app.spool.lock().unwrap().as_mut().unwrap().room = bytes;
        }

        fn footage_file(&self) -> std::path::PathBuf {
            let spool = self.app.spool.lock().unwrap();
            spool.as_ref().unwrap().path().to_path_buf()
        }

        fn stop(&self) -> Option<Told> {
            let stop = self.app.recording_stop.lock().unwrap();
            stop.map(|stop| (stop.cause, stop.saved_ms, stop.refused))
        }

        fn project(&self) -> Project {
            self.app.project.read().unwrap().clone()
        }
    }

    /// Cause, saved time, and whether it answers a press.
    type Told = (StopCause, Option<u64>, bool);

    fn disk_full(saved_ms: Option<u64>) -> Option<Told> {
        Some((StopCause::DiskFull, saved_ms, false))
    }

    /// The groups of every Take, read back from the disk only.
    fn takes_on_disk(dir: &Path, project: &Project) -> Vec<Vec<u8>> {
        let mut files: Vec<_> = GopSpool::existing_paths(dir)
            .iter()
            .map(|path| GopSpool::open(path).unwrap())
            .collect();
        let mut takes = Vec::new();
        for take in project.segments.iter().flat_map(|s| &s.takes) {
            let range = &take.buffer_range;
            let mut marks = Vec::new();
            for file in &mut files {
                for (seq, gop) in file
                    .read_range(range.first_gop_index, range.last_gop_index)
                    .unwrap()
                {
                    let epochs = file.epoch_ids_for_seq_range(seq, seq);
                    assert!(
                        epochs == [Some(0)],
                        "group {seq} has no codec proof: {epochs:?}"
                    );
                    assert!(gop
                        .frames
                        .iter()
                        .all(|f| f.data.iter().all(|b| *b == f.data[0])));
                    marks.push(gop.frames[0].data[0]);
                }
            }
            takes.push(marks);
        }
        takes
    }

    #[test]
    fn a_full_disk_in_the_middle_of_a_take_ends_the_recording() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        for _ in 0..9 {
            assert!(!r.second().stopped);
        }
        r.disk_takes(Some(20_000));
        let failed = r.second();

        assert!(failed.stopped);
        let shown = failed.project.expect("the page is told at once");
        assert_eq!(shown.status, ProjectStatus::Draft);
        assert_eq!(shown.recording_take_id, None);
        assert_eq!(shown.segments[0].takes[0].duration_ms, 9_000);
        assert_eq!(r.stop(), disk_full(Some(9_000)));
        assert!(!r.app.assignment_started.load(SeqCst));
        assert!(r.app.recording_integrity_error.load(SeqCst));

        // More video changes nothing, and the reason stays.
        assert!(!r.second().stopped);
        assert_eq!(r.project().segments[0].takes[0].duration_ms, 9_000);
        assert_eq!(r.stop(), disk_full(Some(9_000)));
    }

    /// The disk can fill at any byte of a group.
    #[test]
    fn earlier_footage_stays_byte_for_byte_and_a_new_take_can_begin() {
        for room in [0, 1, 7, 36, 45, 8_192, 20_000, 40_050, 40_800] {
            let mut r = Recorder::new();
            r.press_start().unwrap();
            for _ in 0..4 {
                r.second();
            }
            let first = r.footage_file();
            let before = std::fs::read(&first).unwrap();
            r.disk_takes(Some(room));
            assert!(r.second().stopped, "room {room}");
            assert_eq!(std::fs::read(&first).unwrap(), before, "room {room}");

            // Room is made. No new stream is needed.
            r.disk_takes(None);
            r.second();
            r.press_start().unwrap();
            assert_eq!(r.stop(), None);
            assert!(!r.app.recording_integrity_error.load(SeqCst));
            for _ in 0..3 {
                assert!(!r.second().stopped, "room {room}");
            }
            assert_ne!(r.footage_file(), first, "a torn file is not continued");
            assert_eq!(std::fs::read(&first).unwrap(), before, "room {room}");

            let project = stream_stopped(&r.app, r.pts_ms).unwrap();
            assert_eq!(project.segments.len(), 1);
            assert_eq!(
                takes_on_disk(r.dir.path(), &project),
                [vec![0, 1, 2, 3], vec![6, 7, 8]],
                "room {room}"
            );
        }
    }

    #[test]
    fn the_index_of_a_replaced_file_is_written_later() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        for _ in 0..4 {
            r.second();
        }
        // The index cannot be replaced while a folder is in its place.
        let index = crate::spool::sidecar_path(&r.footage_file());
        std::fs::remove_file(&index).unwrap();
        std::fs::create_dir(&index).unwrap();
        r.disk_takes(Some(10));
        assert!(r.second().stopped);
        r.press_start().unwrap();
        r.second();
        std::fs::remove_dir(&index).unwrap();
        r.second();
        let project = stream_stopped(&r.app, r.pts_ms).unwrap();
        assert_eq!(
            takes_on_disk(r.dir.path(), &project),
            [vec![0, 1, 2, 3], vec![5, 6]]
        );
    }

    #[test]
    fn quitting_in_the_middle_of_a_take_keeps_all_of_it() {
        for paused in [false, true] {
            let mut r = Recorder::new();
            let id = project_commands::create_project_impl(&r.app, "Quit")
                .unwrap()
                .id;
            r.press_start().unwrap();
            for _ in 0..3 {
                r.second();
            }
            // The last groups are not in the project file yet, and its disk is slow.
            r.saves_itself = false;
            r.app.slow_save_ms.store(100, SeqCst);
            for _ in 0..2 {
                r.second();
            }
            if paused {
                pause(&r.app, true).unwrap();
            }
            finish(&r.app);

            let dir = project_commands::project_dir_for(r.dir.path(), id);
            let saved = crate::storage::load_project(&dir).unwrap();
            assert_eq!(saved.status, ProjectStatus::Draft);
            assert_eq!(saved.recording_take_id, None);
            assert_eq!(
                takes_on_disk(r.dir.path(), &saved),
                [vec![0, 1, 2, 3, 4]],
                "paused: {paused}"
            );
        }
    }

    #[test]
    fn quitting_waits_for_a_save_that_is_under_way() {
        let r = Recorder::new();
        let app = &r.app;
        app.slow_save_ms.store(300, SeqCst);
        std::thread::scope(|scope| {
            scope.spawn(|| project_commands::autosave_project(app));
            std::thread::sleep(Duration::from_millis(50));
            app.project.write().unwrap().name = "Newest".into();
            finish(app);
        });
        let saved = crate::storage::load_project(&r.dir.path().join("autosave")).unwrap();
        assert_eq!(saved.name, "Newest");
        assert_eq!(app.saves.load(SeqCst), 2);
    }

    #[tokio::test]
    async fn quitting_does_not_wait_for_ever() {
        let began = Instant::now();
        let limit = Duration::from_millis(100);
        assert!(!in_time(limit, || std::thread::sleep(Duration::from_millis(700))).await);
        assert!(began.elapsed() < Duration::from_millis(500));
        assert!(in_time(limit, || {}).await);
    }

    /// Prints the numbers for the pull request: `--nocapture`.
    #[test]
    fn a_slow_project_disk_does_not_hold_up_the_groups() {
        let mut r = Recorder::new();
        r.saves_itself = false;
        r.press_start().unwrap();
        r.app.slow_save_ms.store(1_200, SeqCst);
        let longest = |r: &mut Recorder, after: &dyn Fn(&AppState)| {
            (0..3)
                .map(|_| {
                    let began = Instant::now();
                    r.second();
                    after(&r.app);
                    began.elapsed()
                })
                .max()
                .unwrap()
        };
        let before = longest(&mut r, &|app| project_commands::autosave_project(app));
        let after = longest(&mut r, &|app| app.saver.ask());
        println!("longest delay of a group: {before:?} with the save, {after:?} without");
        assert!(before >= Duration::from_millis(1_200));
        // A busy machine has slow moments itself, but they are far from a whole save.
        assert!(after < Duration::from_millis(400));
    }

    #[test]
    fn a_torn_end_does_not_hide_the_footage_before_it() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        for _ in 0..3 {
            r.second();
        }
        let project = stream_stopped(&r.app, r.pts_ms).unwrap();
        let path = r.footage_file();
        let whole = std::fs::read(&path).unwrap();
        // The power went while the fourth group was written.
        for torn in [1, 8, 20, 36, 40, 45, 5_000] {
            let mut bytes = whole.clone();
            bytes.extend_from_slice(&whole[..torn]);
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(
                takes_on_disk(r.dir.path(), &project),
                [vec![0, 1, 2]],
                "{torn}"
            );
            assert!(!GopSpool::open(&path).unwrap().can_append(), "{torn}");
        }
    }

    #[test]
    fn numbers_behind_a_damaged_place_are_not_given_out_again() {
        // Once the index knows the last groups, once only the project does.
        for index_is_old in [false, true] {
            let mut r = Recorder::new();
            project_commands::create_project_impl(&r.app, "Damaged").unwrap();
            r.press_start().unwrap();
            for _ in 0..3 {
                r.second();
            }
            let first = r.footage_file();
            let index = crate::spool::sidecar_path(&first);
            let early = std::fs::read(&index).unwrap();
            let third = std::fs::metadata(&first).unwrap().len() / 3 * 2;
            for _ in 0..3 {
                r.second();
            }
            stream_stopped(&r.app, r.pts_ms);
            project_commands::autosave_project(&r.app);
            let dir = r.dir;
            drop(r.app);
            if index_is_old {
                std::fs::write(&index, early).unwrap();
            }
            let mut bytes = std::fs::read(&first).unwrap();
            bytes[third as usize + 41..][..4].copy_from_slice(&[0xff; 4]);
            std::fs::write(&first, bytes).unwrap();

            // Another project is damaged itself and names a number far too large.
            let mut other = project_commands::seed_demo_project();
            other.segments[0].takes[0].buffer_range.last_gop_index = u64::MAX - 3;
            let other_dir = project_commands::project_dir_for(dir.path(), 77);
            crate::storage::save_project(&other_dir, &other).unwrap();

            let app = AppState::new(dir.path().to_path_buf());
            assert_eq!(app.buffer.next_seq(), 6, "index is old: {index_is_old}");
            assert_eq!(app.takes_missing_footage.load(SeqCst), 1);
            let before = app.project.read().unwrap().clone();
            let deleted = project_commands::delete_take_impl(&app.project, 1, 1);
            project_commands::push_undo(&app, before);
            project_commands::autosaved(&app, deleted).unwrap();
            assert_eq!(app.takes_missing_footage.load(SeqCst), 0);
            project_commands::undo_impl(&app).unwrap();
            assert_eq!(app.takes_missing_footage.load(SeqCst), 1);
        }
    }

    #[test]
    fn recording_stops_before_the_last_bytes_are_gone() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        for _ in 0..3 {
            r.second();
        }
        let first = r.footage_file();
        r.free(|_| Some(KEEP_FREE));
        assert!(r.second().stopped);
        assert_eq!(r.stop(), disk_full(Some(3_000)));

        // Still full: every press is answered, also after the last answer was closed.
        let number = |r: &Recorder| r.app.recording_stop.lock().unwrap().unwrap().id;
        let mut last = number(&r);
        for close in [false, true, false] {
            if close {
                forget_stop(&r.app);
            }
            assert!(r.press_start().is_err());
            assert_eq!(r.stop(), Some((StopCause::DiskFull, None, true)));
            assert!(number(&r) > last);
            last = number(&r);
        }
        assert_eq!(r.project().status, ProjectStatus::Draft);

        // The file was never torn, so it goes on.
        r.free(|_| Some(TO_START));
        r.press_start().unwrap();
        assert!(!r.second().stopped);
        assert_eq!(r.footage_file(), first);
        let project = stream_stopped(&r.app, r.pts_ms).unwrap();
        assert_eq!(
            takes_on_disk(r.dir.path(), &project),
            [vec![0, 1, 2], vec![4]]
        );
    }

    #[test]
    fn the_next_take_lands_where_the_stopped_one_was() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        r.second();
        project_commands::create_segment_impl(&r.app.project).unwrap();
        r.second();
        let first = r.project().segments[0].id;
        project_commands::live_record_into_segment(
            &mut r.app.project.write().unwrap(),
            first,
            &now(),
        );
        r.second();
        r.disk_takes(Some(10));
        assert!(r.second().stopped);
        r.press_start().unwrap();
        r.second();
        let project = r.project();
        assert_eq!(project.segments[0].takes.len(), 3);
        assert_eq!(project.segments[1].takes.len(), 1);
    }

    #[test]
    fn the_setting_for_a_new_segment_also_counts_after_a_failure() {
        let mut r = Recorder::new();
        r.app.settings.write().unwrap().start_recording_new_segment = true;
        r.press_start().unwrap();
        project_commands::create_segment_impl(&r.app.project).unwrap();
        project_commands::live_record_into_segment(&mut r.app.project.write().unwrap(), 1, &now());
        r.second();
        r.disk_takes(Some(10));
        assert!(r.second().stopped);
        prepare(&r.app).unwrap();
        assert_eq!(arm(&r.app, true), Ok(false));
        r.second();
        assert_eq!(r.project().segments.len(), 3);
        assert_eq!(r.project().segments[2].takes.len(), 1);
    }

    #[test]
    fn a_deleted_project_takes_its_message_along() {
        let mut r = Recorder::new();
        let id = project_commands::create_project_impl(&r.app, "Gone")
            .unwrap()
            .id;
        r.press_start().unwrap();
        r.second();
        r.disk_takes(Some(10));
        assert!(r.second().stopped);
        project_commands::archive_project_impl(&r.app, id).unwrap();
        assert_eq!(r.stop(), None);
    }

    #[test]
    fn a_stream_that_ends_while_paused_leaves_no_pause_behind() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        r.second();
        r.second();
        r.app.is_paused.store(true, SeqCst);
        let project = stream_stopped(&r.app, r.pts_ms).unwrap();
        assert_eq!(project.status, ProjectStatus::Draft);
        assert!(!r.app.is_paused.load(SeqCst));
        assert_eq!(r.stop(), Some((StopCause::StreamEnded, Some(2_000), false)));
        // Not a failure, and the new stream does not record by itself.
        assert!(!r.app.recording_integrity_error.load(SeqCst));
        assert!(r.second().project.is_none());
    }

    /// The receiver only sees this number if no packet arrives during the pause.
    #[test]
    fn every_pause_that_begins_is_counted_once() {
        let mut r = Recorder::new();
        let count = |r: &Recorder| r.app.stats.pauses.load(SeqCst);
        assert_eq!(pause(&r.app, true), Ok(false));
        assert_eq!(count(&r), 0, "nothing is recorded, so nothing is paused");
        r.press_start().unwrap();
        r.second();
        assert_eq!(pause(&r.app, true), Ok(true));
        assert_eq!(pause(&r.app, true), Ok(false));
        assert_eq!(count(&r), 1);
        resume(&r.app, false).unwrap();
        assert_eq!(pause(&r.app, true), Ok(true));
        assert_eq!(count(&r), 2);
    }

    #[test]
    fn a_late_pause_or_resume_does_not_touch_an_ended_recording() {
        for new_segment in [false, true] {
            let mut r = Recorder::new();
            r.press_start().unwrap();
            r.second();
            assert_eq!(pause(&r.app, true), Ok(true));
            stream_stopped(&r.app, r.pts_ms);
            assert_eq!(pause(&r.app, true), Ok(false));
            assert!(!r.app.is_paused.load(SeqCst));
            // The older page may still pause the video itself.
            assert_eq!(pause(&r.app, false), Ok(true));
            let resumed = resume(&r.app, new_segment).unwrap();
            assert!(resumed.was_paused && resumed.project.is_none());
            assert_eq!(r.project().status, ProjectStatus::Draft);
            assert_eq!(r.project().segments.len(), 1);
            assert_eq!(r.app.resume_pending.load(SeqCst), 0);
        }
    }

    #[test]
    fn resume_goes_on_with_the_take_or_opens_a_segment() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        r.second();
        pause(&r.app, true).unwrap();
        assert!(resume(&r.app, false).unwrap().project.is_none());
        r.second();
        assert_eq!(r.project().segments[0].takes[0].duration_ms, 2_000);
        pause(&r.app, true).unwrap();
        assert!(resume(&r.app, true).unwrap().project.is_some());
        r.second();
        assert_eq!(r.project().segments[1].takes[0].duration_ms, 1_000);
    }

    #[test]
    fn an_action_that_meets_the_end_leaves_nothing_that_looks_recorded() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        r.second();
        stream_stopped(&r.app, r.pts_ms);
        let late = project_commands::retry_impl(&r.app.project, 1).unwrap();
        assert!(late.recording_take_id.is_some());
        let shown = after_action(&r.app).unwrap();
        assert_eq!(shown.recording_take_id, None);
        assert_eq!(shown.segments[0].takes.len(), 1);
    }

    #[test]
    fn an_action_answers_with_the_project_as_it_is_now() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        r.second();
        let renamed = project_commands::rename_segment_impl(&r.app.project, 1, "Named");
        assert_eq!(renamed.as_ref().unwrap().status, ProjectStatus::Recording);
        stream_stopped(&r.app, r.pts_ms);
        let shown = project_commands::autosaved(&r.app, renamed).unwrap();
        assert_eq!(shown.status, ProjectStatus::Draft);
        assert_eq!(shown.recording_take_id, None);
        assert_eq!(shown.segments[0].label.as_deref(), Some("Named"));
    }

    /// The moment of a press is saved with the project, not only shown.
    #[test]
    fn the_moment_of_a_press_reaches_the_disk() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        r.second();
        r.app.stats.last_timestamp_ms.store(1_500, SeqCst);
        let before = r.project();
        let retried = project_commands::retry_impl(&r.app.project, 1);
        project_commands::mutated_stamped(&r.app, before, retried).unwrap();
        r.second();
        let saved = crate::storage::load_project(&r.dir.path().join("autosave")).unwrap();
        assert_eq!(saved.segments[0].takes[0].press_ended_ms, Some(1_500));
        assert_eq!(saved.segments[0].takes[1].press_started_ms, Some(1_500));
    }

    /// Where the marks are: the first group of the Take, and the time in it.
    fn marks(project: &Project) -> Vec<(u64, u64)> {
        let takes = project.segments.iter().flat_map(|s| &s.takes);
        takes
            .flat_map(|t| {
                let first = t.buffer_range.first_gop_index;
                t.markers.iter().map(move |m| (first, m.position_ms))
            })
            .collect()
    }

    /// Press M when the picture of this moment arrives.
    fn press_mark(r: &Recorder, at_ms: u64) {
        r.app.stats.last_timestamp_ms.store(at_ms, SeqCst);
        if let Some(before) = crate::marks::set(&r.app, None).unwrap() {
            project_commands::push_undo(&r.app, before);
        }
    }

    #[test]
    fn a_mark_sits_on_the_picture_that_arrived_with_the_press() {
        let mut r = Recorder::new();
        // The Take begins five seconds into the stream.
        for _ in 0..5 {
            r.second();
        }
        r.press_start().unwrap();
        for _ in 0..3 {
            r.second();
        }
        press_mark(&r, 8_400);
        assert_eq!(marks(&r.project()), [(5, 3_400)], "shown at once");
        r.second();
        assert_eq!(marks(&r.project()), [(5, 3_400)]);
        // The first picture of a group that is not finished.
        press_mark(&r, 9_000);
        r.second();
        assert_eq!(marks(&r.project()), [(5, 3_400), (5, 4_000)]);
    }

    /// The group that is open when N or R is pressed goes into the next Take, and its marks with it.
    #[test]
    fn a_mark_goes_where_its_picture_goes() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        r.second();
        r.second();
        press_mark(&r, 2_300);
        project_commands::retry_impl(&r.app.project, 1).unwrap();
        press_mark(&r, 2_700);
        assert_eq!(marks(&r.project()), [(0, 2_300)]);
        r.second();
        assert_eq!(marks(&r.project()), [(2, 300), (2, 700)]);
        r.second();
        project_commands::create_segment_impl(&r.app.project).unwrap();
        press_mark(&r, 4_600);
        r.second();
        assert_eq!(marks(&r.project()), [(2, 300), (2, 700), (4, 600)]);
    }

    #[test]
    fn a_mark_during_a_pause_is_where_the_take_goes_on() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        r.second();
        r.second();
        pause(&r.app, true).unwrap();
        press_mark(&r, 9_000);
        r.pts_ms = 10_000;
        resume(&r.app, false).unwrap();
        press_mark(&r, 10_250);
        let shown = marks(&r.project());
        assert_eq!(shown, [(0, 2_000), (0, 2_000)], "not eight seconds later");
        r.second();
        assert_eq!(marks(&r.project()), [(0, 2_000), (0, 2_250)]);
    }

    /// The group with the mark is thrown away by the pause. Nothing of it is in the next part.
    #[test]
    fn a_mark_before_a_pause_does_not_go_into_the_next_segment() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        r.second();
        r.second();
        press_mark(&r, 2_400);
        pause(&r.app, true).unwrap();
        assert_eq!(marks(&r.project()), [(0, 2_000)]);
        project_commands::create_segment_impl(&r.app.project).unwrap();
        r.pts_ms = 5_000;
        resume(&r.app, false).unwrap();
        r.second();
        assert_eq!(marks(&r.project()), [(0, 2_000)]);
    }

    #[test]
    fn undo_takes_back_a_mark_from_before_the_first_group() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        press_mark(&r, 600);
        assert_eq!(marks(&r.project()), []);
        r.second();
        r.second();
        stream_stopped(&r.app, r.pts_ms);
        assert_eq!(marks(&r.project()), [(0, 600)]);
        let undone = project_commands::undo_impl(&r.app).unwrap();
        assert_eq!(marks(&undone), []);
        assert_eq!(undone.segments[0].takes[0].duration_ms, 2_000);
    }

    #[test]
    fn a_mark_can_be_removed_or_undone_and_never_lies_behind_the_footage() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        r.second();
        press_mark(&r, 1_500);
        r.app.project.write().unwrap().segments[0].takes[0]
            .markers
            .clear();
        r.second();
        assert_eq!(marks(&r.project()), []);
        press_mark(&r, 2_800);
        r.disk_takes(Some(10));
        assert!(r.second().stopped);
        assert_eq!(marks(&r.project()), [(0, 2_000)]);
        let undone = project_commands::undo_impl(&r.app).unwrap();
        assert_eq!(marks(&undone), []);
        // Nothing is recorded any more.
        press_mark(&r, 3_000);
        assert_eq!(marks(&r.project()), []);
    }

    /// The page's X, at this moment of the stream.
    fn press_discard(r: &Recorder, segment: u64, take: u64, at_ms: u64) {
        r.app.stats.last_timestamp_ms.store(at_ms, SeqCst);
        project_commands::set_take_state(&r.app, segment, take, TakeState::Discarded).unwrap();
    }

    fn states(project: &Project) -> Vec<(u64, u64, TakeState)> {
        let takes = |s: &crate::types::Segment| s.takes.clone();
        let all = project.segments.iter().flat_map(|s| {
            let id = s.id;
            takes(s)
                .into_iter()
                .map(move |t| (id, t.duration_ms, t.state))
        });
        all.collect()
    }

    #[test]
    fn good_on_a_take_that_is_good_is_no_step_for_undo() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        r.second();
        project_commands::set_take_state(&r.app, 1, 1, TakeState::Active).unwrap();
        assert_eq!(r.app.undo_stack.lock().unwrap().len(), 0);
        project_commands::set_take_state(&r.app, 1, 1, TakeState::Discarded).unwrap();
        assert_eq!(r.app.undo_stack.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_discard_goes_on_in_its_own_segment_wherever_that_is() {
        use TakeState::{Active, Discarded};
        let mut r = Recorder::new();
        r.press_start().unwrap();
        r.second();
        project_commands::create_segment_impl(&r.app.project).unwrap();
        r.second();
        // The next recording goes to the end without anyone choosing a place for it.
        stream_stopped(&r.app, r.pts_ms);
        r.press_start().unwrap();
        r.second();
        project_commands::move_segment_impl(&r.app.project, 2, -1).unwrap();
        press_discard(&r, 2, 3, 3_000);
        r.second();
        r.second();
        let takes = [
            (2, 1_000, Active),
            (2, 1_000, Discarded),
            (2, 2_000, Active),
            (1, 1_000, Active),
        ];
        assert_eq!(states(&r.project()), takes);
    }

    /// "Run" on a marker in the first part while the second is recorded.
    #[test]
    fn retry_and_new_take_from_a_marker_stay_with_the_recording() {
        use crate::types::MarkerBehavior::{NewTake, RetryTake};
        use TakeState::{Active, Alternative};
        let retry = RetryTake {
            rewind_to_marker: 0,
        };
        for (behavior, prior) in [(retry, Alternative), (NewTake, Active)] {
            let mut r = Recorder::new();
            r.press_start().unwrap();
            r.second();
            project_commands::create_segment_impl(&r.app.project).unwrap();
            r.second();
            project_commands::execute_marker(&r.app, 1, 1, None, &behavior).unwrap();
            r.second();
            r.second();
            let takes = [(1, 1_000, Active), (2, 1_000, prior), (2, 2_000, Active)];
            assert_eq!(states(&r.project()), takes);
            stream_stopped(&r.app, r.pts_ms);
            // Nothing is recorded any more, so nothing begins, and Undo has nothing new to take back.
            let steps = r.app.undo_stack.lock().unwrap().len();
            project_commands::execute_marker(&r.app, 1, 1, None, &behavior).unwrap();
            assert_eq!(states(&r.project()), takes);
            assert_eq!(r.app.undo_stack.lock().unwrap().len(), steps);
        }
    }

    /// The group that is open at the press can only go into the next Take, and it ends the mistake.
    #[test]
    fn the_rest_of_the_group_after_a_discard_is_no_good_take() {
        use TakeState::{Active, Discarded};
        for (groups, last) in [(1, Discarded), (2, Active)] {
            for new_segment in [false, true] {
                let mut r = Recorder::new();
                r.press_start().unwrap();
                r.second();
                r.second();
                press_discard(&r, 1, 1, 2_400);
                for _ in 0..groups {
                    r.second();
                }
                if new_segment {
                    let before = r.project();
                    let done = project_commands::create_segment_impl(&r.app.project);
                    project_commands::mutated_stamped(&r.app, before, done).unwrap();
                }
                stream_stopped(&r.app, r.pts_ms);
                let expected = [(1, 2_000, Discarded), (1, groups * 1_000, last)];
                assert_eq!(states(&r.project()), expected, "new part: {new_segment}");
            }
        }
        // A short Take that begins after the press is a Take.
        let mut r = Recorder::new();
        r.press_start().unwrap();
        r.second();
        press_discard(&r, 1, 1, 900);
        r.second();
        stream_stopped(&r.app, r.pts_ms);
        assert_eq!(states(&r.project())[1], (1, 1_000, Active));
    }

    /// While something else holds the project, neither side may have changed only the flag.
    #[test]
    fn the_flag_changes_together_with_the_project() {
        let r = Recorder::new();
        let app = &r.app;
        for starts in [true, false] {
            std::thread::scope(|scope| {
                let project = app.project.write().unwrap();
                let change = scope.spawn(|| {
                    if starts {
                        arm(app, false).unwrap();
                    } else {
                        end(app, None, true);
                    }
                });
                std::thread::sleep(Duration::from_millis(200));
                assert_eq!(app.assignment_started.load(SeqCst), !starts);
                drop(project);
                change.join().unwrap();
            });
            assert_eq!(app.assignment_started.load(SeqCst), starts);
            assert_eq!(
                matches!(r.project().status, ProjectStatus::Recording),
                starts
            );
        }
    }

    #[test]
    fn lost_events_end_a_recording_and_nothing_else() {
        let mut r = Recorder::new();
        assert!(!events_lost(&r.app).0);
        assert_eq!(r.stop(), None);
        r.press_start().unwrap();
        r.second();
        let (stopped, project) = events_lost(&r.app);
        assert!(stopped);
        assert_eq!(project.unwrap().status, ProjectStatus::Draft);
        assert_eq!(r.stop().unwrap().0, StopCause::TooSlow);
    }

    #[test]
    fn undo_does_not_bring_the_recording_back() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        r.second();
        let during = r.project();
        project_commands::push_undo(&r.app, during);
        r.disk_takes(Some(0));
        assert!(r.second().stopped);
        let undone = project_commands::undo_impl(&r.app).unwrap();
        assert_eq!(undone.status, ProjectStatus::Draft);
        assert_eq!(undone.recording_take_id, None);
    }

    #[test]
    fn space_left_follows_the_bitrate() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        // One million bytes a second.
        r.app.stats.bytes_received.store(10_000_000, SeqCst);
        r.app.stats.first_timestamp_ms.store(0, SeqCst);
        r.app.stats.last_timestamp_ms.store(10_000, SeqCst);
        r.free(|_| Some(KEEP_FREE + 300_000_000));
        r.second();
        assert_eq!(r.app.recording_space_left_s.load(SeqCst), 300);
        stream_stopped(&r.app, r.pts_ms);
        assert_eq!(r.app.recording_space_left_s.load(SeqCst), SPACE_UNKNOWN);
    }

    #[test]
    fn a_second_stream_has_its_own_bitrate() {
        let mut r = Recorder::new();
        let stats = r.app.stats.clone();
        // An hour at one million bytes a second, then a new stream with the same bitrate.
        stats.bytes_received.store(3_600_000_000, SeqCst);
        stats.first_timestamp_ms.store(0, SeqCst);
        stats.last_timestamp_ms.store(3_600_000, SeqCst);
        stats.begin_stream();
        stats.bytes_received.fetch_add(2_000_000, SeqCst);
        stats.first_timestamp_ms.store(0, SeqCst);
        stats.last_timestamp_ms.store(2_000, SeqCst);
        r.free(|_| Some(KEEP_FREE + 50_000_000_000));
        r.press_start().unwrap();
        r.second();
        assert_eq!(r.app.recording_space_left_s.load(SeqCst), 50_000);
    }

    #[test]
    fn the_disk_of_the_footage_is_asked_and_not_the_one_of_the_projects() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        r.free(|dir| Some(if dir.ends_with("spool") { 0 } else { PLENTY }));
        assert!(r.second().stopped);
        r.free(|dir| Some(if dir.ends_with("spool") { PLENTY } else { 0 }));
        r.press_start().unwrap();
        assert!(!r.second().stopped);
    }

    #[test]
    fn a_disk_that_does_not_answer_holds_nothing_up() {
        let mut r = Recorder::new();
        r.press_start().unwrap();
        r.second();
        free_now(&r.app);
        r.app.free_space = |_| {
            std::thread::sleep(Duration::from_secs(4));
            None
        };
        let began = Instant::now();
        for _ in 0..5 {
            assert!(!r.second().stopped);
        }
        assert!(began.elapsed() < Duration::from_secs(2));
        stream_stopped(&r.app, r.pts_ms);
        r.press_start().unwrap();
        assert!(began.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn the_system_reports_free_space() {
        let dir = tempfile::tempdir().unwrap();
        assert!(free_space(dir.path()).unwrap() > 0);
        assert_eq!(free_space(&dir.path().join("missing")), None);
    }

    #[test]
    fn causes_follow_the_system_error() {
        let full = io::Error::from_raw_os_error(DISK_FULL);
        assert_eq!(Failure::io("write", &full).cause, StopCause::DiskFull);
        let denied = io::Error::from_raw_os_error(5);
        assert_eq!(Failure::io("write", &denied).cause, StopCause::WriteFailed);
        let refused = io::Error::other("refused");
        assert_eq!(Failure::io("write", &refused).cause, StopCause::Unknown);
    }

    fn queued_gop(pts_ms: u64, mark: u8) -> Gop {
        Gop {
            frames: vec![
                MediaFrame {
                    data: vec![mark; 900],
                    timestamp_ms: pts_ms as u32,
                    is_video: true,
                },
                MediaFrame {
                    data: vec![mark; 90],
                    timestamp_ms: pts_ms as u32,
                    is_video: false,
                },
            ],
            pts: Duration::from_millis(pts_ms),
            dts: Duration::from_millis(pts_ms),
            duration: Duration::from_millis(1000),
            video_codec: Default::default(),
            audio_codec: Default::default(),
            arrival_time_us: 0,
        }
    }

    #[test]
    fn queued_pre_pause_groups_are_saved_while_pause_returns_at_once() {
        let r = Recorder::new();
        r.press_start().unwrap();

        // Three complete groups built before Pause; g0 commits immediately, g1 and g2 wait in the queue.
        let mut queued = Vec::new();
        for i in 0..3u64 {
            let gop = queued_gop(i * 1000, i as u8);
            let pushed = r.app.buffer.push_next(gop.clone());
            queued.push((pushed, i * 1000, gop));
        }
        let (p0, pts0, g0) = &queued[0];
        assert!(
            !commit(
                &r.app,
                IncomingGop {
                    seq: p0.seq,
                    epoch_id: p0.epoch_id,
                    source_id: p0.source_id,
                    pts_ms: *pts0,
                    from_queue: true,
                    after_pause_epoch: None,
                    gop: g0,
                },
            )
            .stopped
        );

        // Pause returns immediately without waiting for g1 and g2 to write to disk.
        let began = Instant::now();
        let p = begin_pause(&r.app, true).unwrap().expect("paused now");
        assert!(began.elapsed() < Duration::from_millis(50));
        assert!(r.app.is_paused.load(SeqCst));
        assert!(r.app.pause_barrier.is_pending());

        // Consumer drains g1 and g2 while is_paused is already true, then reaches PauseReached.
        for (p, pts, g) in &queued[1..] {
            let c = commit(
                &r.app,
                IncomingGop {
                    seq: p.seq,
                    epoch_id: p.epoch_id,
                    source_id: p.source_id,
                    pts_ms: *pts,
                    from_queue: true,
                    after_pause_epoch: None,
                    gop: g,
                },
            );
            assert!(!c.stopped);
            assert!(c.project.is_some());
        }
        let _ = pause_reached(&r.app, p.epoch, p.ticket);
        assert!(!r.app.pause_barrier.is_pending());
        assert_eq!(r.app.pause_barrier.pending_elapsed_ms(), 0);

        let proj = stream_stopped(&r.app, 3000).unwrap();
        assert_eq!(proj.segments[0].takes.len(), 1);
        assert_eq!(proj.segments[0].takes[0].duration_ms, 3000);
        assert_eq!(takes_on_disk(r.dir.path(), &proj), [vec![0, 1, 2]]);
    }

    #[test]
    fn rapid_pause_resume_pause_while_queue_full_keeps_every_group_on_right_side() {
        for pause_creates_segment in [false, true] {
            let r = Recorder::new();
            r.app.settings.write().unwrap().pause_creates_segment = pause_creates_segment;
            r.press_start().unwrap();

            // Span 1 (before Pause 1): g0 (0s), g1 (1s) sit in the queue.
            let g0 = queued_gop(0, 10);
            let p0 = r.app.buffer.push_next(g0.clone());
            let g1 = queued_gop(1000, 11);
            let p1 = r.app.buffer.push_next(g1.clone());

            // Pause 1, then Resume 1 after a 10s wall/PTS gap, then g2 (11s, after_pause=true)
            // and g3 (12s), then Pause 2, all while g0 and g1 are still waiting in the queue.
            let e1 = begin_pause(&r.app, true).unwrap().unwrap();
            let run_id = r.project().recording_run;
            assert!(r.app.pause_barrier.is_pending());
            let defer_ticket = if pause_creates_segment && r.app.pause_barrier.is_pending() {
                assert!(r.app.is_paused.swap(false, SeqCst));
                r.app.resume_pending.store(0, SeqCst);
                Some(r.app.pause_barrier.request_next())
            } else {
                assert!(resume(&r.app, false).unwrap().was_paused);
                None
            };

            let g2 = queued_gop(11_000, 20);
            let p2 = r.app.buffer.push_next(g2.clone());
            let g3 = queued_gop(12_000, 21);
            let p3 = r.app.buffer.push_next(g3.clone());
            let e2 = begin_pause(&r.app, true).unwrap().unwrap();

            // Consumer drains in exact queue order: g0, g1, PauseReached(e1), ResumeReached, g2, g3, PauseReached(e2).
            for (p, pts, g, ap) in [(&p0, 0, &g0, None), (&p1, 1000, &g1, None)] {
                assert!(
                    !commit(
                        &r.app,
                        IncomingGop {
                            seq: p.seq,
                            epoch_id: p.epoch_id,
                            source_id: p.source_id,
                            pts_ms: pts,
                            from_queue: true,
                            after_pause_epoch: ap,
                            gop: g,
                        },
                    )
                    .stopped
                );
            }
            let _ = pause_reached(&r.app, e1.epoch, e1.ticket);
            if let Some(ticket) = defer_ticket {
                assert!(resume_reached(&r.app, true, Some(11_000), ticket, run_id).is_some());
            }
            for (p, pts, g, ap) in [(&p2, 11_000, &g2, Some(e1.epoch)), (&p3, 12_000, &g3, None)] {
                assert!(
                    !commit(
                        &r.app,
                        IncomingGop {
                            seq: p.seq,
                            epoch_id: p.epoch_id,
                            source_id: p.source_id,
                            pts_ms: pts,
                            from_queue: true,
                            after_pause_epoch: ap,
                            gop: g,
                        },
                    )
                    .stopped
                );
            }
            let _ = pause_reached(&r.app, e2.epoch, e2.ticket);
            assert!(!r.app.pause_barrier.is_pending());

            let proj = stream_stopped(&r.app, 13_000).unwrap();
            if pause_creates_segment {
                assert_eq!(proj.segments.len(), 2);
                assert_eq!(proj.segments[0].takes.len(), 1);
                assert_eq!(proj.segments[1].takes.len(), 1);
                assert_eq!(
                    takes_on_disk(r.dir.path(), &proj),
                    [vec![10, 11], vec![20, 21]]
                );
            } else {
                // Continue mode: one single continuous Take, never wrongly split across the 10s PTS gap.
                assert_eq!(proj.segments.len(), 1);
                assert_eq!(proj.segments[0].takes.len(), 1);
                assert_eq!(proj.segments[0].takes[0].duration_ms, 4000);
                assert_eq!(takes_on_disk(r.dir.path(), &proj), [vec![10, 11, 20, 21]]);
                // Rewind pause border must sit strictly on g2 (seq 2), never stolen by g0 or g1.
                let saved = r.app.saved_groups.lock().unwrap();
                assert!(!saved.get(p0.seq).unwrap().after_pause);
                assert!(!saved.get(p1.seq).unwrap().after_pause);
                assert!(saved.get(p2.seq).unwrap().after_pause);
                assert!(!saved.get(p3.seq).unwrap().after_pause);
            }
        }
    }

    #[test]
    fn marks_set_just_before_pause_land_on_real_picture_after_queued_groups_drain() {
        let r = Recorder::new();
        r.press_start().unwrap();

        // g0 (0..1000ms) commits; g1 (1000..2000ms) and g2 (2000..3000ms) wait in the queue.
        let g0 = queued_gop(0, 1);
        let p0 = r.app.buffer.push_next(g0.clone());
        commit(
            &r.app,
            IncomingGop {
                seq: p0.seq,
                epoch_id: p0.epoch_id,
                source_id: p0.source_id,
                pts_ms: 0,
                from_queue: true,
                after_pause_epoch: None,
                gop: &g0,
            },
        );
        let g1 = queued_gop(1000, 2);
        let p1 = r.app.buffer.push_next(g1.clone());
        let g2 = queued_gop(2000, 3);
        let p2 = r.app.buffer.push_next(g2.clone());

        // Mark 1 at 2400ms (inside queued g2) and Mark 2 at 3150ms (inside discarded open g3).
        r.app.stats.last_timestamp_ms.store(2400, SeqCst);
        assert!(crate::marks::set(&r.app, None).unwrap().is_some());
        r.app.stats.last_timestamp_ms.store(3150, SeqCst);
        assert!(crate::marks::set(&r.app, None).unwrap().is_some());

        // Pause 1, then Resume 1 + Mark 3 at 10_300ms (inside post-resume g4) before Pause 1 drains.
        let e1 = begin_pause(&r.app, true).unwrap().unwrap();
        assert!(resume(&r.app, false).unwrap().was_paused);
        r.app.stats.last_timestamp_ms.store(10_300, SeqCst);
        assert!(crate::marks::set(&r.app, None).unwrap().is_some());
        let g4 = queued_gop(10_000, 4);
        let p4 = r.app.buffer.push_next(g4.clone());
        let e2 = begin_pause(&r.app, true).unwrap().unwrap();

        // Drain g1, g2, PauseReached(e1), g4, PauseReached(e2).
        for (p, pts, g, ap) in [(&p1, 1000, &g1, None), (&p2, 2000, &g2, None)] {
            commit(
                &r.app,
                IncomingGop {
                    seq: p.seq,
                    epoch_id: p.epoch_id,
                    source_id: p.source_id,
                    pts_ms: pts,
                    from_queue: true,
                    after_pause_epoch: ap,
                    gop: g,
                },
            );
        }
        let _ = pause_reached(&r.app, e1.epoch, e1.ticket);
        commit(
            &r.app,
            IncomingGop {
                seq: p4.seq,
                epoch_id: p4.epoch_id,
                source_id: p4.source_id,
                pts_ms: 10_000,
                from_queue: true,
                after_pause_epoch: Some(e1.epoch),
                gop: &g4,
            },
        );
        let _ = pause_reached(&r.app, e2.epoch, e2.ticket);

        let proj = stream_stopped(&r.app, 11_000).unwrap();
        let positions: Vec<u64> = proj.segments[0].takes[0]
            .markers
            .iter()
            .map(|m| m.position_ms)
            .collect();
        // Mark 1 settled at 2400ms (real picture in g2), Mark 2 clamped to 3000ms (end of pre-pause),
        // Mark 3 settled at 3300ms (300ms into post-resume g4, not prematurely clamped by Pause 1).
        assert_eq!(positions, [2400, 3000, 3300]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pause_barrier_unblocks_on_drain_stop_failures_and_timeout_without_deadlock() {
        use std::sync::Arc;

        // 1. Hung disk: wait times out cleanly with PAUSE_FINISHING_REASON (no deadlock / endless wait).
        let dir = tempfile::tempdir().unwrap();
        let mut state = AppState::new(dir.path().to_path_buf());
        state.free_space = |_| Some(PLENTY);
        state.buffer.set_avc_sequence_header(vec![1, 2, 3]);
        state.buffer.set_aac_sequence_header(vec![4, 5]);
        let app = Arc::new(state);
        prepare(&app).unwrap();
        arm(&app, false).unwrap();
        let _e1 = begin_pause(&app, true).unwrap().unwrap();
        let err = app
            .pause_barrier
            .wait(&app, Duration::from_millis(60))
            .await
            .unwrap_err();
        assert_eq!(err, project_commands::PAUSE_FINISHING_REASON);

        // 2. Drain wakes a waiting command immediately once PauseReached arrives.
        let waiter = {
            let app = Arc::clone(&app);
            tokio::spawn(async move { app.pause_barrier.wait(&app, Duration::from_secs(5)).await })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _ = pause_reached(&app, _e1.epoch, _e1.ticket);
        assert!(waiter.await.unwrap().is_ok());

        // 3. Disk full / queue full / stream stop / finish each unblock a waiter immediately.
        for kind in ["disk_full", "queue_full", "stream_stop", "finish"] {
            let dir = tempfile::tempdir().unwrap();
            let mut state = AppState::new(dir.path().to_path_buf());
            state.free_space = |_| Some(PLENTY);
            state.buffer.set_avc_sequence_header(vec![1, 2, 3]);
            state.buffer.set_aac_sequence_header(vec![4, 5]);
            let app = Arc::new(state);
            prepare(&app).unwrap();
            arm(&app, false).unwrap();
            let _e = begin_pause(&app, true).unwrap().unwrap();
            let began = Instant::now();
            let waiter = {
                let app = Arc::clone(&app);
                tokio::spawn(
                    async move { app.pause_barrier.wait(&app, Duration::from_secs(5)).await },
                )
            };
            tokio::time::sleep(Duration::from_millis(20)).await;
            match kind {
                "disk_full" => {
                    let _ = fail(&app, &Failure::new(StopCause::DiskFull, "write"));
                }
                "queue_full" => {
                    let _ = events_lost(&app);
                }
                "stream_stop" => {
                    let _ = stream_stopped(&app, 1000);
                }
                "finish" => {
                    finish(&app);
                }
                _ => unreachable!(),
            }
            assert!(waiter.await.unwrap().is_ok(), "{kind}");
            assert!(
                began.elapsed() < Duration::from_secs(1),
                "{kind} waited too long"
            );
        }
    }

    fn make_async_app() -> (tempfile::TempDir, std::sync::Arc<AppState>) {
        let dir = tempfile::tempdir().unwrap();
        let mut state = AppState::new(dir.path().to_path_buf());
        state.free_space = |_| Some(PLENTY);
        state.buffer.set_avc_sequence_header(vec![1, 2, 3]);
        state.buffer.set_aac_sequence_header(vec![4, 5]);
        let app = std::sync::Arc::new(state);
        prepare(&app).unwrap();
        arm(&app, false).unwrap();
        (dir, app)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn marker_execute_waits_for_pause_barrier_so_pre_pause_groups_stay_in_old_take() {
        use crate::types::MarkerBehavior;
        for behavior in [
            MarkerBehavior::RetryTake {
                rewind_to_marker: 0,
            },
            MarkerBehavior::NewTake,
        ] {
            let (dir, app) = make_async_app();
            let g0 = queued_gop(0, 1);
            let p0 = app.buffer.push_next(g0.clone());
            commit(
                &app,
                IncomingGop {
                    seq: p0.seq,
                    epoch_id: p0.epoch_id,
                    source_id: p0.source_id,
                    pts_ms: 0,
                    from_queue: true,
                    after_pause_epoch: None,
                    gop: &g0,
                },
            );
            let g1 = queued_gop(1000, 2);
            let p1 = app.buffer.push_next(g1.clone());
            let e1 = begin_pause(&app, true).unwrap().unwrap();

            // Run marker during the drain: must wait for PauseReached before creating the new Take.
            let run_app = std::sync::Arc::clone(&app);
            let b = behavior.clone();
            let cmd = tokio::spawn(async move {
                project_commands::execute_marker_after_barrier(&run_app, 1, 1, None, &b).await
            });
            tokio::time::sleep(Duration::from_millis(25)).await;
            assert!(
                !cmd.is_finished(),
                "marker Run must wait for queued pre-pause groups"
            );

            // Drain g1 and settle PauseReached, then yield so marker Run applies before any next group.
            commit(
                &app,
                IncomingGop {
                    seq: p1.seq,
                    epoch_id: p1.epoch_id,
                    source_id: p1.source_id,
                    pts_ms: 1000,
                    from_queue: true,
                    after_pause_epoch: None,
                    gop: &g1,
                },
            );
            let _ = pause_reached(&app, e1.epoch, e1.ticket);
            app.pause_barrier.yield_to_commands().await;
            cmd.await.unwrap().unwrap();

            // Resume and commit g2: g0 and g1 stay in Take 1, g2 lands in Take 2.
            assert!(resume(&app, false).unwrap().was_paused);
            let g2 = queued_gop(5000, 3);
            let p2 = app.buffer.push_next(g2.clone());
            commit(
                &app,
                IncomingGop {
                    seq: p2.seq,
                    epoch_id: p2.epoch_id,
                    source_id: p2.source_id,
                    pts_ms: 5000,
                    from_queue: true,
                    after_pause_epoch: Some(e1.epoch),
                    gop: &g2,
                },
            );
            let proj = stream_stopped(&app, 6000).unwrap();
            assert_eq!(proj.segments[0].takes.len(), 2);
            assert_eq!(takes_on_disk(dir.path(), &proj), [vec![1, 2], vec![3]]);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pause_new_segment_resume_with_next_group_and_second_pause_lands_speech_in_new_segment()
    {
        let (dir, app) = make_async_app();
        let g0 = queued_gop(0, 10);
        let p0 = app.buffer.push_next(g0.clone());
        let g1 = queued_gop(1000, 11);
        let p1 = app.buffer.push_next(g1.clone());

        // Pause 1 (ticket 1), then New Segment pressed during drain -> captures target ticket 1.
        let e1 = begin_pause(&app, true).unwrap().unwrap();
        let seg_app = std::sync::Arc::clone(&app);
        let seg_cmd =
            tokio::spawn(
                async move { project_commands::create_segment_after_barrier(&seg_app).await },
            );
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert!(!seg_cmd.is_finished());

        // While New Segment is still waiting, Resume, speak g2, and Pause 2 (ticket 2)!
        assert!(resume(&app, false).unwrap().was_paused);
        let g2 = queued_gop(5000, 20);
        let p2 = app.buffer.push_next(g2.clone());
        let e2 = begin_pause(&app, true).unwrap().unwrap();
        assert_eq!(e2.ticket, e1.ticket + 1);

        // Receiver drains g0, g1, settles Pause 1 (ticket 1), and yields before committing g2.
        for (p, pts, g) in [(&p0, 0, &g0), (&p1, 1000, &g1)] {
            commit(
                &app,
                IncomingGop {
                    seq: p.seq,
                    epoch_id: p.epoch_id,
                    source_id: p.source_id,
                    pts_ms: pts,
                    from_queue: true,
                    after_pause_epoch: None,
                    gop: g,
                },
            );
        }
        let _ = pause_reached(&app, e1.epoch, e1.ticket);
        app.pause_barrier.yield_to_commands().await;
        // New Segment must have woken for ticket 1 (NOT waited for ticket 2) and run BEFORE g2!
        seg_cmd.await.unwrap().unwrap();

        commit(
            &app,
            IncomingGop {
                seq: p2.seq,
                epoch_id: p2.epoch_id,
                source_id: p2.source_id,
                pts_ms: 5000,
                from_queue: true,
                after_pause_epoch: Some(e1.epoch),
                gop: &g2,
            },
        );
        let _ = pause_reached(&app, e2.epoch, e2.ticket);

        let proj = stream_stopped(&app, 6000).unwrap();
        assert_eq!(proj.segments.len(), 2);
        assert_eq!(proj.segments[0].takes.len(), 1);
        assert_eq!(proj.segments[1].takes.len(), 1);
        assert_eq!(
            takes_on_disk(dir.path(), &proj),
            [vec![10, 11], vec![20]],
            "speech after Resume must land in the new Segment 2"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn two_waiting_commands_run_in_press_order_and_retry_uses_active_segment() {
        let (dir, app) = make_async_app();
        let g0 = queued_gop(0, 1);
        let p0 = app.buffer.push_next(g0.clone());
        let e1 = begin_pause(&app, true).unwrap().unwrap();

        // Press New Segment first, then Retry (with stale segment_id=1 from the page) second.
        let app1 = std::sync::Arc::clone(&app);
        let cmd1 =
            tokio::spawn(
                async move { project_commands::create_segment_after_barrier(&app1).await },
            );
        tokio::time::sleep(Duration::from_millis(20)).await;
        let app2 = std::sync::Arc::clone(&app);
        let cmd2 =
            tokio::spawn(async move { project_commands::retry_after_barrier(&app2, 1).await });
        tokio::time::sleep(Duration::from_millis(20)).await;

        assert!(resume(&app, false).unwrap().was_paused);
        let g1 = queued_gop(5000, 2);
        let p1 = app.buffer.push_next(g1.clone());

        commit(
            &app,
            IncomingGop {
                seq: p0.seq,
                epoch_id: p0.epoch_id,
                source_id: p0.source_id,
                pts_ms: 0,
                from_queue: true,
                after_pause_epoch: None,
                gop: &g0,
            },
        );
        let _ = pause_reached(&app, e1.epoch, e1.ticket);
        app.pause_barrier.yield_to_commands().await;
        cmd1.await.unwrap().unwrap();
        cmd2.await.unwrap().unwrap();

        commit(
            &app,
            IncomingGop {
                seq: p1.seq,
                epoch_id: p1.epoch_id,
                source_id: p1.source_id,
                pts_ms: 5000,
                from_queue: true,
                after_pause_epoch: Some(e1.epoch),
                gop: &g1,
            },
        );
        let proj = stream_stopped(&app, 6000).unwrap();
        assert_eq!(proj.segments.len(), 2);
        assert_eq!(proj.segments[0].takes.len(), 1);
        assert_eq!(proj.segments[1].takes.len(), 1);
        assert_eq!(takes_on_disk(dir.path(), &proj), [vec![1], vec![2]]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pause_creates_segment_new_take_and_retry_during_drain_target_new_segment() {
        for is_retry in [false, true] {
            let (dir, app) = make_async_app();
            app.settings.write().unwrap().pause_creates_segment = true;
            let g0 = queued_gop(0, 1);
            let p0 = app.buffer.push_next(g0.clone());
            let run_id = app.project.read().unwrap().recording_run;
            let e1 = begin_pause(&app, true).unwrap().unwrap();

            // Resume defers ResumeReached (creates Segment 2) behind PauseReached(1).
            assert!(app.is_paused.swap(false, SeqCst));
            app.resume_pending.store(0, SeqCst);
            let resume_ticket = app.pause_barrier.request_next();

            // Press Retry or +Take during drain while page still sends stale segment_id = 1.
            let cmd_app = std::sync::Arc::clone(&app);
            let cmd = tokio::spawn(async move {
                if is_retry {
                    project_commands::retry_after_barrier(&cmd_app, 1).await
                } else {
                    project_commands::new_take_after_barrier(&cmd_app, 1).await
                }
            });
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert!(!cmd.is_finished());

            // Drain g0, PauseReached, ResumeReached, yield, then commit g1.
            commit(
                &app,
                IncomingGop {
                    seq: p0.seq,
                    epoch_id: p0.epoch_id,
                    source_id: p0.source_id,
                    pts_ms: 0,
                    from_queue: true,
                    after_pause_epoch: None,
                    gop: &g0,
                },
            );
            let _ = pause_reached(&app, e1.epoch, e1.ticket);
            app.pause_barrier.yield_to_commands().await;
            let _ = resume_reached(&app, true, Some(5000), resume_ticket, run_id);
            app.pause_barrier.yield_to_commands().await;
            cmd.await.unwrap().unwrap();

            let g1 = queued_gop(5000, 2);
            let p1 = app.buffer.push_next(g1.clone());
            commit(
                &app,
                IncomingGop {
                    seq: p1.seq,
                    epoch_id: p1.epoch_id,
                    source_id: p1.source_id,
                    pts_ms: 5000,
                    from_queue: true,
                    after_pause_epoch: Some(e1.epoch),
                    gop: &g1,
                },
            );
            let proj = stream_stopped(&app, 6000).unwrap();
            assert_eq!(proj.segments.len(), 2);
            assert_eq!(proj.segments[0].takes.len(), 1);
            assert_eq!(proj.segments[1].takes.len(), 1);
            assert_eq!(takes_on_disk(dir.path(), &proj), [vec![1], vec![2]]);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rewind_and_mark_after_barrier_wait_count_from_press_time() {
        // 1. Mark pressed after Resume during drain lands at pressed stream time, not post-wait time.
        let (_dir1, app) = make_async_app();
        let g0 = queued_gop(0, 1);
        let p0 = app.buffer.push_next(g0.clone());
        commit(
            &app,
            IncomingGop {
                seq: p0.seq,
                epoch_id: p0.epoch_id,
                source_id: p0.source_id,
                pts_ms: 0,
                from_queue: true,
                after_pause_epoch: None,
                gop: &g0,
            },
        );
        let e1 = begin_pause(&app, true).unwrap().unwrap();
        assert!(resume(&app, false).unwrap().was_paused);
        app.stats.last_timestamp_ms.store(10_300, SeqCst);
        let mark_app = std::sync::Arc::clone(&app);
        let mark_cmd = tokio::spawn(async move {
            project_commands::mark_recording_after_barrier(&mark_app, None).await
        });
        tokio::time::sleep(Duration::from_millis(25)).await;
        // Stream advances 2.5s while Mark waits on PauseBarrier.
        app.stats.last_timestamp_ms.store(12_800, SeqCst);
        let _ = pause_reached(&app, e1.epoch, e1.ticket);
        app.pause_barrier.yield_to_commands().await;
        mark_cmd.await.unwrap().unwrap();

        let g1 = queued_gop(10_000, 2);
        let p1 = app.buffer.push_next(g1.clone());
        commit(
            &app,
            IncomingGop {
                seq: p1.seq,
                epoch_id: p1.epoch_id,
                source_id: p1.source_id,
                pts_ms: 10_000,
                from_queue: true,
                after_pause_epoch: Some(e1.epoch),
                gop: &g1,
            },
        );
        let proj = stream_stopped(&app, 11_000).unwrap();
        assert_eq!(proj.segments[0].takes[0].markers.len(), 1);
        assert_eq!(
            proj.segments[0].takes[0].markers[0].position_ms, 1300,
            "mark must land at 1000ms (g0) + 300ms (10_300 - 10_000), not after the 2.5s wait"
        );

        // 2. Rewind pressed after Resume during drain cuts from press time, not 2.5s late.
        let (_dir2, app) = make_async_app();
        app.settings.write().unwrap().default_rewind_seconds = 3.0;
        for sec in 0..8u64 {
            let g = queued_gop(sec * 1000, sec as u8);
            let p = app.buffer.push_next(g.clone());
            commit(
                &app,
                IncomingGop {
                    seq: p.seq,
                    epoch_id: p.epoch_id,
                    source_id: p.source_id,
                    pts_ms: sec * 1000,
                    from_queue: true,
                    after_pause_epoch: None,
                    gop: &g,
                },
            );
        }
        // Hold a pending barrier ticket while unpaused (simulating drain right after Resume).
        let ticket = app.pause_barrier.request_next();
        app.stats.last_timestamp_ms.store(8_000, SeqCst);
        let rw_app = std::sync::Arc::clone(&app);
        let rw_cmd =
            tokio::spawn(async move { crate::rewind::rewind_after_barrier(&rw_app, 0).await });
        tokio::time::sleep(Duration::from_millis(25)).await;
        // Stream advances 2.5s (to 10_500ms) while Rewind waits on the barrier.
        app.stats.last_timestamp_ms.store(10_500, SeqCst);
        app.pause_barrier.settle(ticket);
        app.pause_barrier.yield_to_commands().await;
        let rewound = rw_cmd.await.unwrap().unwrap();
        let kept = &rewound.segments[0].takes[0];
        assert_eq!(
            kept.duration_ms, 5000,
            "Rewind of 3s pressed at 8s must keep 5s even after waiting 2.5s on the barrier"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn closing_waits_over_two_seconds_for_queued_groups_with_and_without_obs() {
        let (_dir, app) = make_async_app();
        // OBS is NOT connected (obs_is_here() == false), yet recording is still armed while
        // queued groups take >2s (2.3s) to finish draining before StreamStopped arrives.
        assert!(!app.rtmp_server.obs_is_here());
        let g0 = queued_gop(0, 1);
        let p0 = app.buffer.push_next(g0.clone());
        let drain_app = std::sync::Arc::clone(&app);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(2300)).await;
            commit(
                &drain_app,
                IncomingGop {
                    seq: p0.seq,
                    epoch_id: p0.epoch_id,
                    source_id: p0.source_id,
                    pts_ms: 0,
                    from_queue: true,
                    after_pause_epoch: None,
                    gop: &g0,
                },
            );
            let _ = stream_stopped(&drain_app, 1000);
        });
        let started = Instant::now();
        let deadline = started + EXIT_LIMIT;
        let _turn = end_the_stream(&app, deadline).await;
        assert!(
            started.elapsed() >= Duration::from_millis(2200),
            "closing must wait past 2s for queued groups even without OBS"
        );
        assert!(!app.assignment_started.load(SeqCst));
        assert_eq!(
            app.project.read().unwrap().segments[0].takes[0].duration_ms,
            1000
        );
    }

    #[test]
    fn pause_resume_pause_resume_keeps_second_resume_pending_when_first_group_commits() {
        let r = Recorder::new();
        r.press_start().unwrap();
        let g0 = queued_gop(0, 1);
        let p0 = r.app.buffer.push_next(g0.clone());
        commit(
            &r.app,
            IncomingGop {
                seq: p0.seq,
                epoch_id: p0.epoch_id,
                source_id: p0.source_id,
                pts_ms: 0,
                from_queue: true,
                after_pause_epoch: None,
                gop: &g0,
            },
        );
        // Pause 1 -> Resume 1 -> g1 (built in pause epoch 1, waiting in queue) -> Pause 2 -> Resume 2.
        let e1 = begin_pause(&r.app, true).unwrap().unwrap();
        assert!(resume(&r.app, false).unwrap().was_paused);
        assert_eq!(r.app.resume_pending.load(SeqCst), e1.epoch);
        let g1 = queued_gop(5000, 2);
        let p1 = r.app.buffer.push_next(g1.clone());

        let e2 = begin_pause(&r.app, true).unwrap().unwrap();
        assert!(resume(&r.app, false).unwrap().was_paused);
        assert_eq!(r.app.resume_pending.load(SeqCst), e2.epoch);

        // g1 from Resume 1 commits: must NOT clear resume_pending for Resume 2!
        commit(
            &r.app,
            IncomingGop {
                seq: p1.seq,
                epoch_id: p1.epoch_id,
                source_id: p1.source_id,
                pts_ms: 5000,
                from_queue: true,
                after_pause_epoch: Some(e1.epoch),
                gop: &g1,
            },
        );
        assert_eq!(
            r.app.resume_pending.load(SeqCst),
            e2.epoch,
            "first group of Resume 1 must not clear Resume 2's resume_pending"
        );

        // g2 from Resume 2 commits: clears resume_pending to 0.
        let g2 = queued_gop(12_000, 3);
        let p2 = r.app.buffer.push_next(g2.clone());
        commit(
            &r.app,
            IncomingGop {
                seq: p2.seq,
                epoch_id: p2.epoch_id,
                source_id: p2.source_id,
                pts_ms: 12_000,
                from_queue: true,
                after_pause_epoch: Some(e2.epoch),
                gop: &g2,
            },
        );
        assert_eq!(r.app.resume_pending.load(SeqCst), 0);
    }

    #[test]
    fn late_resume_reached_from_prior_recording_does_not_open_segment_in_new_recording() {
        let r = Recorder::new();
        r.app.settings.write().unwrap().pause_creates_segment = true;
        r.press_start().unwrap();
        let old_run = r.project().recording_run;
        let _e1 = begin_pause(&r.app, true).unwrap().unwrap();
        let stale_ticket = r.app.pause_barrier.request_next();

        // Recording 1 stops, then Recording 2 starts (with a new recording_run).
        let _ = stream_stopped(&r.app, 1000);
        r.press_start().unwrap();
        let segs_before = r.project().segments.len();

        // Late ResumeReached from old_run arrives: must settle without opening an extra Segment.
        assert!(resume_reached(&r.app, true, Some(1000), stale_ticket, old_run).is_none());
        assert_eq!(r.project().segments.len(), segs_before);
        assert!(!r.app.pause_barrier.is_pending());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rewind_pause_rewind_resume_during_drain_cuts_pre_pause_mistake() {
        let (dir, app) = make_async_app();
        app.settings.write().unwrap().default_rewind_seconds = 2.0;

        let mut queued = Vec::new();
        for i in 0..4u64 {
            let g = queued_gop(i * 1000, (i + 1) as u8);
            let p = app.buffer.push_next(g.clone());
            queued.push((i * 1000, p, g));
        }
        // First 3 GOPs are already on disk; the 4th still waits in the queue when Pause is pressed.
        for (pts_ms, p, g) in &queued[..3] {
            commit(
                &app,
                IncomingGop {
                    seq: p.seq,
                    epoch_id: p.epoch_id,
                    source_id: p.source_id,
                    pts_ms: *pts_ms,
                    from_queue: true,
                    after_pause_epoch: None,
                    gop: g,
                },
            );
        }

        // Pause -> Rewind -> Resume, all during the drain.
        let e1 = begin_pause(&app, true).unwrap().unwrap();
        let cmd_app = Arc::clone(&app);
        let cmd =
            tokio::spawn(async move { crate::rewind::rewind_after_barrier(&cmd_app, 0).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!cmd.is_finished(), "Rewind must wait for Pause drain");

        // Resume is pressed before PauseReached settles, setting resume_pending != 0.
        app.is_paused.store(false, SeqCst);
        app.resume_pending.store(e1.epoch, SeqCst);

        // Drain the final pre-pause GOP and settle PauseReached, then yield to Rewind.
        let (pts_ms, p3, g3) = &queued[3];
        commit(
            &app,
            IncomingGop {
                seq: p3.seq,
                epoch_id: p3.epoch_id,
                source_id: p3.source_id,
                pts_ms: *pts_ms,
                from_queue: true,
                after_pause_epoch: None,
                gop: g3,
            },
        );
        let _ = pause_reached(&app, e1.epoch, e1.ticket);
        app.pause_barrier.yield_to_commands().await;
        cmd.await.unwrap().unwrap();

        // Post-resume speech arrives and stream stops.
        let g4 = queued_gop(5000, 5);
        let p4 = app.buffer.push_next(g4.clone());
        commit(
            &app,
            IncomingGop {
                seq: p4.seq,
                epoch_id: p4.epoch_id,
                source_id: p4.source_id,
                pts_ms: 5000,
                from_queue: true,
                after_pause_epoch: Some(e1.epoch),
                gop: &g4,
            },
        );
        let proj = stream_stopped(&app, 6000).unwrap();
        let takes = &proj.segments[0].takes;
        assert_eq!(takes.len(), 3, "expected Good + Abandoned(OUT) + Good");
        assert_eq!(takes[0].state, TakeState::Active);
        assert_eq!(takes[1].state, TakeState::Abandoned);
        assert_eq!(takes[2].state, TakeState::Active);
        assert_eq!(
            takes_on_disk(dir.path(), &proj),
            vec![vec![1, 2], vec![3, 4], vec![5]],
            "Rewind during Pause must cut the pre-pause mistake even if Resume happened during the drain"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rewind_pause_resume_speak_rewind_pause_during_drain_keeps_pre_pause_good_and_cuts_mistake(
    ) {
        let (dir, app) = make_async_app();
        app.settings.write().unwrap().default_rewind_seconds = 2.0;

        let mut queued = Vec::new();
        for i in 0..4u64 {
            let g = queued_gop(i * 1000, (i + 1) as u8);
            let p = app.buffer.push_next(g.clone());
            queued.push((i * 1000, p, g));
        }
        for (pts_ms, p, g) in &queued[..3] {
            commit(
                &app,
                IncomingGop {
                    seq: p.seq,
                    epoch_id: p.epoch_id,
                    source_id: p.source_id,
                    pts_ms: *pts_ms,
                    from_queue: true,
                    after_pause_epoch: None,
                    gop: g,
                },
            );
        }

        // Pause 1 -> Resume -> say something wrong -> Rewind -> Pause 2, all during Pause 1's drain.
        let e1 = begin_pause(&app, true).unwrap().unwrap();
        app.is_paused.store(false, SeqCst);
        app.resume_pending.store(e1.epoch, SeqCst);

        // Mistake is in the open group after Resume while Pause 1 still drains.
        let bad_seq = app.buffer.next_seq();
        app.stats.last_timestamp_ms.store(5500, SeqCst);
        let cmd_app = Arc::clone(&app);
        let cmd =
            tokio::spawn(async move { crate::rewind::rewind_after_barrier(&cmd_app, 0).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!cmd.is_finished(), "Rewind must wait for Pause 1 drain");

        // The mistake finishes its GOP, then Pause 2 is pressed before Pause 1 finishes draining.
        let g_bad = queued_gop(5000, 5);
        let p_bad = app.buffer.push_next(g_bad.clone());
        assert_eq!(p_bad.seq, bad_seq);
        let e2 = begin_pause(&app, true).unwrap().unwrap();
        assert!(app.is_paused.load(SeqCst));
        assert_eq!(app.resume_pending.load(SeqCst), 0);

        // Drain g3, settle Pause 1, yield so Rewind runs using its press-time state.
        let (pts_ms, p3, g3) = &queued[3];
        commit(
            &app,
            IncomingGop {
                seq: p3.seq,
                epoch_id: p3.epoch_id,
                source_id: p3.source_id,
                pts_ms: *pts_ms,
                from_queue: true,
                after_pause_epoch: None,
                gop: g3,
            },
        );
        let _ = pause_reached(&app, e1.epoch, e1.ticket);
        app.pause_barrier.yield_to_commands().await;
        cmd.await.unwrap().unwrap();

        // Now the post-resume mistake commits from the queue, then Pause 2 settles and stream stops.
        commit(
            &app,
            IncomingGop {
                seq: p_bad.seq,
                epoch_id: p_bad.epoch_id,
                source_id: p_bad.source_id,
                pts_ms: 5000,
                from_queue: true,
                after_pause_epoch: Some(e1.epoch),
                gop: &g_bad,
            },
        );
        let _ = pause_reached(&app, e2.epoch, e2.ticket);
        app.pause_barrier.yield_to_commands().await;
        let proj = stream_stopped(&app, 6000).unwrap();

        let takes: Vec<_> = proj.segments[0]
            .takes
            .iter()
            .filter(|t| t.duration_ms > 0)
            .collect();
        assert_eq!(
            takes.len(),
            2,
            "expected Good pre-pause + Abandoned mistake"
        );
        assert_eq!(takes[0].state, TakeState::Active);
        assert_eq!(takes[1].state, TakeState::Abandoned);
        assert_eq!(
            takes_on_disk(dir.path(), &proj),
            vec![vec![1, 2, 3, 4], vec![5]],
            "good pre-pause footage must stay intact and the post-resume mistake must be left out"
        );
    }
}
