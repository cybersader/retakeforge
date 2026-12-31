use super::*;
use crate::buffer::GopBuffer as _;
use crate::project_commands::*;
use crate::recording::{self, IncomingGop};
use crate::types::{ProjectStatus, TakeState::*};
use crate::video::{Gop, MediaFrame};
use std::time::Duration;

#[path = "rewind_model.rs"]
mod model;

/// A recording with real files. A picture carries the number of its group.
struct Desk {
    app: AppState,
    dir: tempfile::TempDir,
    /// The clock of the stream, and where the open group began.
    now_ms: u64,
    open_ms: u64,
    group_ms: u64,
    /// How long the clock of the stream has stood still.
    stood_ms: u64,
    /// The lengths of the groups in turn, if they are not all the same.
    lengths: Vec<u64>,
}

impl Desk {
    fn new(back_s: f32, group_ms: u64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut app = AppState::new(dir.path().to_path_buf());
        app.free_space = |_| Some(1 << 40);
        app.buffer.set_avc_sequence_header(vec![1, 2, 3]);
        app.buffer.set_aac_sequence_header(vec![4, 5]);
        app.settings.write().unwrap().default_rewind_seconds = back_s;
        let desk = Self {
            app,
            dir,
            now_ms: 0,
            open_ms: 0,
            group_ms,
            stood_ms: 0,
            lengths: Vec::new(),
        };
        desk.start();
        desk
    }

    fn start(&self) {
        recording::prepare(&self.app).unwrap();
        recording::arm(&self.app, false).unwrap();
    }

    fn close_group(&mut self, end_ms: u64) {
        self.end_group(end_ms);
        if !self.lengths.is_empty() {
            let turn = self.app.buffer.next_seq() as usize % self.lengths.len();
            self.group_ms = self.lengths[turn];
        }
    }

    fn end_group(&mut self, end_ms: u64) {
        if end_ms == self.open_ms || self.app.is_paused.load(SeqCst) {
            self.open_ms = end_ms;
            return;
        }
        let mark = self.app.buffer.next_seq() as u8;
        let frame = |data: Vec<u8>, is_video| MediaFrame {
            data,
            timestamp_ms: self.open_ms as u32,
            is_video,
        };
        let mut gop = Gop::new(
            Duration::from_millis(self.open_ms),
            Duration::from_millis(self.open_ms),
            Duration::from_millis(end_ms - self.open_ms),
        );
        gop.frames = vec![frame(vec![mark; 900], true), frame(vec![mark; 90], false)];
        let pushed = self.app.buffer.push_next(gop.clone());
        recording::commit(
            &self.app,
            IncomingGop {
                seq: pushed.seq,
                epoch_id: pushed.epoch_id,
                source_id: pushed.source_id,
                pts_ms: self.open_ms,
                from_queue: false,
                after_pause_epoch: None,
                gop: &gop,
            },
        );
        self.open_ms = end_ms;
    }

    /// The person goes on for so long.
    fn say(&mut self, ms: u64) {
        let until = self.now_ms + ms;
        while self.open_ms + self.group_ms <= until {
            self.close_group(self.open_ms + self.group_ms);
        }
        self.now_ms = until;
        self.app.stats.last_timestamp_ms.store(until, SeqCst);
    }

    fn rewind(&self) -> Project {
        press(&self.app, self.now_ms + self.stood_ms, 0).unwrap()
    }

    fn pause(&self) {
        assert_eq!(recording::pause(&self.app, true), Ok(true));
    }

    /// The first group after a pause begins with the next keyframe.
    fn resume(&mut self) {
        recording::resume(&self.app, false).unwrap();
        self.open_ms = self.now_ms;
    }

    /// OBS ends, and the open group becomes a group too.
    fn stop(&mut self) -> Project {
        self.close_group(self.now_ms);
        recording::stream_stopped(&self.app, self.now_ms).unwrap()
    }

    fn undo(&self) -> Project {
        undo_impl(&self.app).unwrap()
    }

    fn redo(&self) -> Project {
        redo_impl(&self.app).unwrap()
    }

    fn project(&self) -> Project {
        self.app.project.read().unwrap().clone()
    }

    fn mark(&self, take: u64, at_ms: u64, label: &str) {
        let before = self.project();
        let chapter = Some(crate::types::MarkerBehavior::PromoteToChapter);
        let done = add_marker_impl(&self.app.project, 1, take, at_ms, label.into(), chapter);
        push_undo(&self.app, before);
        autosaved(&self.app, done).unwrap();
    }
}

type Row = (TakeState, u64, u64);

/// State, first and last group of every Take that holds something. Checks what always has to be true.
fn rows(project: &Project) -> Vec<Row> {
    let takes = || project.segments.iter().flat_map(|s| &s.takes);
    let mut seen = std::collections::HashSet::new();
    let mut ids = std::collections::HashSet::new();
    for take in takes() {
        assert!(ids.insert(take.id), "number {} twice", take.id);
        assert!(take.markers.iter().all(|mark| mark.take_id == take.id));
        if take.duration_ms > 0 {
            let range = &take.buffer_range;
            for seq in range.first_gop_index..=range.last_gop_index {
                assert!(seen.insert(seq), "group {seq} belongs to two Takes");
            }
        }
    }
    takes()
        .filter(|take| take.duration_ms > 0)
        .map(|t| {
            let range = &t.buffer_range;
            (t.state, range.first_gop_index, range.last_gop_index)
        })
        .collect()
}

/// The project after it was closed, or the app was gone, and opened again.
fn opened_again(project: &Project) -> Project {
    let saved = serde_json::to_string(project).unwrap();
    let mut project = serde_json::from_str(&saved).unwrap();
    normalize_restored_project(&mut project);
    project
}

/// The groups in the video, in order.
fn video(project: &Project) -> Vec<u64> {
    rows(project)
        .into_iter()
        .filter(|(state, ..)| state.ships())
        .flat_map(|(_, first, last)| first..=last)
        .collect()
}

fn span(parts: &[std::ops::RangeInclusive<u64>]) -> Vec<u64> {
    parts.iter().cloned().flatten().collect()
}

#[test]
fn the_last_seconds_are_left_out_and_recording_goes_on() {
    let mut d = Desk::new(5.0, 1000);
    d.say(19_400);
    let pressed = d.rewind();
    // 19.4 s are over, so the cut is at 14 s: at least 5 s, and less than one group more.
    assert_eq!(rows(&pressed), [(Active, 0, 13), (Abandoned, 14, 18)]);
    assert_eq!(pressed.status, ProjectStatus::Recording);
    let running = pressed.recording_take_id.unwrap();
    assert_eq!(pressed.segments[0].takes[2].id, running);
    d.say(6_600);
    let project = d.stop();
    assert_eq!(
        rows(&project),
        [(Active, 0, 13), (Abandoned, 14, 19), (Active, 20, 25)]
    );
    assert_eq!(video(&project), span(&[0..=13, 20..=25]));

    // Totals and chapters come from the same Takes, and every group is still on the disk.
    let edl = crate::edl::derive_edl(&project);
    let lengths: Vec<_> = edl.entries.iter().map(|e| e.out_ms - e.in_ms).collect();
    assert_eq!(lengths, [14_000, 6_000]);
    let path = d
        .app
        .spool
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .path()
        .to_path_buf();
    let mut file = crate::spool::GopSpool::open(&path).unwrap();
    assert_eq!(file.read_range(0, 100).unwrap().len(), 26);
}

#[test]
fn the_cut_is_never_later_than_asked_and_at_most_one_group_earlier() {
    for group_ms in [500, 1000, 2000, 5000] {
        for back_s in [5, 10, 15] {
            for said_ms in (20_000..26_000).step_by(700) {
                let mut d = Desk::new(back_s as f32, group_ms);
                d.say(said_ms);
                let kept = d.rewind().segments[0].takes[0].duration_ms;
                let back = said_ms - kept;
                let asked = back_s * 1000;
                assert!(
                    back >= asked && back < asked + group_ms,
                    "{group_ms} {back_s} {said_ms}: {back}"
                );
            }
        }
    }
}

/// The whole step back lies in the group that is not complete.
#[test]
fn long_groups_leave_out_only_the_open_one_if_that_is_enough() {
    let mut d = Desk::new(5.0, 8_000);
    d.say(22_000);
    let pressed = d.rewind();
    assert_eq!(rows(&pressed), [(Active, 0, 1)]);
    d.say(12_000);
    assert_eq!(
        rows(&d.project()),
        [(Active, 0, 1), (Abandoned, 2, 2), (Active, 3, 3)]
    );
    // Undo puts the late group back as well.
    assert_eq!(video(&d.undo()), span(&[0..=3]));
    assert_eq!(video(&d.redo()), [0, 1, 3]);
}

#[test]
fn a_shorter_take_begins_again() {
    let mut d = Desk::new(5.0, 1000);
    d.say(3_500);
    let pressed = d.rewind();
    assert_eq!(rows(&pressed), [(Abandoned, 0, 2)]);
    d.say(4_000);
    assert_eq!(video(&d.project()), span(&[4..=6]));
    // The same for a part that Rewind began: the good part before it stays.
    let mut d = Desk::new(5.0, 1000);
    d.say(19_400);
    d.rewind();
    d.say(4_000);
    d.rewind();
    d.say(6_600);
    assert_eq!(
        rows(&d.project()),
        [
            (Active, 0, 13),
            (Abandoned, 14, 19),
            (Abandoned, 20, 23),
            (Active, 24, 29)
        ]
    );
}

#[test]
fn an_older_take_is_never_touched() {
    let mut d = Desk::new(5.0, 1000);
    d.say(8_000);
    new_take_impl(&d.app.project, 1).unwrap();
    d.say(3_300);
    for _ in 0..4 {
        d.rewind();
        d.say(300);
    }
    d.say(3_000);
    let project = d.project();
    assert_eq!(rows(&project)[0], (Active, 0, 7));
    assert_eq!(rows(&project)[1].0, Abandoned);
    assert_eq!(
        video(&project).len() as u64,
        8 + project.segments[0].takes.last().unwrap().duration_ms / 1000
    );

    // And the first seconds of a new Segment do not reach into the one before.
    create_segment_impl(&d.app.project).unwrap();
    let before = rows(&d.project());
    d.rewind();
    d.say(4_000);
    let after = rows(&d.project());
    assert_eq!(after[..before.len()], before);
    assert_eq!(after[before.len()].0, Abandoned);
    assert_eq!(after[before.len() + 1].0, Active);
}

#[test]
fn presses_in_a_row_go_further_back_each_time() {
    for wait_ms in [0, 300, 1_300] {
        let mut d = Desk::new(5.0, 1000);
        d.say(19_400);
        d.rewind();
        let mut kept = vec![d.project().segments[0].takes[0].duration_ms];
        for _ in 0..2 {
            d.say(wait_ms);
            d.rewind();
            kept.push(d.project().segments[0].takes[0].duration_ms);
        }
        assert_eq!(kept, [14_000, 9_000, 4_000], "{wait_ms}");
        d.say(wait_ms);
        // Only four seconds are left, so the Take begins again. Then there is nothing more.
        d.rewind();
        d.rewind();
        d.say(6_000);
        let project = d.project();
        assert!(rows(&project)[..]
            .iter()
            .rev()
            .skip(1)
            .all(|r| r.0 == Abandoned));
        // Undo takes back one press after the other. The last one changed nothing.
        let lengths: Vec<_> = (0..4)
            .map(|_| d.undo().segments[0].takes[0].duration_ms)
            .collect();
        assert_eq!(lengths[1..3], [9_000, 14_000], "{wait_ms}");
        assert!(lengths[3] >= 19_000);
        let undone = d.project();
        assert_eq!(
            video(&undone).len(),
            rows(&undone).iter().map(|r| r.2 - r.1 + 1).sum::<u64>() as usize
        );
        for _ in 0..4 {
            d.redo();
        }
        assert_eq!(rows(&d.project()), rows(&project), "{wait_ms}");
    }
}

#[test]
fn a_late_second_press_keeps_the_good_part() {
    // Five seconds between keyframes: nothing of the new part is saved yet.
    let mut d = Desk::new(5.0, 5_000);
    d.say(24_000);
    d.rewind();
    assert_eq!(d.project().segments[0].takes[0].duration_ms, 15_000);
    d.say(4_000);
    d.rewind();
    assert_eq!(d.project().segments[0].takes[0].duration_ms, 15_000);
    d.say(9_000);
    assert_eq!(video(&d.project()), [0, 1, 2, 6]);
}

#[test]
fn a_pause_is_a_border() {
    let mut d = Desk::new(5.0, 1000);
    d.say(10_000);
    d.pause();
    d.say(4_000);
    d.resume();
    d.say(2_300);
    let pressed = d.rewind();
    assert_eq!(rows(&pressed), [(Active, 0, 9), (Abandoned, 10, 11)]);
    // Also not with more presses.
    d.rewind();
    d.rewind();
    d.say(3_000);
    assert_eq!(rows(&d.project())[0], (Active, 0, 9));
    // Farther than the seconds, the pause does not matter.
    let mut d = Desk::new(5.0, 1000);
    d.say(10_000);
    d.pause();
    d.resume();
    d.say(8_300);
    assert_eq!(rows(&d.rewind())[0], (Active, 0, 12));
}

#[test]
fn right_after_resume_only_what_was_said_since_is_left_out() {
    let mut d = Desk::new(5.0, 1000);
    d.say(10_000);
    d.pause();
    d.say(500);
    d.resume();
    d.say(600);
    d.rewind();
    d.rewind();
    d.say(4_000);
    let project = d.project();
    assert_eq!(rows(&project)[..2], [(Active, 0, 9), (Abandoned, 10, 10)]);
    assert_eq!(video(&project)[10], 11);
}

#[test]
fn while_paused_the_seconds_before_the_pause_are_left_out() {
    let mut d = Desk::new(5.0, 1000);
    d.say(19_400);
    d.pause();
    d.say(3_000);
    assert_eq!(rows(&d.rewind()), [(Active, 0, 13), (Abandoned, 14, 18)]);
    assert!(d.app.is_paused.load(SeqCst));
    // Nothing is recorded meanwhile, so a slow second press is still in a row.
    d.say(9_000);
    assert_eq!(rows(&d.rewind()), [(Active, 0, 8), (Abandoned, 9, 18)]);
    d.resume();
    d.say(3_000);
    // The group that Pause dropped has given its number to the first one after it.
    assert_eq!(video(&d.project()), span(&[0..=8, 19..=21]));
    assert_eq!(video(&d.undo()), span(&[0..=13, 19..=21]));
    assert_eq!(video(&d.undo()), span(&[0..=21]));
}

#[test]
fn pause_right_after_rewind_does_not_swallow_the_new_part() {
    let mut d = Desk::new(5.0, 1000);
    d.say(19_400);
    d.rewind();
    d.pause();
    d.say(2_000);
    d.resume();
    d.say(3_000);
    assert_eq!(video(&d.project()), span(&[0..=13, 19..=21]));
}

#[test]
fn right_after_start_the_first_words_are_left_out() {
    let mut d = Desk::new(5.0, 1000);
    d.say(400);
    let pressed = d.rewind();
    assert!(rows(&pressed).is_empty());
    d.say(3_000);
    assert_eq!(rows(&d.project()), [(Abandoned, 0, 0), (Active, 1, 2)]);
    assert_eq!(video(&d.undo()), [0, 1, 2]);
    assert_eq!(video(&d.redo()), [1, 2]);
    // Paused before anything arrived: there is nothing to leave out.
    let d = Desk::new(5.0, 1000);
    d.pause();
    assert!(d.rewind().segments[0].takes.is_empty());
    assert!(d.app.undo_stack.lock().unwrap().is_empty());
}

#[test]
fn during_a_stall_the_cut_counts_what_has_arrived() {
    let mut d = Desk::new(5.0, 1000);
    d.say(12_400);
    // Nothing arrives, so the clock of the stream stands.
    assert_eq!(rows(&d.rewind())[0], (Active, 0, 6));
    // The open group ends late, and the pictures after the stall come six seconds later.
    d.close_group(12_700);
    d.open_ms = 18_700;
    d.now_ms = 18_700;
    d.say(3_000);
    assert_eq!(
        rows(&d.project()),
        [(Active, 0, 6), (Abandoned, 7, 12), (Active, 13, 15)]
    );
}

/// The clock of the stream stands, but the person waits before they press again.
#[test]
fn a_late_press_during_a_stall_is_not_in_a_row() {
    let mut d = Desk::new(5.0, 1000);
    d.say(19_400);
    d.rewind();
    d.stood_ms = 3_000;
    assert_eq!(rows(&d.rewind())[0], (Active, 0, 13));
    d.stood_ms = 4_000;
    assert_eq!(rows(&d.rewind())[0], (Active, 0, 8));
}

/// The page was busy and hands over three presses at once. Their own times count.
#[test]
fn presses_that_arrive_together_count_from_their_own_time() {
    let mut d = Desk::new(5.0, 1000);
    d.say(29_400);
    for (age_ms, last) in [(8_000, 15), (4_000, 15), (3_000, 10)] {
        let done = press(&d.app, d.now_ms, age_ms).unwrap();
        assert_eq!(rows(&done)[0], (Active, 0, last), "{age_ms}");
    }
}

#[test]
fn after_a_stop_rewind_changes_nothing() {
    let mut d = Desk::new(5.0, 1000);
    d.say(9_000);
    let stopped = d.stop();
    let steps = d.app.undo_stack.lock().unwrap().len();
    assert_eq!(rows(&d.rewind()), rows(&stopped));
    assert_eq!(d.project().status, ProjectStatus::Draft);
    assert_eq!(d.app.undo_stack.lock().unwrap().len(), steps);
}

#[test]
fn marks_stay_on_their_picture() {
    let mut d = Desk::new(5.0, 1000);
    d.say(19_400);
    for (at, label) in [
        (2_000, "early"),
        (13_999, "last"),
        (14_000, "join"),
        (16_500, "late"),
    ] {
        d.mark(1, at, label);
    }
    let marks = |project: &Project| -> Vec<(u64, u64, String)> {
        let takes = project.segments.iter().flat_map(|s| &s.takes);
        takes
            .flat_map(|t| &t.markers)
            .map(|m| (m.take_id, m.position_ms, m.label.clone()))
            .collect()
    };
    let before = marks(&d.project());
    let pressed = d.rewind();
    let rest = pressed.segments[0].takes[1].id;
    let expected = [
        (1, 2_000, "early"),
        (1, 13_999, "last"),
        (rest, 0, "join"),
        (rest, 2_500, "late"),
    ];
    assert_eq!(
        marks(&pressed),
        expected.map(|(take, at, label)| (take, at, label.to_string()))
    );
    let chapters = crate::edl::derive_edl(&pressed).chapters;
    let labels: Vec<_> = chapters.iter().skip(1).map(|c| c.label.as_str()).collect();
    assert_eq!(labels, ["early", "last"]);
    // A second press moves the front of the part, and with it every mark in it.
    let again = marks(&d.rewind());
    assert_eq!(again[1], (rest, 4_999, "last".to_string()));
    assert_eq!(again[3], (rest, 7_500, "late".to_string()));
    d.undo();
    assert_eq!(marks(&d.undo()), before);
    // A press right after a mark leaves this mark out as well.
    d.mark(1, 19_000, "now");
    assert!(marks(&d.rewind()).iter().all(|m| m.2 != "now" || m.0 != 1));
}

#[test]
fn undo_at_once_goes_on_with_the_same_take() {
    for (more_ms, last) in [(0, 18), (700, 19)] {
        let mut d = Desk::new(5.0, 1000);
        d.say(19_400);
        d.rewind();
        d.say(more_ms);
        let undone = d.undo();
        assert_eq!(rows(&undone), [(Active, 0, last)]);
        assert_eq!(undone.recording_take_id, Some(1));
        d.say(4_000);
        assert_eq!(rows(&d.project()), [(Active, 0, last + 4)]);
        // Redo leaves the same seconds out, and keeps what was said since.
        let redone = d.redo();
        assert_eq!(
            rows(&redone),
            [(Active, 0, 13), (Abandoned, 14, 19), (Active, 20, last + 4)]
        );
        d.say(2_000);
        assert_eq!(rows(&d.project())[2], (Active, 20, last + 6));
        d.undo();
        d.say(1_000);
        let project = d.stop();
        assert_eq!(
            video(&project).len() as u64,
            rows(&project).last().unwrap().2 + 1
        );
    }
}

#[test]
fn undo_later_brings_the_seconds_back_beside_the_new_part() {
    for stopped in [false, true] {
        let mut d = Desk::new(5.0, 1000);
        d.say(19_400);
        d.rewind();
        d.say(6_600);
        let before = rows(&if stopped { d.stop() } else { d.project() });
        for _ in 0..3 {
            let undone = d.undo();
            assert_eq!(rows(&undone), [(Active, 0, 19), (Active, 20, 25)]);
            assert_eq!(undone.recording_take_id.is_some(), !stopped);
            assert_eq!(rows(&d.redo()), before);
        }
        if !stopped {
            d.undo();
            d.say(2_000);
            assert_eq!(rows(&d.project())[1], (Active, 20, 27));
            assert_eq!(rows(&d.redo())[2], (Active, 20, 27));
        }
    }
}

#[test]
fn steps_before_and_after_rewind_do_not_disturb_it() {
    let mut d = Desk::new(5.0, 1000);
    let rename = |d: &Desk, name: &str| {
        let before = d.project();
        rename_segment_impl(&d.app.project, 1, name).unwrap();
        push_undo(&d.app, before);
    };
    d.say(19_400);
    rename(&d, "One");
    d.rewind();
    rename(&d, "Two");
    // The open group has not arrived when the later step is undone.
    d.undo();
    d.say(6_600);
    let project = d.project();
    assert_eq!(video(&project), span(&[0..=13, 20..=25]));
    d.undo();
    let first = d.undo();
    assert_eq!(first.segments[0].label, None);
    assert_eq!(video(&first), span(&[0..=25]));
    d.redo();
    assert_eq!(rows(&d.redo()), rows(&project));
}

/// A proof for a transcript names the groups of the Take. Another range is never the same proof.
#[test]
fn every_new_range_has_a_new_number() {
    let mut d = Desk::new(5.0, 1000);
    d.say(19_400);
    let mut seen = std::collections::HashMap::new();
    let mut check = |project: Project| {
        let take = &project.segments[0].takes[0];
        let range = (
            take.buffer_range.first_gop_index,
            take.buffer_range.last_gop_index,
        );
        let before = *seen.entry(take.media_generation).or_insert(range);
        assert_eq!(before, range, "{:?}", take.media_generation);
    };
    check(d.project());
    check(d.rewind());
    check(d.undo());
    d.say(3_000);
    check(d.project());
    check(d.redo());
    check(d.undo());
}

#[test]
fn a_full_disk_right_after_rewind_keeps_both_parts() {
    let mut d = Desk::new(5.0, 1000);
    d.say(19_400);
    d.rewind();
    d.app.spool.lock().unwrap().as_mut().unwrap().room = Some(10);
    d.say(1_000);
    let project = d.project();
    assert_eq!(project.status, ProjectStatus::Draft);
    assert_eq!(rows(&project), [(Active, 0, 13), (Abandoned, 14, 18)]);
    assert_eq!(project.segments[0].takes.len(), 2);
    let stop = d.app.recording_stop.lock().unwrap().unwrap();
    assert_eq!(stop.saved_ms, Some(14_000));
    assert_eq!(rows(&d.undo()), [(Active, 0, 18)]);
    assert_eq!(rows(&d.redo()), rows(&project));

    d.app.spool.lock().unwrap().as_mut().unwrap().room = None;
    d.start();
    d.say(3_000);
    let project = d.stop();
    assert_eq!(rows(&project)[..2], [(Active, 0, 13), (Abandoned, 14, 18)]);
    assert_eq!(rows(&project)[2].0, Active);
}

#[test]
fn quitting_right_after_rewind_saves_the_cut() {
    for closes in [false, true] {
        let mut d = Desk::new(5.0, 1000);
        recording::stream_stopped(&d.app, 0);
        let id = create_project_impl(&d.app, "Quit").unwrap().id;
        d.start();
        d.say(19_400);
        d.rewind();
        if closes {
            d.close_group(d.now_ms);
        }
        recording::finish(&d.app);
        let saved = crate::storage::load_project(&project_dir_for(d.dir.path(), id)).unwrap();
        let last = if closes { 19 } else { 18 };
        assert_eq!(rows(&saved), [(Active, 0, 13), (Abandoned, 14, last)]);
        assert_eq!(saved.segments[0].takes.len(), 2);
        assert_eq!(saved.recording_take_id, None);
        assert_eq!(saved.status, ProjectStatus::Draft);
    }
}

#[test]
fn the_new_part_stays_beside_the_old_one_between_other_takes() {
    let mut d = Desk::new(5.0, 1000);
    d.say(4_000);
    new_take_impl(&d.app.project, 1).unwrap();
    d.say(4_000);
    record_after_take_impl(&d.app.project, 1, 1).unwrap();
    d.say(9_400);
    d.rewind();
    d.say(3_600);
    let after = rows(&d.project());
    assert_eq!(after[0], (Active, 0, 3));
    assert_eq!(after.last(), Some(&(Active, 4, 7)));
    assert_eq!(after[1].2 + 1, after[2].1);
    assert_eq!(after[2].2 + 1, after[3].1);
    assert_eq!(after[2].0, Abandoned);
    // The next Take follows the new part.
    new_take_impl(&d.app.project, 1).unwrap();
    d.say(2_000);
    assert_eq!(rows(&d.project()).last(), Some(&(Active, 4, 7)));
}

#[test]
fn a_deleted_rest_does_not_come_back_with_the_open_group() {
    let mut d = Desk::new(5.0, 1000);
    d.say(19_400);
    let rest = d.rewind().segments[0].takes[1].id;
    let before = d.project();
    delete_take_impl(&d.app.project, 1, rest).unwrap();
    push_undo(&d.app, before);
    d.say(3_600);
    assert_eq!(video(&d.project()), span(&[0..=13, 20..=22]));
    // Undo brings back the row with its last group, and then the whole Take.
    assert_eq!(rows(&d.undo())[1], (Abandoned, 14, 19));
    assert_eq!(video(&d.undo()), span(&[0..=22]));
    d.redo();
    assert_eq!(video(&d.redo()), span(&[0..=13, 20..=22]));
}

/// The page can show another Segment than the one that records. Rewind does not ask the page.
#[test]
fn only_the_running_take_is_rewound_in_the_third_part() {
    let mut d = Desk::new(5.0, 1000);
    d.say(8_000);
    create_segment_impl(&d.app.project).unwrap();
    d.say(9_000);
    create_segment_impl(&d.app.project).unwrap();
    d.say(12_400);
    d.rewind();
    d.say(3_600);
    let project = d.project();
    let parts: Vec<Vec<_>> = project
        .segments
        .iter()
        .map(|s| s.takes.iter().map(|t| (t.state, t.duration_ms)).collect())
        .collect();
    assert_eq!(
        parts,
        [
            vec![(Active, 8_000)],
            vec![(Active, 9_000)],
            vec![(Active, 7_000), (Abandoned, 6_000), (Active, 3_000)]
        ]
    );
}

/// The open group of the first press has arrived, and the one of the second has not.
#[test]
fn undo_after_two_quick_presses_puts_a_late_group_in_its_place() {
    for stopped in [false, true] {
        let mut d = Desk::new(5.0, 1000);
        d.say(19_400);
        d.rewind();
        d.say(700);
        d.rewind();
        d.say(3_300);
        if stopped {
            d.stop();
        }
        let after = rows(&d.project());
        let last = after.last().unwrap().2;
        assert_eq!(video(&d.undo()), span(&[0..=13, 20..=last]));
        assert_eq!(video(&d.undo()), span(&[0..=last]));
        d.redo();
        assert_eq!(rows(&d.redo()), after);
    }
}

/// The rest of the first press never got a group, because Pause dropped it.
#[test]
fn a_newer_take_does_not_come_back_in_front_of_an_older_one() {
    let mut d = Desk::new(3.0, 1000);
    d.say(500);
    d.rewind();
    d.pause();
    d.say(200);
    d.resume();
    d.say(7_300);
    d.rewind();
    d.say(2_000);
    let after = rows(&d.stop());
    assert_eq!(video(&d.undo()), span(&[0..=9]));
    assert_eq!(video(&d.undo()), span(&[0..=9]));
    d.redo();
    assert_eq!(rows(&d.redo()), after);
}

#[test]
fn a_press_ends_only_what_it_leaves_out() {
    let ends = |project: &Project| -> Vec<Option<u64>> {
        let takes = project.segments[0].takes.iter();
        takes.map(|t| t.press_ended_ms).collect()
    };
    // A cut in the Take, and a Take that begins again as a whole.
    for (said_ms, expected) in [
        (19_400, vec![None, Some(19_400), None]),
        (3_400, vec![Some(3_400), None]),
    ] {
        let mut d = Desk::new(5.0, 1000);
        d.say(said_ms);
        assert_eq!(ends(&d.rewind()), expected);
        assert_eq!(ends(&d.undo()), [None]);
        d.say(2_000);
        assert_eq!(ends(&d.project()), [None], "it goes on");
    }
}

#[test]
fn a_press_that_changes_nothing_is_no_step_for_undo() {
    let mut d = Desk::new(5.0, 5_000);
    d.say(24_000);
    d.rewind();
    let steps = |d: &Desk| d.app.undo_stack.lock().unwrap().len();
    assert_eq!(steps(&d), 1);
    for _ in 0..3 {
        d.say(2_500);
        if d.project().segments[0].takes[2].duration_ms == 0 {
            d.rewind();
        }
    }
    assert_eq!(steps(&d), 1);
    // The later presses still moved the end of the part that is left out.
    d.say(10_000);
    assert_eq!(video(&d.project())[..3], [0, 1, 2]);
    assert_eq!(
        video(&d.undo()).len() as u64,
        rows(&d.project()).last().unwrap().2 + 1
    );
}

#[test]
fn a_setting_that_means_nothing_counts_as_ten_seconds() {
    for (setting, last) in [(0.0, 8), (-4.0, 8), (f32::NAN, 8), (8.0, 10)] {
        let mut d = Desk::new(setting, 1000);
        d.say(19_400);
        assert_eq!(rows(&d.rewind())[0], (Active, 0, last), "{setting}");
    }
}

#[test]
fn a_new_segment_right_after_rewind_leaves_no_empty_take() {
    let mut d = Desk::new(5.0, 1000);
    d.say(19_400);
    d.rewind();
    let done = create_segment_impl(&d.app.project).unwrap();
    assert_eq!(done.segments[0].takes.len(), 2);
    d.say(2_600);
    let project = d.project();
    // The end of the stumble still goes to the part that is left out, and not into the new Segment.
    assert_eq!(
        rows(&project),
        [(Active, 0, 13), (Abandoned, 14, 19), (Active, 20, 21)]
    );
    assert_eq!(project.segments[1].takes.len(), 1);
}

fn next(d: &Desk) {
    let before = d.project();
    let done = new_take_impl(&d.app.project, 1);
    mutated_stamped(&d.app, before, done).unwrap();
}

fn discard(d: &Desk, take: u64) {
    set_take_state(&d.app, 1, take, Discarded).unwrap();
}

/// New Take, one short line, and then a Discard of the Take before it.
#[test]
fn a_discard_of_an_older_take_leaves_a_short_take_alone() {
    let begin = || {
        let mut d = Desk::new(5.0, 1000);
        d.say(3_400);
        next(&d);
        d.say(1_200);
        discard(&d, 1);
        d
    };
    let short_line = [(Discarded, 0, 2), (Active, 3, 3)];
    // It is over with New Take, with Stop, or because the app is gone.
    let mut d = begin();
    assert_eq!(rows(&d.project()), short_line);
    assert_eq!(rows(&opened_again(&d.project())), short_line);
    next(&d);
    d.say(3_000);
    let parts = [(Discarded, 0, 2), (Active, 3, 3), (Active, 4, 6)];
    assert_eq!(rows(&d.project()), parts);
    assert_eq!(video(&d.project()), span(&[3..=6]));
    // Undo takes New Take back, then the Discard, and Redo repeats them.
    d.undo();
    d.undo();
    assert_eq!(rows(&d.project())[0], (Active, 0, 2));
    assert_eq!(video(&d.project()), span(&[0..=6]));
    d.redo();
    let redone = d.redo();
    assert_eq!(video(&redone), span(&[3..=6]));
    let stopped = d.stop();
    assert!(video(&stopped).starts_with(&[3, 4, 5, 6]));
    assert_eq!(video(&opened_again(&stopped)), video(&stopped));

    let mut d = begin();
    d.now_ms = d.open_ms;
    assert_eq!(rows(&d.stop()), short_line);
}

/// Discard while the Take is recorded, and then New Take, Stop or the end of the app at once.
#[test]
fn the_end_of_a_discarded_take_stays_out() {
    let begin = || {
        let mut d = Desk::new(5.0, 1000);
        d.say(3_400);
        discard(&d, 1);
        d.say(1_200);
        d
    };
    let out = [(Discarded, 0, 2), (Discarded, 3, 3)];
    let mut d = begin();
    assert_eq!(rows(&opened_again(&d.project())), out);
    next(&d);
    d.say(3_000);
    assert_eq!(video(&d.project()), span(&[4..=6]));
    d.undo();
    d.redo();
    assert_eq!(video(&opened_again(&d.project())), span(&[4..=6]));

    let mut d = begin();
    d.now_ms = d.open_ms;
    assert_eq!(rows(&d.stop()), out);
    assert_eq!(video(&d.undo()), span(&[0..=3]));
    assert_eq!(rows(&d.redo()), out);

    // A project from before this was written down opens as it was.
    let mut old = begin().project();
    old.segments[0].takes[0].discarded_running = false;
    assert_eq!(
        rows(&opened_again(&old)),
        [(Discarded, 0, 2), (Active, 3, 3)]
    );
}

/// The Take is good again, and is discarded once more when it had long ended.
#[test]
fn only_the_last_discard_counts() {
    let mut d = Desk::new(5.0, 1000);
    d.say(3_400);
    discard(&d, 1);
    d.say(1_200);
    set_take_state(&d.app, 1, 1, Active).unwrap();
    discard(&d, 1);
    next(&d);
    d.say(2_000);
    assert_eq!(video(&d.project()), span(&[3..=5]));
}

/// The line beside Export. It waits for the group that was open at the press.
#[test]
fn the_page_learns_how_much_was_left_out() {
    let said = |d: &Desk| left_out(&d.app).map(|out| (out.ms, out.settled));
    let mut d = Desk::new(5.0, 1000);
    d.say(20_400);
    assert_eq!(said(&d), None);
    d.rewind();
    let first = left_out(&d.app).unwrap();
    assert_eq!((first.ms, first.settled), (5_000, false));
    d.say(700);
    assert_eq!(said(&d), Some((6_000, true)));
    // A second press in a row counts with the first one, and is an answer of its own.
    d.rewind();
    assert!(left_out(&d.app).unwrap().press > first.press);
    assert!(!said(&d).unwrap().1);
    d.say(1_000);
    let length = |project: &Project| -> u64 {
        let takes = project.segments[0].takes.iter();
        let out = takes.filter(|t| t.state == Abandoned);
        out.map(|t| t.duration_ms).sum()
    };
    assert_eq!(said(&d), Some((length(&d.project()), true)));
    assert_eq!(said(&d), Some((12_000, true)));
    // One later on does not.
    d.say(9_000);
    d.rewind();
    d.say(1_000);
    assert_eq!(said(&d).unwrap(), (6_000, true));
    // Pause drops the open group, and Stop brings nothing more either.
    d.rewind();
    assert!(!said(&d).unwrap().1);
    d.pause();
    assert!(said(&d).unwrap().1);
    // A new recording has nothing to say yet.
    d.resume();
    d.stop();
    assert!(said(&d).unwrap().1);
    d.start();
    assert_eq!(said(&d), None);
}

/// Discard, New Take before the next keyframe, and Undo of that New Take when the group has arrived.
#[test]
fn undo_of_new_take_leaves_the_end_of_a_discard_out() {
    let mut d = Desk::new(5.0, 1000);
    d.say(3_400);
    discard(&d, 1);
    d.say(100);
    next(&d);
    d.say(700);
    d.undo();
    let out = [(Discarded, 0, 2), (Discarded, 3, 3)];
    assert_eq!(rows(&opened_again(&d.project())), out);
    d.now_ms = d.open_ms;
    assert_eq!(rows(&d.stop()), out);

    // The same when Undo comes after Stop.
    let mut d = Desk::new(5.0, 1000);
    d.say(3_400);
    discard(&d, 1);
    d.say(100);
    next(&d);
    d.say(700);
    d.now_ms = d.open_ms;
    assert_eq!(rows(&d.stop()), [(Discarded, 0, 2), (Active, 3, 3)]);
    assert_eq!(rows(&d.undo()), out);
    assert_eq!(rows(&d.redo()), [(Discarded, 0, 2), (Active, 3, 3)]);
}

/// Discard, New Take and New Segment before the next keyframe, and Undo of New Segment. The person began
/// that Take, so it is no end of a mistake.
#[test]
fn a_new_take_does_not_inherit_the_press_of_the_discard() {
    let mut d = Desk::new(5.0, 1000);
    d.say(3_400);
    discard(&d, 1);
    d.say(100);
    next(&d);
    d.say(100);
    let before = d.project();
    let done = create_segment_impl(&d.app.project);
    mutated_stamped(&d.app, before, done).unwrap();
    d.say(700);
    let undone = d.undo();
    let good = [(Discarded, 0, 2), (Active, 3, 3)];
    assert_eq!(rows(&undone), good);
    assert_eq!(rows(&opened_again(&undone)), good);
}

/// Rewind, Pause while OBS keeps streaming, Undo, Resume with new footage, Pause, and Redo:
/// every recorded group stays in place without loss or shortening.
#[test]
fn paused_rewind_undo_and_redo_after_new_footage_keep_every_group() {
    let mut d = Desk::new(5.0, 1000);
    d.say(12_000);
    d.rewind();
    assert_eq!(rows(&d.project()), [(Active, 0, 6), (Abandoned, 7, 11)]);
    // Pause while OBS keeps streaming; Undo puts the rewound seconds back without stopping OBS.
    d.pause();
    d.say(2_000);
    let undone = undo_when_idle_impl(&d.app).unwrap();
    assert_eq!(rows(&undone), [(Active, 0, 11)]);
    assert_eq!(undone.recording_take_id, Some(1));

    // Resume and record 4 more seconds into Take 1 while OBS streams.
    d.resume();
    d.say(4_000);
    assert_eq!(rows(&d.project()), [(Active, 0, 15)]);

    // Pause again and Redo: the rewound 5s return to Abandoned and the new 4s live in the new Take.
    d.pause();
    d.say(2_000);
    let redone = redo_when_idle_impl(&d.app).unwrap();
    assert_eq!(
        rows(&redone),
        [(Active, 0, 6), (Abandoned, 7, 11), (Active, 12, 15)]
    );
    assert_eq!(video(&redone), span(&[0..=6, 12..=15]));

    // Stop OBS and verify every group is still on disk.
    d.resume();
    d.say(2_000);
    let stopped = d.stop();
    assert_eq!(
        rows(&stopped),
        [(Active, 0, 6), (Abandoned, 7, 11), (Active, 12, 17)]
    );
    let path = d
        .app
        .spool
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .path()
        .to_path_buf();
    let mut file = crate::spool::GopSpool::open(&path).unwrap();
    assert_eq!(file.read_range(0, 100).unwrap().len(), 18);
}

/// A mark placed while waiting for the first group of a Take stays pending across Pause,
/// Undo, and Resume, and settles cleanly onto the resumed Take when its next group arrives.
#[test]
fn waiting_mark_survives_pause_undo_and_resume() {
    let mut d = Desk::new(5.0, 1000);
    d.say(5_000);
    let before = d.project();
    let done = create_segment_impl(&d.app.project);
    mutated_stamped(&d.app, before, done).unwrap();

    // No group has arrived in Segment 2 yet, so the mark waits in open_marks (shown = false).
    d.say(200);
    assert!(crate::marks::set(&d.app, None).unwrap().is_none());
    assert_eq!(d.app.open_marks.lock().unwrap().len(), 1);

    // Pause keeps waiting marks; Undo returns recording to Take 1 in Segment 1.
    d.pause();
    d.say(2_000);
    assert_eq!(d.app.open_marks.lock().unwrap().len(), 1);
    let undone = undo_when_idle_impl(&d.app).unwrap();
    assert_eq!(undone.segments.len(), 1);
    assert_eq!(undone.recording_take_id, Some(1));

    // Resume and record one group into Take 1: the waiting mark settles at the resume join.
    d.resume();
    d.say(1_500);
    let after = d.project();
    assert!(d.app.open_marks.lock().unwrap().is_empty());
    let take1 = &after.segments[0].takes[0];
    assert_eq!(take1.markers.len(), 1);
    assert_eq!(take1.markers[0].take_id, take1.id);
    assert_eq!(take1.markers[0].position_ms, 5_000);
}
