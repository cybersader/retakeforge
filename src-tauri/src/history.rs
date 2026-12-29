//! Undo and Redo put an earlier project back, but never at the price of footage.
//!
//! A step is a whole project from the moment before an action. Groups that were saved after that
//! moment are not part of the action, so they stay: a Take that grew keeps its length, and a Take that
//! did not exist yet is carried over. A Take that is missing because the person deleted it was known at
//! that moment, and may go again.

use crate::types::{Project, ProjectStatus, Take};
use std::collections::HashSet;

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
    pub fn restore(&self, live: &Project, recording: bool) -> Result<Project, String> {
        let mut target = self.project.clone();
        // A number can belong to another Take by now, so the running Take is found by its key.
        if let Some(running) = live.recording_take_id.filter(|_| recording) {
            let running = takes(live).find(|t| t.id == running);
            if running.is_some_and(|t| t.duration_ms == 0 && number_of(&target, t).is_none()) {
                return Err("Can't undo/redo while recording: it would remove the take \
                            currently in progress. Stop recording first."
                    .into());
            }
        }
        let mut recorded_since = matches!(self.project.status, ProjectStatus::Recording);
        for (place, segment) in live.segments.iter().enumerate() {
            for (row, take) in segment.takes.iter().enumerate() {
                if take.duration_ms == 0 {
                    continue;
                }
                let key = key(take);
                if let Some(old) = target
                    .segments
                    .iter_mut()
                    .flat_map(|s| &mut s.takes)
                    .find(|t| self::key(t) == key)
                {
                    recorded_since |= keep_longer(old, take);
                } else if !self.known.contains(&key) {
                    recorded_since = true;
                    carry_over(&mut target, live, place, row);
                }
            }
        }
        // Where recording goes is a fact of now, never of the step. A Take that was carried over can
        // have a new number.
        let moved = |id: u64| {
            let take = takes(live).find(|t| t.id == id)?;
            number_of(&target, take)
        };
        let running = live.recording_take_id.filter(|_| recording).and_then(moved);
        let after = live.recording_insert_after.and_then(moved);
        target.recording_take_id = running;
        target.pending_press_started_ms = live.pending_press_started_ms.filter(|_| recording);
        // The place for the next Take belonged to a recording that is over. Without one since, it is a
        // choice of the person, and part of the step.
        if recording || recorded_since {
            target.recording_segment_id = live
                .recording_segment_id
                .filter(|id| target.segments.iter().any(|s| s.id == *id));
            target.recording_insert_after = after;
        }
        if recording {
            target.status = live.status.clone();
        } else if matches!(target.status, ProjectStatus::Recording) {
            target.status = ProjectStatus::Draft;
        }
        // A Take that was still waiting for its first group never got one.
        let current = target.recording_take_id;
        for segment in &mut target.segments {
            segment
                .takes
                .retain(|t| t.duration_ms > 0 || Some(t.id) == current);
        }
        Ok(target)
    }
}

/// Only what grows with the footage comes from `live`. Markers, notes and the state of the Take are
/// what the step is about. The proof of the source travels with the range.
fn keep_longer(old: &mut Take, live: &Take) -> bool {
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
    if takes(target).any(|t| t.id == take.id) {
        take.id = takes(target).map(|t| t.id).max().unwrap_or(0) + 1;
        for marker in &mut take.markers {
            marker.take_id = take.id;
        }
    }
    if let Some(segment) = target.segments.iter_mut().find(|s| s.id == from.id) {
        let row = row.min(segment.takes.len());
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
