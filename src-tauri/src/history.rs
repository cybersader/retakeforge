//! Undo and Redo put an earlier project back, but never at the price of footage.
//!
//! A step is a whole project from the moment before an action. Groups that were saved after that
//! moment are not part of the action, so they stay: a Take that grew keeps its length, and a Take that
//! did not exist yet is carried over. A Take that is missing because the person deleted it was known at
//! that moment, and may go again.
//!
//! Rewind moves groups from one Take to another, so a Take can also be shorter or longer than in the
//! step for that reason. A group belongs to one Take, and the step says to which. Groups that the step
//! does not know go where recording went at that moment.

use crate::project_commands::{is_end_of_a_discard, live_apply_gop};
use crate::rewind::SavedGroups;
use crate::types::{NoteTarget, Project, ProjectStatus, Take, TakeState};
use std::collections::{BTreeSet, HashSet};

#[derive(Clone)]
pub struct Step {
    pub project: Project,
    /// Every Take with footage up to this project, also the deleted ones. An empty one that is gone was
    /// not deleted, and can have got footage since.
    known: HashSet<String>,
}

fn key(take: &Take) -> String {
    match &take.take_ownership_id {
        Some(id) => format!("{id:?}"),
        None => format!("{}:{}", take.id, take.buffer_range.first_gop_index),
    }
}

fn takes(project: &Project) -> impl Iterator<Item = &Take> {
    project.segments.iter().flat_map(|segment| &segment.takes)
}

/// The number of this Take in another version of the project.
fn number_of(project: &Project, take: &Take) -> Option<u64> {
    let key = key(take);
    takes(project).find(|t| self::key(t) == key).map(|t| t.id)
}

impl Step {
    /// `project` as it is, or was, after `earlier`.
    pub fn after(project: Project, earlier: Option<&Step>) -> Self {
        let with_footage = |project: &Project| -> Vec<String> {
            let takes = takes(project).filter(|t| t.duration_ms > 0);
            takes.map(key).collect()
        };
        let mut known: HashSet<String> = with_footage(&project).into_iter().collect();
        if let Some(step) = earlier {
            known.extend(step.known.iter().cloned());
            known.extend(with_footage(&step.project));
        }
        Self { project, known }
    }

    /// The project of this step, with everything that was recorded up to `live`.
    pub fn restore(
        &self,
        live: &Project,
        recording: bool,
        paused: bool,
        groups: &SavedGroups,
    ) -> Result<Project, String> {
        let mut target = self.project.clone();
        // A later press can have moved the end of the part that is left out, without a step of its own.
        if let (Some(old), Some(now)) = (&mut target.rewound, &live.rewound) {
            if old.made == now.made {
                old.open = now.open;
                old.first_open = old.first_open.or(now.first_open);
                old.pressed_ms = now.pressed_ms;
                old.wall_ms = now.wall_ms;
                old.paused = now.paused;
            }
        }
        // A number can belong to another Take by now, so the running Take is found by its key.
        let running = live
            .recording_take_id
            .filter(|_| recording)
            .and_then(|id| takes(live).find(|t| t.id == id));
        // Without the Take that Rewind has just begun, the one before the press goes on.
        let from_rewind = running.is_some_and(|running| {
            let last = live.rewound.as_ref();
            last.is_some_and(|last| last.going_on == running.id)
        });
        if let Some(running) = running {
            if !paused
                && running.duration_ms == 0
                && number_of(&target, running).is_none()
                && !from_rewind
            {
                return Err("Can't undo/redo while recording: it would remove the take \
                            currently in progress. Stop recording first."
                    .into());
            }
        }
        let mut recorded_since = matches!(self.project.status, ProjectStatus::Recording);
        // Groups that change hands are put back in the order they were recorded, and those of the
        // running Take with them. Its later ones must not come first.
        let step_ran = self.project.recording_take_id;
        // Does a Take hold a group that was open at the press on Rewind, and so belongs to the rest?
        let rewound = target.rewound.clone();
        let holds_late_group = |take: &Take| {
            let Some(last) = &rewound else {
                return false;
            };
            let (Some(from), Some(open)) = (last.first_open, last.open) else {
                return false;
            };
            let mut all = takes(&self.project);
            if all.any(|t| t.id == last.rest && key(t) == key(take)) {
                return false;
            }
            (from..=open).any(|seq| {
                let group = groups.get(seq);
                holds(take, seq)
                    && group.is_some_and(|group| last.claims(seq, group.pts_ms))
                    && !takes(&self.project).any(|t| holds(t, seq))
            })
        };
        let changes_hands = takes(live).any(|take| {
            let known = takes(&self.project).find(|t| key(t) == key(take));
            take.duration_ms > 0
                && (self.left_out(take)
                    || holds_late_group(take)
                    || self.belongs_elsewhere(take, known, groups))
        });
        let mut unplaced = BTreeSet::new();
        let mut newer = Vec::new();
        for (place, segment) in live.segments.iter().enumerate() {
            for (row, take) in segment.takes.iter().enumerate() {
                if take.duration_ms == 0 {
                    continue;
                }
                let key = key(take);
                let known = target
                    .segments
                    .iter_mut()
                    .flat_map(|s| &mut s.takes)
                    .find(|t| self::key(t) == key);
                let is_new = known.is_none() && !self.known.contains(&key);
                let ran = known.as_ref().is_some_and(|old| Some(old.id) == step_ran);
                // With no Take to go back into, what was left out comes back as a Take of its own.
                if (self.left_out(take) && step_ran.is_some())
                    || holds_late_group(take)
                    || self.belongs_elsewhere(take, known.as_deref(), groups)
                    || (changes_hands && ran && take.media_source_id.is_some())
                {
                    unplaced.extend(self.unknown_groups(take));
                    if let Some(old) = known {
                        changed_hands(old, take);
                        old.press_ended_ms = old.press_ended_ms.or(take.press_ended_ms);
                    }
                } else if let Some(old) = known {
                    recorded_since |= keep_longer(old, take);
                } else if is_new {
                    recorded_since = true;
                    newer.push((place, row));
                }
            }
        }
        // The rest was deleted before its last groups arrived. They come back together with it.
        if let Some(last) = &target.rewound {
            let is_back = takes(&target).any(|t| t.id == last.rest);
            if let (Some(from), Some(open), true) = (last.first_open, last.open, is_back) {
                unplaced.extend((from..=open).filter(|seq| {
                    let group = groups.get(*seq);
                    group.is_some_and(|group| last.claims(*seq, group.pts_ms))
                        && !takes(live).chain(takes(&target)).any(|t| holds(t, *seq))
                }));
            }
        }
        for seq in unplaced {
            recorded_since = true;
            let last_end_ms = groups.end_of_running(&target);
            let placed = groups.get(seq).is_some_and(|group| {
                live_apply_gop(
                    &mut target,
                    false,
                    seq,
                    group.pts_ms,
                    group.length_ms,
                    last_end_ms,
                    group.after_pause,
                    group.source,
                    &live.modified_at,
                )
                .is_ok()
            });
            if !placed {
                tracing::error!(
                    target: "retakeforge::project",
                    command = "history_restore",
                    project = target.id,
                    seq,
                    "A saved group found no Take"
                );
            }
        }
        // The step waits for the first group after a press. If a Take that was begun later got that group,
        // the press of that Take is undone, and the one of the step counts for it.
        let first_group = |at: &(usize, usize)| {
            let take = &live.segments[at.0].takes[at.1];
            take.buffer_range.first_gop_index
        };
        let began_first = newer.iter().map(first_group).min();
        let waiting_press = match began_first {
            Some(_) if live.recording_run == self.project.recording_run => {
                target.pending_press_started_ms.take()
            }
            _ => None,
        };
        for at in newer {
            let begins = waiting_press.filter(|_| Some(first_group(&at)) == began_first);
            carry_over(&mut target, live, at.0, at.1, begins);
        }
        // Where recording goes is a fact of now, never of the step. A Take that was carried over can
        // have a new number.
        let moved = |id: u64| {
            let take = takes(live).find(|t| t.id == id)?;
            number_of(&target, take)
        };
        // The running Take can only go on if it still ends with the newest group.
        // If the step knows it and recorded into another one, it had ended by then.
        let same_run = live.recording_run == self.project.recording_run
            && matches!(self.project.status, ProjectStatus::Recording);
        let goes_on = running.and_then(|running| {
            let id = number_of(&target, running)?;
            if same_run && step_ran != Some(id) && number_of(&self.project, running).is_some() {
                return None;
            }
            let end = |take: &Take| take.buffer_range.last_gop_index;
            takes(&target)
                .find(|t| t.id == id && (running.duration_ms == 0 || end(t) == end(running)))
                .map(|t| t.id)
        });
        // The press that ended the running Take is undone before the next group: that Take goes on.
        let end_is_undone = recording && running.is_none() && same_run;
        // A Take is one piece, so it cannot go on behind a group that it does not have.
        let newest = groups.newest();
        let step_can_go_on = takes(&target).any(|t| {
            Some(t.id) == target.recording_take_id
                && (t.duration_ms == 0 || Some(t.buffer_range.last_gop_index) == newest)
        });
        let step_waits = same_run && target.recording_take_id.is_none();
        let as_in_step = (running.is_some()
            && goes_on.is_none()
            && (step_can_go_on
                || step_waits
                || (target.recording_take_id.is_none() && from_rewind)))
            || (end_is_undone && (step_can_go_on || step_waits));
        let after = live.recording_insert_after.and_then(moved);
        if !as_in_step {
            target.recording_take_id = goes_on;
        } else if target.recording_take_id.is_none() && from_rewind {
            // Rewind was the first press of the recording. What it left out is the Take that goes on.
            let rest = live.rewound.as_ref().map(|last| last.rest);
            let rest = rest.and_then(|id| takes(live).find(|t| t.id == id));
            let back = rest.and_then(|rest| number_of(&target, rest));
            let is_newest = |t: &&Take| {
                t.duration_ms > 0
                    && t.state == TakeState::Active
                    && Some(t.id) == back
                    && Some(t.buffer_range.last_gop_index) == newest
            };
            let goes_on = takes(&target).find(is_newest).map(|t| t.id);
            target.recording_take_id = goes_on;
        }
        // The press that the next Take begins with. If an undone press had used it up, it waits again.
        let waits = target.recording_take_id.is_none() && same_run;
        let unused = waits && waiting_press.is_none();
        let pending = self.project.pending_press_started_ms.filter(|_| unused);
        let pending = live.pending_press_started_ms.or(pending);
        target.pending_press_started_ms = pending.filter(|_| recording);
        // The place for the next Take belonged to a recording that is over. Without one since, it is a
        // choice of the person, and part of the step.
        if (recording || recorded_since) && !as_in_step {
            target.recording_segment_id = live
                .recording_segment_id
                .filter(|id| target.segments.iter().any(|s| s.id == *id));
            target.recording_insert_after = after;
        }
        // What goes on has not ended, whatever a later press did with it.
        let going_on = target.recording_take_id;
        let mut all = target.segments.iter_mut().flat_map(|s| &mut s.takes);
        if let Some(take) = all.find(|t| Some(t.id) == going_on) {
            take.press_ended_ms = None;
        }
        target.recording_run = live.recording_run;
        if recording {
            target.status = live.status.clone();
        } else {
            target.recording_take_id = None;
            if matches!(target.status, ProjectStatus::Recording) {
                target.status = ProjectStatus::Draft;
            }
        }
        // A Take that was still waiting for its first group never got one.
        let waiting = [target.recording_take_id, let_rest_wait(&target, recording)];
        for segment in &mut target.segments {
            segment
                .takes
                .retain(|t| t.duration_ms > 0 || waiting.contains(&Some(t.id)));
        }
        let ended_with = groups.newest().filter(|_| !recording);
        end_of_discards(&mut target, live, &self.project, ended_with);
        Ok(target)
    }

    /// A new Take that is abandoned holds what Rewind left out, and this step comes before that.
    fn left_out(&self, take: &Take) -> bool {
        take.state == TakeState::Abandoned
            && !self.known.contains(&key(take))
            && number_of(&self.project, take).is_none()
    }

    /// Do groups of this Take belong to another one in this step?
    fn belongs_elsewhere(&self, take: &Take, known: Option<&Take>, groups: &SavedGroups) -> bool {
        let Some(source) = &take.media_source_id else {
            return false;
        };
        let own = key(take);
        let range = &take.buffer_range;
        let held_by_another = takes(&self.project).any(|t| {
            t.duration_ms > 0
                && t.media_source_id.as_ref() == Some(source)
                && t.buffer_range.first_gop_index <= range.last_gop_index
                && range.first_gop_index <= t.buffer_range.last_gop_index
                && key(t) != own
        });
        // It grew after the step, but in the step recording had already left it.
        let grew_elsewhere = known.is_some_and(|old| {
            matches!(self.project.status, ProjectStatus::Recording)
                && self.project.recording_take_id != Some(old.id)
                && old.buffer_range.last_gop_index < range.last_gop_index
                && groups.get(range.last_gop_index).is_some()
        });
        held_by_another || grew_elsewhere
    }

    fn unknown_groups<'a>(&'a self, take: &'a Take) -> impl Iterator<Item = u64> + 'a {
        let range = &take.buffer_range;
        (range.first_gop_index..=range.last_gop_index).filter(move |seq| {
            !takes(&self.project).any(|t| {
                t.duration_ms > 0
                    && t.media_source_id == take.media_source_id
                    && (t.buffer_range.first_gop_index..=t.buffer_range.last_gop_index)
                        .contains(seq)
            })
        })
    }
}

/// The part that is left out can still wait for its open group.
fn let_rest_wait(project: &Project, recording: bool) -> Option<u64> {
    let last = project.rewound.as_ref().filter(|_| recording);
    last.map(|last| last.rest)
}

/// The end of a mistake follows its Discard: it is out as long as the Discard is.
fn end_of_discards(target: &mut Project, live: &Project, step: &Project, ended_with: Option<u64>) {
    let mut changes = Vec::new();
    for take in takes(target).filter(|t| Some(t.id) != target.recording_take_id) {
        // The step knows the state of its own Takes. Only the one that was recorded then has ended since.
        let known = number_of(step, take);
        let ran = known.is_some() && known == step.recording_take_id;
        if known.is_some() && !ran {
            continue;
        }
        let ends_recording = Some(take.buffer_range.last_gop_index) == ended_with;
        match (take.state, is_end_of_a_discard(target, take)) {
            (TakeState::Active, true) if ends_recording => {
                changes.push((take.id, TakeState::Discarded));
            }
            (TakeState::Discarded, false) if !ran => {
                let now = takes(live).find(|t| key(t) == key(take));
                if now.is_some_and(|now| is_end_of_a_discard(live, now)) {
                    changes.push((take.id, TakeState::Active));
                }
            }
            _ => {}
        }
    }
    let all = target.segments.iter_mut().flat_map(|s| &mut s.takes);
    for take in all {
        if let Some((_, state)) = changes.iter().find(|(id, _)| *id == take.id) {
            take.state = *state;
        }
    }
}

fn holds(take: &Take, seq: u64) -> bool {
    let range = &take.buffer_range;
    take.duration_ms > 0 && (range.first_gop_index..=range.last_gop_index).contains(&seq)
}

/// The Take has other groups than before, so whatever was made from the old ones is out of date.
fn changed_hands(old: &mut Take, live: &Take) {
    if old.buffer_range.first_gop_index != live.buffer_range.first_gop_index
        || old.buffer_range.last_gop_index != live.buffer_range.last_gop_index
    {
        old.media_generation = old
            .media_generation
            .max(live.media_generation)
            .map(|n| n + 1);
    }
}

/// Only what grows with the footage comes from `live`. Markers, notes and the state of the Take are
/// what the step is about. The proof of the source travels with the range.
fn keep_longer(old: &mut Take, live: &Take) -> bool {
    if live.duration_ms < old.duration_ms {
        changed_hands(old, live);
        return false;
    }
    if live.duration_ms <= old.duration_ms && live.media_generation <= old.media_generation {
        return false;
    }
    old.buffer_range = live.buffer_range.clone();
    old.duration_ms = live.duration_ms;
    old.media_source_id = live.media_source_id.clone();
    old.media_generation = live.media_generation;
    old.modified_at = live.modified_at.clone();
    old.press_ended_ms = old.press_ended_ms.or(live.press_ended_ms);
    true
}

/// `begins` is the press that this Take began with, if it is another one than in `live`.
fn carry_over(target: &mut Project, live: &Project, place: usize, row: usize, begins: Option<u64>) {
    let from = &live.segments[place];
    let mut take = from.takes[row].clone();
    take.press_started_ms = begins.or(take.press_started_ms);
    if take.state == TakeState::Abandoned {
        take.state = TakeState::Active;
    }
    if takes(target).any(|t| t.id == take.id) {
        take.id = takes(target).map(|t| t.id).max().unwrap_or(0) + 1;
        for marker in &mut take.markers {
            marker.take_id = take.id;
        }
        for note in &mut take.notes {
            if let NoteTarget::Take { reference } = &mut note.target {
                reference.take = take.id;
            }
        }
    }
    if let Some(segment) = target.segments.iter_mut().find(|s| s.id == from.id) {
        // Behind the same neighbour as now. Row numbers differ if the step has an empty row.
        let place_of = |other: &Take| {
            let other = key(other);
            segment.takes.iter().position(|t| key(t) == other)
        };
        let (earlier, later) = (&from.takes[..row], &from.takes[row + 1..]);
        let behind = earlier.iter().rev().find_map(place_of).map(|at| at + 1);
        let row = behind
            .or_else(|| later.iter().find_map(place_of))
            .unwrap_or(segment.takes.len());
        segment.takes.insert(row, take);
    } else {
        // Its Segment is newer than the step as well.
        let mut segment = from.clone();
        segment.takes = vec![take];
        target
            .segments
            .insert(place.min(target.segments.len()), segment);
        for (order, segment) in target.segments.iter_mut().enumerate() {
            segment.order = order as u32 + 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::project_commands::*;
    use crate::recording;
    use crate::types::{Project, ProjectStatus};
    use crate::AppState;
    use std::sync::atomic::Ordering::SeqCst;

    const SOURCE: crate::buffer::SourceId = match crate::buffer::SourceId::from_u128(7) {
        Some(id) => id,
        None => unreachable!(),
    };

    fn app() -> (AppState, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        (AppState::new(dir.path().to_path_buf()), dir)
    }

    fn start(app: &AppState) {
        live_start_segment(&mut app.project.write().unwrap(), false, "now");
        app.assignment_started.store(true, SeqCst);
    }

    fn record(app: &AppState, groups: std::ops::Range<u64>) {
        let mut project = app.project.write().unwrap();
        for seq in groups {
            live_apply_gop(
                &mut project,
                false,
                seq,
                seq * 1000,
                1000,
                None,
                false,
                SOURCE,
                "now",
            )
            .unwrap();
        }
    }

    fn act(app: &AppState, action: impl FnOnce(&std::sync::RwLock<Project>)) {
        let before = app.project.read().unwrap().clone();
        action(&app.project);
        push_undo(app, before);
    }

    fn lengths(project: &Project) -> Vec<u64> {
        project
            .segments
            .iter()
            .flat_map(|s| &s.takes)
            .map(|t| t.duration_ms / 1000)
            .collect()
    }

    fn rename(project: &std::sync::RwLock<Project>) {
        rename_segment_impl(project, 1, "Named").unwrap();
    }

    #[test]
    fn a_rename_during_the_take_costs_no_footage_after_a_normal_stop() {
        let (app, _dir) = app();
        start(&app);
        record(&app, 1..6);
        act(&app, rename);
        record(&app, 6..61);
        recording::stream_stopped(&app, 60_000);

        let undone = undo_impl(&app).unwrap();
        assert_eq!(undone.segments[0].label, None);
        assert_eq!(lengths(&undone), [60]);
        assert_eq!(undone.status, ProjectStatus::Draft);
        let redone = redo_impl(&app).unwrap();
        assert_eq!(redone.segments[0].label.as_deref(), Some("Named"));
        assert_eq!(lengths(&redone), [60]);
    }

    #[test]
    fn takes_recorded_after_the_step_stay_and_empty_rows_do_not_come_back() {
        let (app, _dir) = app();
        start(&app);
        act(&app, |p| {
            create_segment_impl(p).unwrap();
        });
        act(&app, |p| {
            new_take_impl(p, 1).unwrap();
        });
        act(&app, rename);
        record(&app, 1..4);
        act(&app, |p| {
            retry_impl(p, 1).unwrap();
        });
        record(&app, 4..9);
        recording::stream_stopped(&app, 9_000);
        assert_eq!(lengths(&app.project.read().unwrap()), [3, 5]);
        for _ in 0..4 {
            assert_eq!(lengths(&undo_impl(&app).unwrap()), [3, 5]);
        }
        for _ in 0..4 {
            assert_eq!(lengths(&redo_impl(&app).unwrap()), [3, 5]);
        }
    }

    #[test]
    fn a_take_that_never_got_a_group_does_not_come_back() {
        let (app, _dir) = app();
        start(&app);
        act(&app, |p| {
            new_take_impl(p, 1).unwrap();
        });
        act(&app, rename);
        recording::stream_stopped(&app, 1_000);
        let undone = undo_impl(&app).unwrap();
        assert_eq!(undone.segments[0].label, None);
        assert!(lengths(&undone).is_empty());
    }

    #[test]
    fn a_deleted_take_can_be_brought_back_and_deleted_again() {
        let (app, _dir) = app();
        start(&app);
        act(&app, rename);
        record(&app, 1..4);
        recording::stream_stopped(&app, 4_000);
        act(&app, |p| {
            delete_take_impl(p, 1, 1).unwrap();
        });
        assert!(lengths(&app.project.read().unwrap()).is_empty());
        assert_eq!(lengths(&undo_impl(&app).unwrap()), [3]);
        assert!(lengths(&redo_impl(&app).unwrap()).is_empty());
        assert_eq!(lengths(&undo_impl(&app).unwrap()), [3]);
        assert_eq!(lengths(&undo_impl(&app).unwrap()), [3]);
    }

    #[test]
    fn the_place_of_an_ended_recording_does_not_come_back() {
        let (app, _dir) = app();
        start(&app);
        record(&app, 1..3);
        act(&app, |p| {
            create_segment_impl(p).unwrap();
        });
        record(&app, 3..5);
        act(&app, |p| {
            record_into_segment_impl(p, 1).unwrap();
        });
        act(&app, rename);
        record(&app, 5..7);
        recording::stream_stopped(&app, 7_000);
        let undone = undo_impl(&app).unwrap();
        assert_eq!(undone.recording_segment_id, None);
        assert_eq!(undone.recording_insert_after, None);

        // A place that was chosen while nothing was recorded is still part of the step.
        act(&app, |p| {
            set_anchor_impl(p, 1).unwrap();
        });
        act(&app, |p| {
            set_anchor_impl(p, 2).unwrap();
        });
        assert_eq!(undo_impl(&app).unwrap().recording_segment_id, Some(1));
        assert_eq!(undo_impl(&app).unwrap().recording_segment_id, None);
    }

    /// Take 2 is deleted, and the next one gets its number.
    #[test]
    fn a_number_that_is_used_again_does_not_mix_two_takes() {
        let (app, _dir) = app();
        start(&app);
        record(&app, 1..4);
        act(&app, |p| {
            new_take_impl(p, 1).unwrap();
        });
        record(&app, 4..9);
        recording::stream_stopped(&app, 9_000);
        act(&app, |p| {
            delete_take_impl(p, 1, 2).unwrap();
        });
        start(&app);
        record(&app, 20..22);
        assert_eq!(app.project.read().unwrap().recording_take_id, Some(2));

        let undone = undo_impl(&app).unwrap();
        record(&app, 22..27);
        let all = |project: &Project| -> Vec<_> {
            let takes = project.segments[0].takes.iter();
            takes
                .map(|t| (t.id, t.buffer_range.first_gop_index, t.duration_ms / 1000))
                .collect()
        };
        assert_eq!(all(&undone), [(1, 1, 3), (3, 20, 2), (2, 4, 5)]);
        assert_eq!(undone.recording_take_id, Some(3));
        let now = app.project.read().unwrap().clone();
        assert_eq!(all(&now), [(1, 1, 3), (3, 20, 7), (2, 4, 5)]);
    }

    /// Start was pressed again, and its first group is not here yet.
    #[test]
    fn undo_between_a_start_and_its_first_group_does_not_reopen_the_last_take() {
        let (app, _dir) = app();
        start(&app);
        record(&app, 1..4);
        act(&app, rename);
        record(&app, 4..11);
        recording::stream_stopped(&app, 10_000);
        start(&app);
        let undone = undo_impl(&app).unwrap();
        assert_eq!(lengths(&undone), [10]);
        assert_eq!(undone.recording_take_id, None);
        assert_eq!(undone.status, ProjectStatus::Recording);
        record(&app, 20..22);
        assert_eq!(lengths(&app.project.read().unwrap()), [10, 2]);
    }

    fn record_saved(app: &AppState, groups: std::ops::Range<u64>, after_pause: bool) {
        let mut project = app.project.write().unwrap();
        for (i, seq) in groups.enumerate() {
            let resumed = after_pause && i == 0;
            let last_end_ms = {
                let mut saved = app.saved_groups.lock().unwrap();
                let end = saved.end_of_running(&project);
                saved.push(crate::rewind::SavedGroup {
                    seq,
                    source: SOURCE,
                    pts_ms: seq * 1000,
                    length_ms: 1000,
                    after_pause: resumed,
                });
                end
            };
            live_apply_gop(
                &mut project,
                false,
                seq,
                seq * 1000,
                1000,
                last_end_ms,
                resumed,
                SOURCE,
                "now",
            )
            .unwrap();
        }
    }

    fn all_placed_seqs(project: &Project) -> Vec<u64> {
        project
            .segments
            .iter()
            .flat_map(|s| &s.takes)
            .filter(|t| t.duration_ms > 0)
            .flat_map(|t| t.buffer_range.first_gop_index..=t.buffer_range.last_gop_index)
            .collect()
    }

    #[test]
    fn undo_while_streaming_and_paused_keeps_footage_and_resumes_cleanly() {
        let (app, _dir) = app();
        start(&app);
        record_saved(&app, 1..6, false);

        // Retry creates an empty running Take, then Pause halts recording while OBS still streams.
        act(&app, |p| {
            retry_impl(p, 1).unwrap();
        });
        assert_eq!(recording::pause(&app, true), Ok(true));

        // While actively recording this would be refused; while paused it removes only the empty Take.
        let undone = undo_when_idle_impl(&app).unwrap();
        assert_eq!(lengths(&undone), [5]);
        assert_eq!(
            undone.segments[0].takes[0].state,
            crate::types::TakeState::Active
        );
        assert_eq!(undone.recording_take_id, Some(1));
        assert_eq!(all_placed_seqs(&undone), (1..=5).collect::<Vec<_>>());

        // Resume and record more footage: Take 1 continues cleanly without losing or splitting anything.
        assert!(recording::resume(&app, false).unwrap().was_paused);
        record_saved(&app, 6..10, true);
        let now = app.project.read().unwrap().clone();
        assert_eq!(lengths(&now), [9]);
        assert_eq!(all_placed_seqs(&now), (1..=9).collect::<Vec<_>>());
    }

    #[test]
    fn undo_right_after_stopping_a_take_keeps_all_recorded_footage() {
        // Case 1: Discard stops the running Take, then Pause + immediate Undo restores it with its footage.
        let (app, _dir) = app();
        start(&app);
        record_saved(&app, 1..6, false);
        set_take_state(&app, 1, 1, crate::types::TakeState::Discarded).unwrap();
        assert_eq!(app.project.read().unwrap().recording_take_id, None);
        assert_eq!(recording::pause(&app, true), Ok(true));

        let undone = undo_when_idle_impl(&app).unwrap();
        assert_eq!(
            undone.segments[0].takes[0].state,
            crate::types::TakeState::Active
        );
        assert_eq!(lengths(&undone), [5]);
        assert_eq!(undone.recording_take_id, Some(1));

        // Case 2: New Segment stops Take 1, then Pause + Undo drops the empty Segment 2 and keeps Take 1.
        act(&app, |p| {
            create_segment_impl(p).unwrap();
        });
        let undone = undo_when_idle_impl(&app).unwrap();
        assert_eq!(undone.segments.len(), 1);
        assert_eq!(lengths(&undone), [5]);
        assert_eq!(undone.recording_take_id, Some(1));

        // Case 3: Stream stops right after a Take + edit; Undo works immediately and keeps every group.
        assert!(recording::resume(&app, false).unwrap().was_paused);
        act(&app, rename);
        record_saved(&app, 6..9, true);
        recording::stream_stopped(&app, 9_000);
        let undone = undo_when_idle_impl(&app).unwrap();
        assert_eq!(undone.segments[0].label, None);
        assert_eq!(lengths(&undone), [8]);
        assert_eq!(all_placed_seqs(&undone), (1..=8).collect::<Vec<_>>());
    }

    #[test]
    fn redo_after_new_footage_arrives_keeps_every_recorded_group() {
        // Scenario A: Retry -> Pause -> Undo -> Resume (new footage extends Take 1) -> Pause -> Redo.
        let (app, _dir) = app();
        start(&app);
        record_saved(&app, 1..6, false);
        act(&app, |p| {
            retry_impl(p, 1).unwrap();
        });
        assert_eq!(recording::pause(&app, true), Ok(true));
        let undone = undo_when_idle_impl(&app).unwrap();
        assert_eq!(lengths(&undone), [5]);
        assert_eq!(undone.recording_take_id, Some(1));

        // New footage arrives while OBS keeps streaming.
        assert!(recording::resume(&app, false).unwrap().was_paused);
        record_saved(&app, 6..10, true);
        assert_eq!(lengths(&app.project.read().unwrap()), [9]);

        // Pause again and Redo: Take 1 returns to Alternative (5s) and the new 4s live in Take 2.
        assert_eq!(recording::pause(&app, true), Ok(true));
        let redone = redo_when_idle_impl(&app).unwrap();
        assert_eq!(lengths(&redone), [5, 4]);
        assert_eq!(
            redone.segments[0].takes[0].state,
            crate::types::TakeState::Alternative
        );
        assert_eq!(
            redone.segments[0].takes[1].state,
            crate::types::TakeState::Active
        );
        assert_eq!(all_placed_seqs(&redone), (1..=9).collect::<Vec<_>>());

        // Scenario B: Rename -> Pause -> Undo -> Resume with new Segment (Take 3) -> Stop -> Redo.
        act(&app, rename);
        let undone = undo_when_idle_impl(&app).unwrap();
        assert_eq!(undone.segments[0].label, None);
        assert!(recording::resume(&app, true).unwrap().was_paused);
        record_saved(&app, 10..13, false);
        recording::stream_stopped(&app, 13_000);
        let redone = redo_when_idle_impl(&app).unwrap();
        assert_eq!(redone.segments[0].label.as_deref(), Some("Named"));
        assert_eq!(lengths(&redone), [5, 4, 3]);
        assert_eq!(all_placed_seqs(&redone), (1..=12).collect::<Vec<_>>());
    }

    #[test]
    fn undo_and_redo_refuse_while_actively_recording_and_allow_once_paused() {
        let (app, _dir) = app();
        start(&app);
        record_saved(&app, 1..4, false);
        act(&app, rename);

        // Actively recording (not paused): refused without consuming the undo stack.
        let err = undo_when_idle_impl(&app).unwrap_err();
        assert_eq!(err, UNDO_WHILE_RECORDING_REASON);
        assert_eq!(app.undo_stack.lock().unwrap().len(), 1);

        // Pause while OBS still streams: Undo succeeds, then Resume blocks Redo, then Pause allows Redo.
        assert_eq!(recording::pause(&app, true), Ok(true));
        let undone = undo_when_idle_impl(&app).unwrap();
        assert_eq!(undone.segments[0].label, None);
        assert_eq!(lengths(&undone), [3]);

        assert!(recording::resume(&app, false).unwrap().was_paused);
        record_saved(&app, 4..6, true);
        let err = redo_when_idle_impl(&app).unwrap_err();
        assert_eq!(err, UNDO_WHILE_RECORDING_REASON);
        assert_eq!(app.redo_stack.lock().unwrap().len(), 1);

        assert_eq!(recording::pause(&app, true), Ok(true));
        let redone = redo_when_idle_impl(&app).unwrap();
        assert_eq!(redone.segments[0].label.as_deref(), Some("Named"));
        assert_eq!(lengths(&redone), [5]);
        assert_eq!(all_placed_seqs(&redone), (1..=5).collect::<Vec<_>>());
    }

    fn segment_of_seq(project: &Project, seq: u64) -> Option<u64> {
        project.segments.iter().find_map(|s| {
            s.takes
                .iter()
                .any(|t| {
                    t.duration_ms > 0
                        && (t.buffer_range.first_gop_index..=t.buffer_range.last_gop_index)
                            .contains(&seq)
                })
                .then_some(s.id)
        })
    }

    /// Sequence a: Record in Segment 1, New Segment and record in Segment 2, New Segment again,
    /// Pause, Undo, Redo, Resume: new footage must land in Segment 3, not Segment 2.
    #[test]
    fn paused_undo_then_redo_keeps_empty_new_segment_as_recording_place() {
        let (app, _dir) = app();
        start(&app);
        record_saved(&app, 1..4, false);
        act(&app, |p| {
            create_segment_impl(p).unwrap();
        });
        record_saved(&app, 4..7, false);
        act(&app, |p| {
            create_segment_impl(p).unwrap();
        });
        assert_eq!(recording::pause(&app, true), Ok(true));

        let undone = undo_when_idle_impl(&app).unwrap();
        assert_eq!(undone.segments.len(), 2);
        assert_eq!(undone.recording_take_id, Some(2));

        let redone = redo_when_idle_impl(&app).unwrap();
        assert_eq!(redone.segments.len(), 3);
        assert_eq!(redone.recording_take_id, None);
        assert_eq!(redone.recording_segment_id, Some(3));

        assert!(recording::resume(&app, false).unwrap().was_paused);
        record_saved(&app, 7..10, true);
        let now = app.project.read().unwrap().clone();
        assert_eq!(segment_of_seq(&now, 7), Some(3));
        assert_eq!(segment_of_seq(&now, 9), Some(3));
        assert_eq!(now.segments[1].takes.len(), 1);
        assert_eq!(now.segments[2].takes.len(), 1);
        assert_eq!(all_placed_seqs(&now), (1..=9).collect::<Vec<_>>());
    }

    /// Sequence b: Pause, New Segment, "Record here" on Segment 1, Undo, Resume:
    /// "Record here" was undone, so new footage must land in Segment 2, not Segment 1.
    #[test]
    fn paused_undo_of_record_here_returns_recording_place_to_new_segment() {
        let (app, _dir) = app();
        start(&app);
        record_saved(&app, 1..4, false);
        assert_eq!(recording::pause(&app, true), Ok(true));

        act(&app, |p| {
            create_segment_impl(p).unwrap();
        });
        act(&app, |p| {
            record_into_segment_impl(p, 1).unwrap();
        });
        let undone = undo_when_idle_impl(&app).unwrap();
        assert_eq!(undone.segments.len(), 2);
        assert_eq!(undone.recording_take_id, None);
        assert_eq!(undone.recording_segment_id, Some(2));

        assert!(recording::resume(&app, false).unwrap().was_paused);
        record_saved(&app, 4..7, true);
        let now = app.project.read().unwrap().clone();
        assert_eq!(segment_of_seq(&now, 4), Some(2));
        assert_eq!(segment_of_seq(&now, 6), Some(2));
        assert_eq!(now.segments[0].takes.len(), 1);
        assert_eq!(now.segments[1].takes.len(), 1);
        assert_eq!(all_placed_seqs(&now), (1..=6).collect::<Vec<_>>());
    }

    /// Sequence c: "Record here" on Segment 1 of 2, Discard, Pause, New Segment, Undo, Resume:
    /// new footage must land in Segment 1, not fall back to Segment 2.
    #[test]
    fn paused_undo_of_new_segment_after_discard_returns_to_anchored_segment() {
        let (app, _dir) = app();
        start(&app);
        record_saved(&app, 1..3, false);
        act(&app, |p| {
            create_segment_impl(p).unwrap();
        });
        record_saved(&app, 3..5, false);

        act(&app, |p| {
            record_into_segment_impl(p, 1).unwrap();
        });
        record_saved(&app, 5..7, false);
        let seg1_take = app.project.read().unwrap().recording_take_id.unwrap();
        set_take_state(&app, 1, seg1_take, crate::types::TakeState::Discarded).unwrap();
        assert_eq!(app.project.read().unwrap().recording_take_id, None);
        assert_eq!(app.project.read().unwrap().recording_segment_id, Some(1));

        assert_eq!(recording::pause(&app, true), Ok(true));
        act(&app, |p| {
            create_segment_impl(p).unwrap();
        });
        let undone = undo_when_idle_impl(&app).unwrap();
        assert_eq!(undone.segments.len(), 2);
        assert_eq!(undone.recording_take_id, None);
        assert_eq!(undone.recording_segment_id, Some(1));

        assert!(recording::resume(&app, false).unwrap().was_paused);
        record_saved(&app, 7..9, true);
        let now = app.project.read().unwrap().clone();
        assert_eq!(segment_of_seq(&now, 7), Some(1));
        assert_eq!(segment_of_seq(&now, 8), Some(1));
        assert_eq!(now.segments[1].takes.len(), 1);
        let mut placed = all_placed_seqs(&now);
        placed.sort();
        assert_eq!(placed, (1..=8).collect::<Vec<_>>());
    }

    /// Undo and Redo while paused with "Pause creates a Segment" on and no new footage between them.
    #[test]
    fn paused_undo_and_redo_with_pause_creates_segment_and_no_new_footage() {
        let (app, _dir) = app();
        app.settings.write().unwrap().pause_creates_segment = true;
        start(&app);
        record_saved(&app, 1..4, false);

        act(&app, rename);
        assert_eq!(recording::pause(&app, true), Ok(true));
        // Resume with pause_creates_segment = true opens Segment 2, then Pause before any group arrives.
        let resumed = recording::resume(&app, true).unwrap();
        assert!(resumed.was_paused);
        assert_eq!(app.project.read().unwrap().segments.len(), 2);
        assert_eq!(app.project.read().unwrap().recording_segment_id, Some(2));
        assert_eq!(recording::pause(&app, true), Ok(true));

        let undone = undo_when_idle_impl(&app).unwrap();
        assert_eq!(undone.segments[0].label, None);
        assert_eq!(undone.segments.len(), 1);
        assert_eq!(undone.recording_take_id, Some(1));

        let redone = redo_when_idle_impl(&app).unwrap();
        assert_eq!(redone.segments[0].label.as_deref(), Some("Named"));
        assert_eq!(redone.segments.len(), 2);
        assert_eq!(redone.recording_take_id, None);
        assert_eq!(redone.recording_segment_id, Some(2));

        // Resume with pause_creates_segment = true opens Segment 3 and records there cleanly.
        assert!(recording::resume(&app, true).unwrap().was_paused);
        record_saved(&app, 4..7, false);
        let now = app.project.read().unwrap().clone();
        assert_eq!(segment_of_seq(&now, 4), Some(3));
        assert_eq!(segment_of_seq(&now, 6), Some(3));
        assert_eq!(all_placed_seqs(&now), (1..=6).collect::<Vec<_>>());
    }
}
