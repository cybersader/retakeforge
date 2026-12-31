//! Marks set while a Take records.
//!
//! A press belongs to the picture that arrived last, on the clock of the stream. The preview runs
//! seconds behind, so its time says nothing. Whose picture that is becomes certain only when its group is
//! saved: after New Segment or Retry, the open group goes into the next Take. So a mark is shown at once
//! in the running Take, and settles with its group.

use crate::project_commands;
use crate::types::{Marker, MarkerBehavior, MarkerType, Project, Take};
use crate::AppState;
use std::sync::atomic::Ordering::SeqCst;

/// A mark whose group is not saved yet.
pub struct OpenMark {
    at_ms: u64,
    pause_epoch: u64,
    marker: Marker,
    /// It is in the running Take already. If it is gone from there later, the person removed it.
    shown: bool,
}

fn takes(project: &mut Project) -> impl Iterator<Item = &mut Take> {
    project.segments.iter_mut().flat_map(|s| &mut s.takes)
}

/// Set a mark at this moment of the recording. Returns the project from before if it changed, for Undo.
/// Before the first group there is no Take to change, and `settle` returns it.
pub fn set(app: &AppState, behavior: Option<MarkerBehavior>) -> Result<Option<Project>, String> {
    set_at(
        app,
        behavior,
        project_commands::press_stream_ms(app),
        app.stats.pauses.load(SeqCst),
    )
}

/// Set a mark at a previously captured press moment (`pressed_at_ms`, `pressed_pause_epoch`) so a
/// mark that waited on `PauseBarrier` still lands on the picture from when the key was pressed.
pub fn set_at(
    app: &AppState,
    behavior: Option<MarkerBehavior>,
    pressed_at_ms: Option<u64>,
    pressed_pause_epoch: u64,
) -> Result<Option<Project>, String> {
    let mut project = app.project.write().map_err(|e| e.to_string())?;
    let mut open = app.open_marks.lock().map_err(|e| e.to_string())?;
    let Some(at_ms) = pressed_at_ms else {
        return Ok(None);
    };
    if !app.assignment_started.load(SeqCst) {
        return Ok(None);
    }
    let before = project.clone();
    let taken = open.iter().map(|mark| mark.marker.id).max().unwrap_or(0);
    let now = chrono::Utc::now().to_rfc3339();
    let mut marker = Marker {
        id: project_commands::next_marker_id(&project).max(taken + 1),
        take_id: 0,
        position_ms: 0,
        marker_type: MarkerType::Flag,
        label: String::new(),
        behavior,
        color: None,
        created_at: now.clone(),
        modified_at: now.clone(),
    };
    // While it is paused nothing arrives for the Take, so the mark is at its end and stays there.
    let paused = app.is_paused.load(SeqCst);
    // After a pause the Take goes on at its end, whatever the clock says.
    let since = if paused || app.resume_pending.load(SeqCst) != 0 {
        0
    } else {
        at_ms.saturating_sub(app.last_group_end_ms.load(SeqCst))
    };
    let running = project.recording_take_id;
    let mut shown = false;
    if let Some(take) = takes(&mut project).find(|t| Some(t.id) == running && t.duration_ms > 0) {
        marker.take_id = take.id;
        marker.position_ms = take.duration_ms + since;
        take.markers.push(marker.clone());
        take.modified_at = now.clone();
        shown = true;
    }
    if !(paused && shown) {
        open.push(OpenMark {
            at_ms,
            pause_epoch: pressed_pause_epoch,
            marker,
            shown,
        });
    }
    project.modified_at = now;
    Ok(shown.then_some(before))
}

/// A group was saved, and one Take ends with it now. That is the running one, or after Rewind the part that
/// was left out. The marks in the group get their place there.
/// Returns the project from before each mark that only appears now.
pub fn settle(
    app: &AppState,
    project: &mut Project,
    seq: u64,
    start_ms: u64,
    length_ms: u64,
) -> Vec<Project> {
    let mut steps = Vec::new();
    let end_ms = start_ms + length_ms;
    app.last_group_end_ms.store(end_ms, SeqCst);
    let Ok(mut open) = app.open_marks.lock() else {
        return steps;
    };
    let mut all = project.segments.iter().flat_map(|s| &s.takes);
    let holder = all
        .find(|t| t.duration_ms > 0 && t.buffer_range.last_gop_index == seq)
        .map(|t| t.id);
    // The picture that arrives together with the press can be the first of the next group.
    let (here, later): (Vec<_>, Vec<_>) = open.drain(..).partition(|mark| mark.at_ms < end_ms);
    *open = later;
    for mark in here {
        let mut marker = mark.marker;
        if mark.shown {
            let found = takes(project).find_map(|take| {
                let at = take.markers.iter().position(|m| m.id == marker.id)?;
                Some(take.markers.remove(at))
            });
            // With the name that it may have got since.
            let Some(found) = found else { continue };
            marker = found;
        } else if holder.is_some() {
            steps.push(project.clone());
        }
        if let Some(take) = takes(project).find(|t| Some(t.id) == holder) {
            let before = take.duration_ms.saturating_sub(length_ms);
            marker.take_id = take.id;
            marker.position_ms = before + mark.at_ms.saturating_sub(start_ms);
            take.markers.push(marker);
            take.markers.sort_by_key(|m| m.position_ms);
        }
    }
    steps
}

/// Pause throws the open group away. Marks placed before Pause `epoch` stay in their Take at its
/// end; marks placed after a later Resume (`pause_epoch >= epoch`) wait for their own group.
/// Returns true if any shown marker's position was adjusted.
pub fn hold(app: &AppState, project: &mut Project, epoch: u64) -> bool {
    let mut changed = false;
    if let Ok(mut open) = app.open_marks.lock() {
        let (shown, waiting): (Vec<_>, Vec<_>) = open
            .drain(..)
            .partition(|mark| mark.shown && mark.pause_epoch < epoch);
        *open = waiting;
        for mark in shown {
            for take in takes(project) {
                let end = take.duration_ms;
                for marker in take.markers.iter_mut().filter(|m| m.id == mark.marker.id) {
                    let clamped = marker.position_ms.min(end);
                    if clamped != marker.position_ms {
                        marker.position_ms = clamped;
                        changed = true;
                    }
                }
            }
        }
    }
    changed
}

/// The recording is over. Footage that was not saved can hold no mark.
pub fn end(app: &AppState, project: &mut Project) {
    let _ = hold(app, project, u64::MAX);
    if let Ok(mut open) = app.open_marks.lock() {
        open.clear();
    }
    app.last_group_end_ms.store(0, SeqCst);
}
