//! Rewind: the last seconds do not go into the video, and recording goes on at once.
//!
//! The running Take ends some groups earlier. The groups after that become an Abandoned Take right
//! behind it, and a new Take in the same Segment gets everything that is recorded from now on. Export,
//! chapters, totals and pictures only know Takes, so they need no rule of their own for this.
//!
//! A cut is only possible between groups. The group that is open at the press holds the end of the
//! stumble, so it belongs to the part that is left out, although it arrives later.
//!
//! How far one press goes: at least the seconds of the setting, but never further back than the last
//! pause and never into a Take that the person began on their own. If the running part is shorter than
//! that, only this part begins again, because the part before it was already found good. Only presses
//! in a row, without anything said between them, go on into the part before.

use crate::buffer::SourceId;
use crate::project_commands::{
    self as commands, insert_take_at_anchor, new_recording_take, next_take_id,
};
use crate::types::{Marker, Project, Rewound, Take, TakeState};
use crate::AppState;
use std::sync::atomic::Ordering::SeqCst;

/// The number of a rest that the person deleted. No Take has it.
pub const DELETED: u64 = u64::MAX;

/// Two presses within this time are one wish to go further back.
const IN_A_ROW_MS: u64 = 2_000;

/// One group of a recording, as it was saved. Kept in memory as long as the steps of Undo.
#[derive(Debug, Clone, Copy)]
pub struct SavedGroup {
    pub seq: u64,
    pub source: SourceId,
    pub pts_ms: u64,
    pub length_ms: u64,
    /// The first group after Resume.
    pub after_pause: bool,
}

impl SavedGroup {
    fn end_ms(&self) -> u64 {
        self.pts_ms + self.length_ms
    }
}

/// Every group saved since launch, oldest first. Numbers only go up, also across recordings.
#[derive(Default)]
pub struct SavedGroups(Vec<SavedGroup>);

impl SavedGroups {
    pub fn push(&mut self, group: SavedGroup) {
        debug_assert!(self.0.last().is_none_or(|last| last.seq < group.seq));
        self.0.push(group);
    }

    pub fn newest(&self) -> Option<u64> {
        self.0.last().map(|group| group.seq)
    }

    pub fn get(&self, seq: u64) -> Option<&SavedGroup> {
        let at = self.0.binary_search_by_key(&seq, |group| group.seq).ok()?;
        self.0.get(at)
    }

    /// Where the last group of the running Take ends.
    pub fn end_of_running(&self, project: &Project) -> Option<u64> {
        let take = find(project, project.recording_take_id?)?;
        let last = self.get(take.buffer_range.last_gop_index);
        last.filter(|_| take.duration_ms > 0)
            .map(SavedGroup::end_ms)
    }
}

/// The moment of a press.
#[derive(Debug, Clone, Copy)]
pub struct Press {
    /// How far back, at least.
    pub back_ms: u64,
    /// How long the press waited before it got here.
    pub waited_ms: u64,
    /// On the clock of the stream.
    pub at_ms: u64,
    /// On a clock that never stands still, unlike the one of a stream that stalls.
    pub wall_ms: u64,
    /// The group that is being filled. `None` while paused: Pause drops it.
    pub open: Option<u64>,
    /// Resume was pressed, and no group has arrived since.
    pub just_resumed: bool,
}

/// Where a Take is cut.
struct Cut {
    /// The first group that is left out. One more than the last if all of them stay.
    first_out: u64,
    /// The seconds were not reached because of a pause.
    at_pause: bool,
    /// Nothing of the Take stays.
    all: bool,
}

fn find(project: &Project, id: u64) -> Option<&Take> {
    let mut takes = project.segments.iter().flat_map(|s| &s.takes);
    takes.find(|t| t.id == id)
}

fn find_mut(project: &mut Project, id: u64) -> Option<&mut Take> {
    let mut takes = project.segments.iter_mut().flat_map(|s| &mut s.takes);
    takes.find(|t| t.id == id)
}

/// Go back from the end of `take` until `back_ms` is reached. `gone_ms` is already left out.
fn cut(take: &Take, groups: &SavedGroups, gone_ms: u64, back_ms: u64) -> Cut {
    let range = &take.buffer_range;
    let mut first_out = range.last_gop_index + 1;
    let mut gone_ms = gone_ms;
    let mut at_pause = false;
    while gone_ms < back_ms && first_out > range.first_gop_index && !at_pause {
        let Some(group) = groups.get(first_out - 1) else {
            break;
        };
        first_out = group.seq;
        gone_ms += group.length_ms;
        at_pause = group.after_pause && gone_ms < back_ms;
    }
    Cut {
        first_out,
        at_pause,
        all: first_out <= range.first_gop_index,
    }
}

/// Put an empty Take right behind `id`. Returns its number.
fn add_behind(project: &mut Project, id: u64, state: TakeState, now: &str) -> Option<u64> {
    let new = next_take_id(project);
    let segment = project
        .segments
        .iter_mut()
        .find(|s| s.takes.iter().any(|t| t.id == id))?;
    let at = segment.takes.iter().position(|t| t.id == id)? + 1;
    let mut take = new_recording_take(new, segment.id, 0, 0, now);
    take.state = state;
    segment.takes.insert(at, take);
    segment.modified_at = now.to_string();
    Some(new)
}

fn bump(take: &mut Take, now: &str) {
    take.media_generation = Some(take.media_generation.unwrap_or(0).saturating_add(1));
    take.modified_at = now.to_string();
}

/// The marks from `from_ms` on, as they stand in the Take that gets this part. A mark on the join
/// belongs to the picture after it.
fn take_marks(project: &mut Project, id: u64, from_ms: u64, to: Option<u64>) -> Vec<Marker> {
    let Some((take, to)) = find_mut(project, id).zip(to) else {
        return Vec::new();
    };
    let (mut marks, stay): (Vec<_>, Vec<_>) = std::mem::take(&mut take.markers)
        .into_iter()
        .partition(|mark| mark.position_ms >= from_ms);
    take.markers = stay;
    for mark in &mut marks {
        mark.take_id = to;
        mark.position_ms -= from_ms;
    }
    marks
}

/// Move the groups from `first_out` on, and the marks on them, into an Abandoned Take behind this one.
/// If the row behind it is the rest of an earlier press, that row grows to the front instead.
fn split(
    project: &mut Project,
    groups: &SavedGroups,
    id: u64,
    first_out: u64,
    now: &str,
) -> Option<u64> {
    let take = find(project, id)?;
    let (first, last) = (first_out, take.buffer_range.last_gop_index);
    let first_group = *groups.get(first)?;
    let last_kept = *groups.get(first.checked_sub(1)?)?;
    let out_ms: u64 = (first..=last)
        .map(|seq| groups.get(seq).map_or(0, |group| group.length_ms))
        .sum();
    let segment = project
        .segments
        .iter()
        .find(|s| s.takes.iter().any(|t| t.id == id))?;
    let at = segment.takes.iter().position(|t| t.id == id)?;
    let waiting = project.rewound.as_ref().map(|last| last.rest);
    let earlier = segment.takes.get(at + 1).filter(|next| {
        let follows = next.media_source_id == take.media_source_id
            && next.buffer_range.first_gop_index == last + 1;
        let still_empty = next.duration_ms == 0 && Some(next.id) == waiting;
        next.state == TakeState::Abandoned && (still_empty || (next.duration_ms > 0 && follows))
    });
    let out = match earlier.map(|next| next.id) {
        Some(next) => next,
        None => add_behind(project, id, TakeState::Abandoned, now)?,
    };

    let kept_ms = find(project, id)?.duration_ms.saturating_sub(out_ms);
    let mut marks = take_marks(project, id, kept_ms, Some(out));
    let take = find_mut(project, id)?;
    let mut range = take.buffer_range.clone();
    take.buffer_range.last_gop_index = last_kept.seq;
    take.buffer_range.end_timestamp_ms = last_kept.pts_ms;
    take.duration_ms = kept_ms;
    bump(take, now);
    let source = take.media_source_id.clone();

    let rest = find_mut(project, out)?;
    range.first_gop_index = first;
    range.start_timestamp_ms = first_group.pts_ms;
    if rest.duration_ms > 0 {
        range.last_gop_index = rest.buffer_range.last_gop_index;
        range.end_timestamp_ms = rest.buffer_range.end_timestamp_ms;
        for mark in &mut rest.markers {
            mark.position_ms += out_ms;
        }
    }
    marks.append(&mut rest.markers);
    rest.markers = marks;
    rest.buffer_range = range;
    rest.duration_ms += out_ms;
    rest.media_source_id = source;
    bump(rest, now);
    Some(out)
}

fn leave_out(project: &mut Project, id: u64, now: &str) {
    if let Some(take) = find_mut(project, id) {
        take.state = TakeState::Abandoned;
        take.modified_at = now.to_string();
    }
}

/// One press on Rewind. Returns whether it changed anything.
pub fn rewind(project: &mut Project, groups: &SavedGroups, press: &Press, now: &str) -> bool {
    let running = match project.recording_take_id {
        Some(id) if find(project, id).is_some() => id,
        // Recording has begun, and the first group is not complete. It becomes the part left out.
        _ if press.open.is_some() => {
            let anchor = project.recording_segment_id;
            let anchored = project.segments.iter().position(|s| Some(s.id) == anchor);
            let Some(at) = anchored.or(project.segments.len().checked_sub(1)) else {
                return false;
            };
            let id = next_take_id(project);
            let after = project.recording_insert_after;
            let mut take = new_recording_take(id, project.segments[at].id, 0, 0, now);
            take.press_started_ms = project.pending_press_started_ms.take();
            if insert_take_at_anchor(&mut project.segments[at], take, after, now) {
                project.recording_insert_after = Some(id);
            }
            id
        }
        _ => return false,
    };
    let Some(take) = find(project, running) else {
        return false;
    };
    let last = project
        .rewound
        .clone()
        .filter(|last| last.going_on == running);
    let empty = take.duration_ms == 0;
    let in_a_row = last.as_ref().is_some_and(|last| {
        let waited = press.wall_ms.saturating_sub(last.wall_ms);
        // While paused nothing is recorded, however long it takes.
        waited <= IN_A_ROW_MS || (empty && last.paused && press.open.is_none())
    });

    let mut before = last.as_ref().and_then(|last| last.before);
    let mut at_pause = last.as_ref().is_some_and(|last| last.at_pause);
    let mut used_up = true;
    // The page says how much is left out. Presses in a row are one answer.
    let mut out = match &last {
        Some(last) if in_a_row => last.out.clone(),
        _ => Vec::new(),
    };
    let mut changed = true;
    // The Take that gets the open group.
    let has_rest = last
        .as_ref()
        .is_some_and(|last| find(project, last.rest).is_some());
    let rest = if empty {
        match last.as_ref().filter(|_| has_rest) {
            Some(last) => {
                changed = press.open.is_some();
                last.rest
            }
            None if press.open.is_none() => return false,
            None => {
                leave_out(project, running, now);
                running
            }
        }
    } else {
        let saved_to = groups.get(take.buffer_range.last_gop_index);
        let open_ms = match (press.open, saved_to) {
            (Some(_), Some(group)) => press.at_ms.saturating_sub(group.end_ms()),
            _ => 0,
        };
        let cut = if press.just_resumed {
            Cut {
                first_out: take.buffer_range.last_gop_index + 1,
                at_pause: true,
                all: false,
            }
        } else {
            cut(take, groups, open_ms, press.back_ms + press.waited_ms)
        };
        if cut.all {
            leave_out(project, running, now);
            running
        } else {
            used_up = false;
            before = Some(running);
            at_pause = cut.at_pause;
            let rest = if cut.first_out > take.buffer_range.last_gop_index {
                let kept_ms = take.duration_ms;
                let rest = add_behind(project, running, TakeState::Abandoned, now);
                // A mark whose picture is in the open group stands behind the end so far.
                let marks = take_marks(project, running, kept_ms, rest);
                if let Some(rest) = rest.and_then(|rest| find_mut(project, rest)) {
                    rest.markers = marks;
                }
                rest
            } else {
                split(project, groups, running, cut.first_out, now)
            };
            let Some(rest) = rest else {
                return false;
            };
            rest
        }
    };

    if let Some(earlier) = before.filter(|_| used_up && in_a_row && !at_pause) {
        let whole = find(project, earlier)
            .filter(|take| take.state == TakeState::Active && take.duration_ms > 0)
            .map(|take| cut(take, groups, 0, press.back_ms));
        if let Some(cut) = whole {
            changed = true;
            at_pause = cut.at_pause;
            if cut.all {
                leave_out(project, earlier, now);
                out.push(earlier);
                before = None;
            } else {
                split(project, groups, earlier, cut.first_out, now);
            }
        }
    }
    if !changed {
        return false;
    }
    if !out.contains(&rest) {
        out.push(rest);
    }

    let going_on = if empty && has_rest {
        running
    } else {
        let Some(new) = add_behind(project, rest, TakeState::Active, now) else {
            return false;
        };
        new
    };
    if project.recording_insert_after == Some(running) {
        project.recording_insert_after = Some(going_on);
    }
    project.recording_take_id = Some(going_on);
    static NUMBER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let number = NUMBER.fetch_add(1, SeqCst);
    project.rewound = Some(Rewound {
        rest,
        open: press.open,
        first_open: last
            .filter(|last| last.rest == rest)
            .and_then(|last| last.first_open)
            .or(press.open),
        pressed_ms: press.at_ms,
        wall_ms: press.wall_ms,
        made: number,
        press: number,
        paused: press.open.is_none(),
        before,
        at_pause,
        going_on,
        out,
    });
    project.modified_at = now.to_string();
    true
}

/// The press ends the part that is left out and begins the new one. The kept part ends at its cut.
fn stamp(project: &mut Project, at_ms: u64) {
    let Some(last) = project.rewound.clone() else {
        return;
    };
    if let Some(rest) = find_mut(project, last.rest) {
        rest.press_ended_ms = Some(at_ms);
    }
    if let Some(new) = find_mut(project, last.going_on) {
        new.press_started_ms.get_or_insert(at_ms);
    }
}

/// The rest got no group, because Pause or the end of the stream dropped the open one.
pub fn drop_empty_rest(project: &mut Project) {
    let running = project.recording_take_id;
    let rest = project.rewound.as_ref().map(|last| last.rest);
    let Some(rest) = rest.filter(|rest| Some(*rest) != running) else {
        return;
    };
    for segment in &mut project.segments {
        segment
            .takes
            .retain(|take| take.id != rest || take.duration_ms > 0);
    }
}

/// What the last Rewind left out, for the page to say once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LeftOut {
    /// Another number for every press.
    pub press: u64,
    pub ms: u64,
    /// The group that was open at the press is in, or will not come any more.
    pub settled: bool,
}

pub fn left_out(app: &AppState) -> Option<LeftOut> {
    let project = app.project.read().ok()?;
    let last = project.rewound.as_ref()?;
    let takes = project.segments.iter().flat_map(|s| &s.takes);
    let out = takes.filter(|take| last.out.contains(&take.id));
    let newest = app.saved_groups.lock().ok()?.newest();
    let arrived = last.open.is_none_or(|open| newest >= Some(open));
    let recording = app.assignment_started.load(SeqCst) && !app.is_paused.load(SeqCst);
    Some(LeftOut {
        press: last.press,
        ms: out.map(|take| take.duration_ms).sum(),
        settled: arrived || !recording,
    })
}

/// Milliseconds since the app began. Only differences count.
fn wall_ms() -> u64 {
    static BEGAN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let began = BEGAN.get_or_init(std::time::Instant::now);
    began.elapsed().as_millis() as u64 + LONGEST_WAIT_MS
}

/// The same rule as `secondsOf` on the page: a value that means nothing counts as the default.
fn seconds_of(setting: f32) -> f64 {
    if setting.is_finite() && setting > 0.0 {
        f64::from(setting)
    } else {
        10.0
    }
}

/// A press that waited longer in a page that hangs counts as this old.
const LONGEST_WAIT_MS: u64 = 30_000;

/// Rewind the recording by the seconds of the setting. The press was `age_ms` before `wall_ms`.
pub fn press(app: &AppState, wall_ms: u64, age_ms: u64) -> Result<Project, String> {
    let paused = app.is_paused.load(SeqCst);
    let (snap, before) = press_in_memory(app, wall_ms, age_ms, 0, paused)?;
    finish_press(app, snap, before)
}

fn finish_press(app: &AppState, snap: Project, before: Option<Project>) -> Result<Project, String> {
    if let Some(before) = before {
        commands::log_verb(app, "rewind", None, before.recording_take_id);
        commands::push_undo(app, before);
    }
    commands::autosaved(app, Ok(snap))
}

/// Apply the in-memory Rewind cut without writing to disk so a `PauseBarrier` turn can be released
/// before autosave. `press_wall_ms` is the wall clock at the press, `age_ms` is the press age before
/// entering the barrier, and `extra_wait_ms` is stream time that elapsed while waiting on the barrier.
pub fn press_in_memory(
    app: &AppState,
    press_wall_ms: u64,
    age_ms: u64,
    extra_wait_ms: u64,
    paused_at_press: bool,
) -> Result<(Project, Option<Project>), String> {
    let age_ms = age_ms.min(LONGEST_WAIT_MS);
    let waited_ms = age_ms.saturating_add(extra_wait_ms).min(LONGEST_WAIT_MS);
    let seconds = app
        .settings
        .read()
        .map_err(|error| {
            tracing::warn!(
                target: "retakeforge::project",
                command = "project_rewind",
                error = "settings lock poisoned",
                "Rewind not applied"
            );
            error.to_string()
        })?
        .default_rewind_seconds;
    // The open group is named before the project is locked. If it is saved meanwhile, the Take knows it.
    let open = app.buffer.next_seq();
    let at_ms = app.stats.last_timestamp_ms.load(SeqCst);
    let mut project = app.project.write().map_err(|error| {
        tracing::warn!(
            target: "retakeforge::project",
            command = "project_rewind",
            error = "project lock poisoned",
            "Rewind not applied"
        );
        error.to_string()
    })?;
    if !app.assignment_started.load(SeqCst) {
        return Ok((project.clone(), None));
    }
    let paused = paused_at_press || app.is_paused.load(SeqCst);
    let press = Press {
        back_ms: (seconds_of(seconds) * 1000.0) as u64,
        // The seconds count from the press. What came while it waited is left out as well.
        waited_ms,
        at_ms,
        wall_ms: press_wall_ms.saturating_sub(age_ms),
        open: (!paused).then_some(open),
        just_resumed: app.resume_pending.load(SeqCst) != 0,
    };
    let groups = app.saved_groups.lock().map_err(|error| {
        tracing::warn!(
            target: "retakeforge::project",
            command = "project_rewind",
            project = project.id,
            take = project.recording_take_id.unwrap_or(0),
            at_ms = press.at_ms,
            error = "saved groups lock poisoned",
            "Rewind not applied"
        );
        error.to_string()
    })?;
    let before = project.clone();
    let now = chrono::Utc::now().to_rfc3339();
    if !rewind(&mut project, &groups, &press, &now) {
        // A half-made change must not stay.
        *project = before;
        tracing::info!(
            target: "retakeforge::project",
            command = "project_rewind",
            project = project.id,
            take = project.recording_take_id.unwrap_or(0),
            at_ms = press.at_ms,
            "Rewind had no effect"
        );
        return Ok((project.clone(), None));
    }
    stamp(&mut project, at_ms);
    // A press that only moves the end of the open part shows nothing, so Undo has nothing to do.
    let shown = |project: &Project| -> Vec<(u64, u64, TakeState)> {
        let takes = project.segments.iter().flat_map(|s| &s.takes);
        takes.map(|t| (t.id, t.duration_ms, t.state)).collect()
    };
    let undo_before = if shown(&before) == shown(&project) {
        if let (Some(now), Some(made)) = (&mut project.rewound, &before.rewound) {
            now.made = made.made;
        }
        None
    } else {
        Some(before)
    };
    Ok((project.clone(), undo_before))
}

/// Apply Rewind while waiting in order behind any pending PauseBarrier ticket, capturing the
/// press clock and stream time before the wait so Rewind after Resume during a drain never cuts late.
pub async fn rewind_after_barrier(app: &AppState, age_ms: u64) -> Result<Project, String> {
    let paused_at_press = app.is_paused.load(SeqCst);
    let pressed_wall = wall_ms();
    let pressed_at_ms = app.stats.last_timestamp_ms.load(SeqCst);
    let (snap, before) = {
        let _turn = app
            .pause_barrier
            .enter(app, crate::project_commands::PAUSE_WAIT_LIMIT)
            .await?;
        let extra_wait_ms = if paused_at_press || app.is_paused.load(SeqCst) {
            0
        } else {
            let stream_wait = app
                .stats
                .last_timestamp_ms
                .load(SeqCst)
                .saturating_sub(pressed_at_ms);
            let wall_wait = wall_ms().saturating_sub(pressed_wall);
            stream_wait.max(wall_wait)
        };
        let clock = if paused_at_press {
            wall_ms()
        } else {
            pressed_wall
        };
        let res = press_in_memory(app, clock, age_ms, extra_wait_ms, paused_at_press)?;
        if let Some(ref before) = res.1 {
            commands::push_undo(app, before.clone());
        }
        res
    };
    if let Some(before) = before {
        commands::log_verb(app, "rewind", None, before.recording_take_id);
    }
    commands::autosaved(app, Ok(snap))
}

/// Capture verb: leave out the last seconds and go on recording.
#[tauri::command]
pub async fn project_rewind(
    age_ms: Option<u64>,
    app: tauri::State<'_, AppState>,
) -> Result<Project, String> {
    rewind_after_barrier(app.inner(), age_ms.unwrap_or(0)).await
}

#[cfg(test)]
#[path = "rewind_tests.rs"]
mod tests;
