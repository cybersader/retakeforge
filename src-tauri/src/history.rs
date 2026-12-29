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
    /// Every Take that had existed when this project was the current one, also the deleted ones.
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
        let mut known: HashSet<String> = takes(&project).map(key).collect();
        if let Some(step) = earlier {
            known.extend(step.known.iter().cloned());
            known.extend(takes(&step.project).map(key));
        }
        Self { project, known }
    }

    /// The project of this step, with everything that was recorded up to `live`.
    pub fn restore(
        &self,
        live: &Project,
        recording: bool,
        groups: &SavedGroups,
    ) -> Result<Project, String> {
        let mut target = self.project.clone();
        // A later press can have moved the end of the part that is left out, without a step of its own.
        let parts = |project: &Project| project.rewound.as_ref().map(|r| (r.rest, r.going_on));
        if parts(live) == parts(&target) {
            target.rewound = live.rewound.clone();
        }
        // A number can belong to another Take by now, so the running Take is found by its key.
        let running = live
            .recording_take_id
            .filter(|_| recording)
            .and_then(|id| takes(live).find(|t| t.id == id));
        if let Some(running) = running {
            // Without the Take that Rewind has just begun, the one before the press goes on.
            let from_rewind = live
                .rewound
                .as_ref()
                .is_some_and(|last| last.going_on == running.id);
            if running.duration_ms == 0 && number_of(&target, running).is_none() && !from_rewind {
                return Err("Can't undo/redo while recording: it would remove the take \
                            currently in progress. Stop recording first."
                    .into());
            }
        }
        let mut recorded_since = matches!(self.project.status, ProjectStatus::Recording);
        // Groups that change hands are put back in the order they were recorded, and those of the
        // running Take with them. Its later ones must not come first.
        let step_ran = self.project.recording_take_id;
        let changes_hands = takes(live).any(|take| {
            let known = takes(&self.project).find(|t| key(t) == key(take));
            take.duration_ms > 0
                && (self.left_out(take) || self.belongs_elsewhere(take, known, groups))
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
        // The rest was deleted before its open group arrived. The group comes back together with it.
        if let Some(last) = &target.rewound {
            let late = last.open.and_then(|open| groups.get(open));
            unplaced.extend(late.map(|group| group.seq).filter(|seq| {
                late.is_some_and(|group| last.claims(group.seq, group.pts_ms))
                    && takes(&target).any(|t| t.id == last.rest)
                    && !takes(live).chain(takes(&target)).any(|t| holds(t, *seq))
            }));
        }
        for seq in unplaced {
            recorded_since = true;
            let placed = groups.get(seq).is_some_and(|group| {
                live_apply_gop(
                    &mut target,
                    false,
                    seq,
                    group.pts_ms,
                    group.length_ms,
                    group.after_pause,
                    group.source,
                    &live.modified_at,
                )
                .is_ok()
            });
            if !placed {
                tracing::error!(target: "retakeforge::project", seq, "A saved group found no Take");
            }
        }
        for (place, row) in newer {
            carry_over(&mut target, live, place, row);
        }
        // Where recording goes is a fact of now, never of the step. A Take that was carried over can
        // have a new number.
        let moved = |id: u64| {
            let take = takes(live).find(|t| t.id == id)?;
            number_of(&target, take)
        };
        // The running Take can only go on if it still ends with the newest group.
        let goes_on = running.and_then(|running| {
            let id = number_of(&target, running)?;
            let end = |take: &Take| take.buffer_range.last_gop_index;
            takes(&target)
                .find(|t| t.id == id && (running.duration_ms == 0 || end(t) == end(running)))
                .map(|t| t.id)
        });
        // New Segment is undone before its first group: the Take before it goes on, if it is the newest.
        let place_is_gone = recording
            && running.is_none()
            && live
                .recording_segment_id
                .is_some_and(|id| target.segments.iter().all(|s| s.id != id));
        let newest = takes(&target)
            .filter(|t| t.duration_ms > 0)
            .map(|t| t.buffer_range.last_gop_index)
            .max();
        let step_can_go_on = takes(&target).any(|t| {
            Some(t.id) == target.recording_take_id
                && (t.duration_ms == 0 || Some(t.buffer_range.last_gop_index) == newest)
        });
        let as_in_step =
            (running.is_some() && goes_on.is_none()) || (place_is_gone && step_can_go_on);
        let after = live.recording_insert_after.and_then(moved);
        if !as_in_step {
            target.recording_take_id = goes_on;
        }
        target.pending_press_started_ms = live.pending_press_started_ms.filter(|_| recording);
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
        end_of_discards(&mut target, live);
        Ok(target)
    }

    /// A new Take that is abandoned holds what Rewind left out, and this step comes before that.
    fn left_out(&self, take: &Take) -> bool {
        take.state == TakeState::Abandoned && !self.known.contains(&key(take))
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
fn end_of_discards(target: &mut Project, live: &Project) {
    let mut changes = Vec::new();
    for take in takes(target).filter(|t| Some(t.id) != target.recording_take_id) {
        let Some(now) = takes(live).find(|t| key(t) == key(take)) else {
            continue;
        };
        if now.state != TakeState::Discarded || !is_end_of_a_discard(live, now) {
            continue;
        }
        match (take.state, is_end_of_a_discard(target, take)) {
            (TakeState::Active, true) => changes.push((take.id, TakeState::Discarded)),
            (TakeState::Discarded, false) => changes.push((take.id, TakeState::Active)),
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

fn carry_over(target: &mut Project, live: &Project, place: usize, row: usize) {
    let from = &live.segments[place];
    let mut take = from.takes[row].clone();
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
}
