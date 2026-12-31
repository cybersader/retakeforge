//! A second opinion on what is in the video. It keeps the presses and the groups in the order they
//! came. Undo takes the last press out of that list, and the answer is worked out again from the start,
//! as if the press had never been made. The app itself never does that.

use super::*;
use crate::types::MarkerBehavior;

#[derive(Clone, Debug)]
enum Press {
    Rewind(super::Press),
    /// Retry or New Take.
    Next {
        at: u64,
        good: bool,
    },
    Segment {
        at: u64,
    },
    RecordHere {
        at: u64,
    },
    /// These groups, and the running Take ends if they are in it.
    Discard {
        at: u64,
        groups: Vec<u64>,
    },
    Delete(Vec<u64>),
    /// A name, a mark, or another place: nothing changes in the video.
    Nothing,
}

enum Event {
    Group(SavedGroup),
    Press {
        press: Press,
        undone: bool,
        begins: Vec<Begin>,
    },
    /// A Rewind that showed nothing. It counts as long as the press before it does.
    More {
        press: super::Press,
        of: usize,
    },
    End(Vec<Begin>),
}

/// Where a Take of the app begins, and its presses. After Undo, two good Takes can follow each other
/// where this list knows one. The app decides that, but not what is good.
type Begin = (u64, Option<u64>, Option<u64>);

fn begins(project: &Project) -> Vec<Begin> {
    let takes = project.segments.iter().flat_map(|s| &s.takes);
    takes
        .filter(|t| t.duration_ms > 0)
        .map(|t| {
            (
                t.buffer_range.first_gop_index,
                t.press_started_ms,
                t.press_ended_ms,
            )
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Fate {
    Good,
    Kept,
    Out,
    Discarded,
}

struct Part {
    groups: Vec<SavedGroup>,
    fate: Fate,
    deleted: bool,
    began: Option<u64>,
    ended: Option<u64>,
    /// It was still recorded when it was discarded.
    cut_short: bool,
}

#[derive(Clone)]
struct Last {
    rest: usize,
    going_on: usize,
    before: Option<usize>,
    border: bool,
    press: super::Press,
}

#[derive(Default)]
struct Story {
    parts: Vec<Part>,
    running: Option<usize>,
    waiting: Option<u64>,
    last: Option<Last>,
}

impl Story {
    fn begin(&mut self, fate: Fate, began: Option<u64>) -> usize {
        self.parts.push(Part {
            groups: Vec::new(),
            fate,
            deleted: false,
            began,
            ended: None,
            cut_short: false,
        });
        self.parts.len() - 1
    }

    /// The later piece keeps its place, because recording and the last cut refer to that.
    fn divide(&mut self, begins: &[Begin]) {
        for (first, began, _) in begins {
            let inside = |p: &Part| p.groups.iter().skip(1).any(|g| g.seq == *first);
            let Some(at) = self.parts.iter().position(inside) else {
                continue;
            };
            let part = &mut self.parts[at];
            let cut = part.groups.iter().position(|g| g.seq == *first).unwrap();
            let later = part.groups.split_off(cut);
            let piece = Part {
                groups: std::mem::replace(&mut part.groups, later),
                fate: part.fate,
                deleted: part.deleted,
                began: std::mem::replace(&mut part.began, *began),
                ended: None,
                cut_short: false,
            };
            self.parts.push(piece);
        }
        for (first, _, ended) in begins {
            let of = |p: &&mut Part| p.groups.first().is_some_and(|g| g.seq == *first);
            if let Some(part) = self.parts.iter_mut().find(of) {
                // A Discard that Redo repeats ended this part, whatever the Take said in between.
                if !part.cut_short {
                    part.ended = *ended;
                }
            }
        }
    }

    /// Only the group in which the running part was discarded is no Take.
    fn leave(&mut self, part: usize) {
        let this = &self.parts[part];
        let began = this.began;
        if this.fate == Fate::Good
            && this.groups.len() == 1
            && began.is_some_and(|began| this.groups[0].pts_ms <= began)
            && self
                .parts
                .iter()
                .any(|p| p.fate == Fate::Discarded && p.cut_short && !p.deleted && p.ended == began)
        {
            self.parts[part].fate = Fate::Discarded;
        }
    }

    fn group(&mut self, group: SavedGroup) {
        if let Some(last) = &self.last {
            let open = last.press.open;
            if open.is_some_and(|open| group.seq <= open) && group.pts_ms <= last.press.at_ms {
                self.parts[last.rest].groups.push(group);
                return;
            }
        }
        let running = match self.running {
            Some(running) => running,
            None => {
                let began = self.waiting.take();
                self.begin(Fate::Good, began)
            }
        };
        self.running = Some(running);
        self.parts[running].groups.push(group);
    }

    /// Where a cut lies: how many groups stay, and whether a pause was in the way.
    fn cut(
        &self,
        part: usize,
        gone_ms: u64,
        press: &super::Press,
        waited_ms: u64,
    ) -> (usize, bool) {
        let groups = &self.parts[part].groups;
        let wish = press.back_ms + waited_ms;
        for stay in (0..=groups.len()).rev() {
            let out: u64 = groups[stay..].iter().map(|g| g.length_ms).sum();
            if gone_ms + out >= wish {
                return (stay, false);
            }
            if groups.get(stay).is_some_and(|g| g.after_pause) {
                return (stay, true);
            }
        }
        (0, false)
    }

    fn split(&mut self, part: usize, stay: usize) -> usize {
        let out = self.parts[part].groups.split_off(stay);
        let rest = self.begin(Fate::Out, None);
        self.parts[rest].groups = out;
        rest
    }

    fn rewind(&mut self, press: &super::Press) {
        let running = match self.running {
            Some(running) => running,
            None if press.open.is_none() => return,
            None => {
                let began = self.waiting.take();
                self.begin(Fate::Good, began)
            }
        };
        let last = self.last.clone().filter(|last| last.going_on == running);
        let empty = self.parts[running].groups.is_empty();
        if empty && last.is_none() && press.open.is_none() {
            return;
        }
        let again = last.as_ref().is_some_and(|last| {
            press.wall_ms.saturating_sub(last.press.wall_ms) <= 2_000
                || (empty && last.press.open.is_none() && press.open.is_none())
        });
        let mut before = last.as_ref().and_then(|last| last.before);
        let mut border = last.as_ref().is_some_and(|last| last.border);
        let mut all = true;
        let mut something = true;
        let has_rest = last
            .as_ref()
            .is_some_and(|last| !self.parts[last.rest].deleted);
        let rest = if empty {
            something = press.open.is_some();
            match last.as_ref().filter(|_| has_rest) {
                Some(last) => last.rest,
                None => {
                    self.parts[running].fate = Fate::Out;
                    running
                }
            }
        } else {
            let end = self.parts[running].groups.last().unwrap();
            let open_ms = match press.open {
                Some(_) => press.at_ms.saturating_sub(end.pts_ms + end.length_ms),
                None => 0,
            };
            let count = self.parts[running].groups.len();
            let (stay, pause) = if press.just_resumed {
                (count, true)
            } else {
                self.cut(running, open_ms, press, press.waited_ms)
            };
            if stay == 0 {
                self.parts[running].fate = Fate::Out;
                running
            } else {
                all = false;
                before = Some(running);
                border = pause;
                self.split(running, stay)
            }
        };
        if let Some(earlier) = before.filter(|_| all && again && !border) {
            let part = &self.parts[earlier];
            if part.fate == Fate::Good && !part.deleted && !part.groups.is_empty() {
                something = true;
                let (stay, pause) = self.cut(earlier, 0, press, 0);
                border = pause;
                if stay == 0 {
                    self.parts[earlier].fate = Fate::Out;
                    before = None;
                } else {
                    self.split(earlier, stay);
                }
            }
        }
        if !something {
            return;
        }
        let going_on = if empty && has_rest {
            running
        } else {
            self.begin(Fate::Good, Some(press.at_ms))
        };
        self.parts[rest].ended = Some(press.at_ms);
        self.running = Some(going_on);
        self.last = Some(Last {
            rest,
            going_on,
            before,
            border,
            press: *press,
        });
    }

    fn end_running(&mut self, at: u64) {
        if let Some(running) = self.running {
            self.leave(running);
            self.parts[running].ended.get_or_insert(at);
        }
    }

    fn press(&mut self, press: &Press) {
        match press {
            Press::Rewind(press) => self.rewind(press),
            Press::Next { at, good } => {
                if self
                    .running
                    .is_some_and(|r| self.parts[r].groups.is_empty())
                {
                    return;
                }
                if let (Some(running), false) = (self.running, *good) {
                    self.parts[running].fate = Fate::Kept;
                }
                self.end_running(*at);
                self.running = Some(self.begin(Fate::Good, Some(*at)));
            }
            Press::Segment { at } => {
                if self.running.is_some() {
                    self.end_running(*at);
                    self.waiting = Some(*at);
                }
                self.running = None;
            }
            Press::RecordHere { at } => {
                if let Some(running) = self.running {
                    if !self.parts[running].groups.is_empty() {
                        self.end_running(*at);
                    }
                }
                self.running = Some(self.begin(Fate::Good, Some(*at)));
            }
            Press::Discard { at, groups } => {
                for part in &mut self.parts {
                    if part.groups.iter().any(|g| groups.contains(&g.seq)) {
                        part.cut_short &= part.fate == Fate::Discarded;
                        part.fate = Fate::Discarded;
                    }
                }
                if let Some(running) = self.running {
                    let of_it = &self.parts[running].groups;
                    if of_it.iter().any(|g| groups.contains(&g.seq)) {
                        self.parts[running].cut_short = true;
                        self.parts[running].ended.get_or_insert(*at);
                        self.running = None;
                        self.waiting = Some(*at);
                    }
                }
            }
            Press::Delete(groups) => {
                for part in &mut self.parts {
                    part.deleted |= part.groups.iter().any(|g| groups.contains(&g.seq));
                }
            }
            Press::Nothing => {}
        }
    }

    /// Good, not in the video, or not in the project any more.
    fn answer(&self) -> std::collections::BTreeMap<u64, Option<bool>> {
        let of = |part: &Part| (!part.deleted).then_some(part.fate == Fate::Good);
        let parts = self.parts.iter();
        parts
            .flat_map(|part| part.groups.iter().map(move |g| (g.seq, of(part))))
            .collect()
    }
}

struct Record {
    events: Vec<Event>,
    done: Vec<usize>,
    undone: Vec<usize>,
    groups: usize,
}

impl Record {
    fn tell(&self) -> Story {
        let mut story = Story::default();
        let undone = |at: usize| matches!(self.events[at], Event::Press { undone: true, .. });
        for (at, event) in self.events.iter().enumerate() {
            match event {
                Event::Group(group) => story.group(*group),
                Event::Press { press, begins, .. } if !undone(at) => {
                    story.divide(begins);
                    story.press(press);
                }
                Event::Press { .. } => {}
                Event::More { press, of } if !undone(*of) => {
                    if let Some(last) = story.last.as_mut().filter(|_| press.open.is_some()) {
                        last.press = *press;
                    }
                }
                Event::More { .. } => {}
                Event::End(begins) => {
                    story.divide(begins);
                    if let Some(running) = story.running {
                        story.leave(running);
                    }
                }
            }
        }
        story
    }

    fn arrived(&mut self, d: &Desk) {
        let saved = d.app.saved_groups.lock().unwrap();
        let new = saved.0[self.groups..].iter().map(|g| Event::Group(*g));
        self.events.extend(new);
        self.groups = saved.0.len();
    }

    /// The app made a step of Undo out of the press, or it did not.
    fn pressed(&mut self, press: Press, begins: Vec<Begin>, steps: (usize, usize)) {
        if steps.1 > steps.0 {
            self.events.push(Event::Press {
                press,
                begins,
                undone: false,
            });
            self.done.push(self.events.len() - 1);
            self.undone.clear();
        } else if let Press::Rewind(press) = press {
            let is_rewind = |at: &&usize| {
                let event = &self.events[**at];
                matches!(
                    event,
                    Event::Press {
                        press: Press::Rewind(_),
                        ..
                    }
                )
            };
            let of = self.done.iter().rev().find(is_rewind).copied();
            if let Some(of) = of {
                self.events.push(Event::More { press, of });
            }
        }
    }

    fn step(&mut self, back: bool) {
        let (from, to) = if back {
            (&mut self.done, &mut self.undone)
        } else {
            (&mut self.undone, &mut self.done)
        };
        if let Some(at) = from.pop() {
            to.push(at);
            if let Event::Press { undone, .. } = &mut self.events[at] {
                *undone = back;
            }
        }
    }
}

/// How many steps it took to a difference, and what it is.
type Difference = (usize, String);

/// Is every group where it should be, now and after the app is gone and opens the project again?
fn check(d: &Desk, record: &Record, what: &[String]) -> Result<(), Difference> {
    let project = d.project();
    let mut story = record.tell();
    compare(d, &project, &story, what)?;
    let mut opened = serde_json::from_str(&serde_json::to_string(&project).unwrap()).unwrap();
    normalize_restored_project(&mut opened);
    if let Some(running) = story.running {
        story.leave(running);
    }
    let what = [what, &["opened again".to_string()]].concat();
    compare(d, &opened, &story, &what)
}

fn compare(d: &Desk, project: &Project, story: &Story, what: &[String]) -> Result<(), Difference> {
    rows(project);
    let mut found: std::collections::BTreeMap<u64, Option<bool>> = Default::default();
    let saved = d.app.saved_groups.lock().unwrap();
    for group in &saved.0 {
        let mut takes = project.segments.iter().flat_map(|s| &s.takes);
        let holder = takes.find(|t| {
            let range = &t.buffer_range;
            t.duration_ms > 0 && (range.first_gop_index..=range.last_gop_index).contains(&group.seq)
        });
        found.insert(group.seq, holder.map(|t| t.state.ships()));
    }
    for take in project.segments.iter().flat_map(|s| &s.takes) {
        if take.duration_ms > 0 {
            let range = &take.buffer_range;
            let length: u64 = (range.first_gop_index..=range.last_gop_index)
                .map(|seq| saved.get(seq).unwrap().length_ms)
                .sum();
            if take.duration_ms != length {
                let text = format!("{what:#?}\na wrong length: {take:?}");
                return Err((what.len(), text));
            }
            for mark in &take.markers {
                assert_eq!(mark.take_id, take.id, "{what:?}");
            }
        }
    }
    let expected = story.answer();
    let wrong: Vec<_> = found
        .iter()
        .filter(|(seq, fate)| expected.get(seq) != Some(fate))
        .collect();
    if wrong.is_empty() {
        return Ok(());
    }
    let rows = rows(project);
    let text = format!("{what:#?}\nthe app has {rows:?}\nwrong are {wrong:?}");
    Err((what.len(), text))
}

#[test]
fn every_group_is_where_the_presses_say_after_every_step() {
    let mut differences: Vec<_> = (1..=500).filter_map(|seed| play(seed).err()).collect();
    differences.sort();
    if let Some((_, shortest)) = differences.first() {
        panic!("{} sequences differ. {shortest}", differences.len());
    }
}

fn recording_place(project: &Project) -> Option<u64> {
    project
        .recording_take_id
        .and_then(|id| {
            project
                .segments
                .iter()
                .find(|s| s.takes.iter().any(|t| t.id == id))
                .map(|s| s.id)
        })
        .or(project
            .recording_segment_id
            .filter(|id| project.segments.iter().any(|s| s.id == *id)))
        .or(project.segments.last().map(|s| s.id))
}

fn segment_of_group(project: &Project, seq: u64) -> Option<u64> {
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

fn say_and_check_place(
    d: &mut Desk,
    ms: u64,
    after_resume_place: &mut Option<u64>,
    log: &[String],
) -> Result<(), Difference> {
    let before = d.project();
    let before_len = d.app.saved_groups.lock().unwrap().0.len();
    let expected = recording_place(&before);
    d.say(ms);
    let new_groups: Vec<SavedGroup> = {
        let saved = d.app.saved_groups.lock().unwrap();
        saved.0[before_len..].to_vec()
    };
    if new_groups.is_empty() {
        return Ok(());
    }
    let after = d.project();
    for g in &new_groups {
        let claimed_by_rewind = before
            .rewound
            .as_ref()
            .is_some_and(|r| r.open.is_some_and(|open| g.seq <= open) && g.pts_ms <= r.pressed_ms);
        if claimed_by_rewind {
            continue;
        }
        let landed = segment_of_group(&after, g.seq);
        if landed != expected {
            return Err((
                log.len(),
                format!(
                    "{log:#?}\ngroup {} landed in segment {landed:?}, expected {expected:?}",
                    g.seq
                ),
            ));
        }
        if let Some(resumed_seg) = after_resume_place.take() {
            if landed != Some(resumed_seg) {
                return Err((
                    log.len(),
                    format!(
                        "{log:#?}\nafter Resume, group {} landed in segment {landed:?}, expected {resumed_seg}",
                        g.seq
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn play(seed: u64) -> Result<(), Difference> {
    {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut dice = |sides: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % sides
        };
        let mut d = Desk::new([3.0, 5.0][dice(2) as usize], 1000);
        // Another length for every group, also a short one after a long one.
        d.lengths = (0..7).map(|_| 300 + dice(9) * 800).collect();
        let mut record = Record {
            events: Vec::new(),
            done: Vec::new(),
            undone: Vec::new(),
            groups: 0,
        };
        let mut log = vec![format!("seed {seed}")];
        let mut stopped = false;
        let mut after_resume_place: Option<u64> = None;
        let mut undo_groups: Vec<usize> = Vec::new();
        let mut redo_groups: Vec<usize> = Vec::new();
        for turn in 0..26 {
            let action = dice(21);
            if !stopped {
                say_and_check_place(&mut d, 37, &mut after_resume_place, &log)?;
                record.arrived(&d);
            }
            let project = d.project();
            let takes: Vec<_> = project
                .segments
                .iter()
                .flat_map(|s| s.takes.clone())
                .collect();
            let full: Vec<_> = takes.iter().filter(|t| t.duration_ms > 0).collect();
            let running = project.recording_take_id;
            let place = takes
                .iter()
                .find(|t| Some(t.id) == running)
                .map(|t| t.segment_id)
                .or(project.recording_segment_id)
                .or(project.segments.last().map(|s| s.id))
                .unwrap();
            let steps = |d: &Desk| d.app.undo_stack.lock().unwrap().len();
            let had = steps(&d);
            let at = d.now_ms;
            let stamped = |d: &Desk, done: Result<Project, String>| {
                mutated_stamped(&d.app, project.clone(), done).unwrap();
            };
            let groups = |t: &Take| -> Vec<u64> {
                (t.buffer_range.first_gop_index..=t.buffer_range.last_gop_index).collect()
            };
            let paused = d.app.is_paused.load(SeqCst);
            let press = match action {
                0..=5 if !stopped => {
                    say_and_check_place(&mut d, dice(4_500), &mut after_resume_place, &log)?;
                    None
                }
                6 | 7 if !stopped => {
                    let press = super::super::Press {
                        back_ms: (seconds_of(d.app.settings.read().unwrap().default_rewind_seconds)
                            * 1000.0) as u64,
                        waited_ms: 0,
                        at_ms: at,
                        wall_ms: at + 30_000,
                        open: (!paused).then(|| d.app.buffer.next_seq()),
                        just_resumed: d.app.resume_pending.load(SeqCst) != 0,
                    };
                    d.rewind();
                    Some(Press::Rewind(press))
                }
                8..=10 => {
                    let step_proj = d
                        .app
                        .undo_stack
                        .lock()
                        .unwrap()
                        .last()
                        .map(|s| s.project.clone());
                    if undo_impl(&d.app).is_ok() {
                        if let Some(step_proj) = step_proj {
                            record.step(true);
                            let pushed_at = undo_groups.pop();
                            redo_groups.push(record.groups);
                            if paused {
                                if let Some(gcount) = pushed_at {
                                    if gcount == record.groups
                                        && step_proj.recording_run == project.recording_run
                                        && matches!(step_proj.status, ProjectStatus::Recording)
                                    {
                                        let got = recording_place(&d.project());
                                        let want = recording_place(&step_proj);
                                        if got != want {
                                            return Err((
                                                log.len(),
                                                format!(
                                                    "{log:#?}\npaused undo left recording place {got:?}, step had {want:?}"
                                                ),
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                        if after_resume_place.is_some() {
                            after_resume_place = recording_place(&d.project());
                        }
                    }
                    None
                }
                11 | 12 => {
                    let step_proj = d
                        .app
                        .redo_stack
                        .lock()
                        .unwrap()
                        .last()
                        .map(|s| s.project.clone());
                    if redo_impl(&d.app).is_ok() {
                        if let Some(step_proj) = step_proj {
                            record.step(false);
                            let pushed_at = redo_groups.pop();
                            undo_groups.push(record.groups);
                            if paused {
                                if let Some(gcount) = pushed_at {
                                    if gcount == record.groups
                                        && step_proj.recording_run == project.recording_run
                                        && matches!(step_proj.status, ProjectStatus::Recording)
                                    {
                                        let got = recording_place(&d.project());
                                        let want = recording_place(&step_proj);
                                        if got != want {
                                            return Err((
                                                log.len(),
                                                format!(
                                                    "{log:#?}\npaused redo left recording place {got:?}, step had {want:?}"
                                                ),
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                        if after_resume_place.is_some() {
                            after_resume_place = recording_place(&d.project());
                        }
                    }
                    None
                }
                13 if !stopped && paused => {
                    d.resume();
                    after_resume_place = recording_place(&d.project());
                    None
                }
                13 if !stopped => {
                    d.pause();
                    after_resume_place = None;
                    None
                }
                14 | 15 if !stopped => {
                    let good = action == 15;
                    let done = if good {
                        new_take_impl(&d.app.project, place)
                    } else {
                        retry_impl(&d.app.project, place)
                    };
                    stamped(&d, done);
                    Some(Press::Next { at, good })
                }
                16 if !stopped => {
                    let done = create_segment_impl(&d.app.project);
                    stamped(&d, done);
                    Some(Press::Segment { at })
                }
                17 if !full.is_empty() => {
                    let take = full[dice(full.len() as u64) as usize];
                    set_take_state(&d.app, take.segment_id, take.id, Discarded).unwrap();
                    let groups = groups(take);
                    Some(Press::Discard { at, groups })
                }
                18 if !full.is_empty() => {
                    let take = full[dice(full.len() as u64) as usize];
                    let done = delete_take_impl(&d.app.project, take.segment_id, take.id);
                    done.is_ok().then(|| {
                        stamped(&d, done);
                        Press::Delete(groups(take))
                    })
                }
                19 if !full.is_empty() => {
                    let take = full[dice(full.len() as u64) as usize];
                    let to = &project.segments[dice(project.segments.len() as u64) as usize];
                    let row = dice(4) as usize;
                    let done =
                        move_take_to_impl(&d.app.project, take.segment_id, take.id, to.id, row);
                    done.is_ok().then(|| {
                        stamped(&d, done);
                        Press::Nothing
                    })
                }
                20 if !stopped && !project.segments.is_empty() => {
                    let to = &project.segments[dice(project.segments.len() as u64) as usize];
                    let done = record_into_segment_impl(&d.app.project, to.id);
                    stamped(&d, done);
                    Some(Press::RecordHere { at })
                }
                _ => None,
            };
            log.push(format!("{turn}: {action} at {at} {press:?}"));
            record.arrived(&d);
            if let Some(press) = press {
                let now_steps = steps(&d);
                if now_steps > had {
                    undo_groups.push(record.groups);
                    redo_groups.clear();
                }
                record.pressed(press, begins(&project), (had, now_steps));
                if after_resume_place.is_some() {
                    after_resume_place = recording_place(&d.project());
                }
            }
            let now = d.project();
            let short: Vec<_> = now
                .segments
                .iter()
                .flat_map(|s| &s.takes)
                .map(|t| {
                    let range = &t.buffer_range;
                    let ends = (range.first_gop_index, range.last_gop_index);
                    (t.id, t.state, ends, t.duration_ms)
                })
                .collect();
            let running = now.recording_take_id;
            let last = now.rewound.as_ref().map(|r| (r.rest, r.going_on, r.open));
            log.push(format!(
                "    {short:?} running {running:?} rewound {last:?}"
            ));
            check(&d, &record, &log)?;
            if turn == 20 {
                d.stop();
                record.arrived(&d);
                record.events.push(Event::End(begins(&d.project())));
                stopped = true;
                log.push("stop".into());
                check(&d, &record, &log)?;
            }
        }
        while !d.app.undo_stack.lock().unwrap().is_empty() {
            undo_impl(&d.app).unwrap();
            record.step(true);
            log.push("undo".into());
            check(&d, &record, &log)?;
        }
    }
    Ok(())
}

/// M, and then Rewind before the next keyframe: the picture is in the part that is left out.
#[test]
fn a_mark_in_the_open_group_goes_with_its_group() {
    let marks = |project: &Project| -> Vec<(TakeState, u64)> {
        let takes = project.segments[0].takes.iter();
        takes
            .flat_map(|t| t.markers.iter().map(move |m| (t.state, m.position_ms)))
            .collect()
    };
    let press_mark = |d: &Desk| {
        let chapter = Some(MarkerBehavior::PromoteToChapter);
        if let Some(before) = crate::marks::set(&d.app, chapter).unwrap() {
            push_undo(&d.app, before);
        }
    };
    // With groups of eight seconds, nothing that is saved is left out, only the open group.
    for (group_ms, said_ms, expected) in [(1_000, 19_400, 5_400), (8_000, 22_000, 6_000)] {
        let mut d = Desk::new(5.0, group_ms);
        d.say(said_ms);
        press_mark(&d);
        assert_eq!(marks(&d.project()), [(Active, said_ms)]);
        assert_eq!(marks(&d.rewind()), [(Abandoned, expected)]);
        d.say(2 * group_ms);
        assert_eq!(marks(&d.project()), [(Abandoned, expected)]);
        let chapters = crate::edl::derive_edl(&d.project()).chapters;
        assert_eq!(chapters.len(), 1, "only the Segment");
        assert_eq!(marks(&d.undo()), [(Active, said_ms)]);
    }
    // M after Rewind, but the picture of this moment is still in the part that is left out.
    let mut d = Desk::new(5.0, 1000);
    d.say(19_400);
    d.rewind();
    d.say(300);
    press_mark(&d);
    d.say(400);
    assert_eq!(marks(&d.project()), [(Abandoned, 5_700)]);
    // And one in the new part, before its first group is saved.
    press_mark(&d);
    d.say(2_000);
    assert_eq!(marks(&d.project()), [(Abandoned, 5_700), (Active, 100)]);
}

/// The Take after a Discard is cut down to its first group. The person kept it, so it stays.
#[test]
fn a_kept_part_of_one_group_after_a_discard_stays() {
    let mut d = Desk::new(3.0, 1000);
    d.say(4_400);
    set_take_state(&d.app, 1, 1, Discarded).unwrap();
    d.say(4_000);
    d.rewind();
    assert_eq!(
        rows(&d.project()),
        [(Discarded, 0, 3), (Active, 4, 4), (Abandoned, 5, 7)]
    );
    d.say(3_000);
    let project = d.stop();
    assert_eq!(rows(&project)[1], (Active, 4, 4));
}

/// Take 2 is deleted, the next one gets its number, and then the old one comes back.
#[test]
fn a_note_follows_the_new_number_of_its_take() {
    let mut d = Desk::new(5.0, 1000);
    d.say(4_000);
    let before = d.project();
    let done = new_take_impl(&d.app.project, 1);
    mutated_stamped(&d.app, before, done).unwrap();
    d.say(3_000);
    d.stop();
    let before = d.project();
    let done = delete_take_impl(&d.app.project, 1, 2);
    mutated_stamped(&d.app, before, done).unwrap();
    d.start();
    d.say(3_000);
    set_take_note_impl(&d.app.project, 1, 2, "good one").unwrap();
    let undone = d.undo();
    let take = undone.segments[0]
        .takes
        .iter()
        .find(|t| !t.notes.is_empty())
        .unwrap();
    assert_eq!(take.id, 3);
    let crate::types::NoteTarget::Take { reference } = &take.notes[0].target else {
        panic!("a note of a Take");
    };
    assert_eq!(reference.take, 3);
}

enum QueuedEvent {
    Gop {
        seq: u64,
        epoch_id: u32,
        source_id: crate::buffer::SourceId,
        pts_ms: u64,
        after_pause_epoch: Option<u64>,
        gop: crate::video::Gop,
    },
    PauseReached {
        epoch: u64,
        ticket: u64,
    },
    ResumeReached {
        new_segment: bool,
        press_ms: Option<u64>,
        ticket: u64,
        recording_run: u64,
    },
}

enum WaitingCmd {
    NewSegment,
    Retry {
        stale_seg: u64,
    },
    NewTake {
        stale_seg: u64,
    },
    MarkerRetry {
        stale_seg: u64,
    },
    Rewind {
        paused_at_press: bool,
        just_resumed_at_press: bool,
        pressed_at_ms: u64,
        pressed_open: u64,
    },
    PausedUndo,
    PausedRedo,
}

/// Random model test with a delayed queue (simulating a slow disk): Pause, Resume, Pause, and
/// capture commands (New Segment, Retry, New Take, Marker Run, Rewind, Undo, Redo) can all happen
/// DURING the drain while complete groups still wait in the queue. Checks for every group whether
/// it was built before or after Pause, that every pre-pause group is preserved without wrong
/// splits, and that commands pressed during the drain run in FIFO order at their target ticket
/// before the next post-pause group commits.
#[test]
fn every_group_is_where_the_presses_say_with_a_queued_slow_disk() {
    let mut differences: Vec<_> = (1..=500)
        .filter_map(|seed| play_queued(seed).err())
        .collect();
    differences.sort();
    if let Some((_, shortest)) = differences.first() {
        panic!("{} queued sequences differ. {shortest}", differences.len());
    }
}

fn play_queued(seed: u64) -> Result<(), Difference> {
    let mut state = seed.wrapping_mul(0xD1B5_4A32_D192_ED03);
    let mut dice = |sides: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % sides
    };
    let pause_creates_segment = dice(2) == 0;
    let mut d = Desk::new([3.0, 5.0][dice(2) as usize], 1000);
    d.app.settings.write().unwrap().pause_creates_segment = pause_creates_segment;
    d.lengths = (0..7).map(|_| 400 + dice(6) * 700).collect();

    let mut queue: std::collections::VecDeque<QueuedEvent> = std::collections::VecDeque::new();
    let mut waiting_cmds: std::collections::VecDeque<(u64, WaitingCmd)> =
        std::collections::VecDeque::new();
    let mut requested_ticket: u64 = 0;
    let mut settled_ticket: u64 = 0;
    let mut next_after_pause_epoch: Option<u64> = None;
    let mut built: Vec<(u64, u64)> = Vec::new(); // (seq, pause_epoch_when_built)
    let mut had_undo = false;
    let mut log = vec![format!(
        "seed {seed} pause_creates_segment={pause_creates_segment}"
    )];

    let build_for = |d: &mut Desk,
                     ms: u64,
                     queue: &mut std::collections::VecDeque<QueuedEvent>,
                     next_after_pause_epoch: &mut Option<u64>,
                     built: &mut Vec<(u64, u64)>| {
        let until = d.now_ms + ms;
        while d.open_ms + d.group_ms <= until {
            let end_ms = d.open_ms + d.group_ms;
            if end_ms == d.open_ms || d.app.is_paused.load(SeqCst) {
                d.open_ms = end_ms;
            } else {
                let mark = d.app.buffer.next_seq() as u8;
                let mut gop = crate::video::Gop::new(
                    std::time::Duration::from_millis(d.open_ms),
                    std::time::Duration::from_millis(d.open_ms),
                    std::time::Duration::from_millis(end_ms - d.open_ms),
                );
                gop.frames = vec![
                    crate::video::MediaFrame {
                        data: vec![mark; 900],
                        timestamp_ms: d.open_ms as u32,
                        is_video: true,
                    },
                    crate::video::MediaFrame {
                        data: vec![mark; 90],
                        timestamp_ms: d.open_ms as u32,
                        is_video: false,
                    },
                ];
                let pushed = d.app.buffer.push_next(gop.clone());
                let epoch = d.app.stats.pauses.load(SeqCst);
                let after_pause_epoch = next_after_pause_epoch.take();
                built.push((pushed.seq, epoch));
                queue.push_back(QueuedEvent::Gop {
                    seq: pushed.seq,
                    epoch_id: pushed.epoch_id,
                    source_id: pushed.source_id,
                    pts_ms: d.open_ms,
                    after_pause_epoch,
                    gop,
                });
                d.open_ms = end_ms;
            }
            if !d.lengths.is_empty() {
                let turn = d.app.buffer.next_seq() as usize % d.lengths.len();
                d.group_ms = d.lengths[turn];
            }
        }
        d.now_ms = until;
        d.app.stats.last_timestamp_ms.store(until, SeqCst);
    };

    let run_cmd = |d: &mut Desk, cmd: WaitingCmd, had_undo: &mut bool| match cmd {
        WaitingCmd::NewSegment => {
            let before = d.project();
            let done = create_segment_impl(&d.app.project);
            mutated_stamped(&d.app, before, done).unwrap();
        }
        WaitingCmd::Retry { stale_seg } => {
            let before = d.project();
            let target = recording_place(&before).unwrap_or(stale_seg);
            let done = retry_impl(&d.app.project, target);
            mutated_stamped(&d.app, before, done).unwrap();
        }
        WaitingCmd::NewTake { stale_seg } => {
            let before = d.project();
            let target = recording_place(&before).unwrap_or(stale_seg);
            let done = new_take_impl(&d.app.project, target);
            mutated_stamped(&d.app, before, done).unwrap();
        }
        WaitingCmd::MarkerRetry { stale_seg } => {
            let _ = crate::project_commands::execute_marker(
                &d.app,
                stale_seg,
                1,
                None,
                &MarkerBehavior::RetryTake {
                    rewind_to_marker: 0,
                },
            );
        }
        WaitingCmd::Rewind {
            paused_at_press,
            just_resumed_at_press,
            pressed_at_ms,
            pressed_open,
        } => {
            let (at_ms, open) = if paused_at_press {
                (d.now_ms, d.app.buffer.next_seq())
            } else {
                (pressed_at_ms, pressed_open)
            };
            if let Ok((_, Some(before))) = crate::rewind::press_in_memory(
                &d.app,
                at_ms + 30_000,
                0,
                at_ms,
                open,
                paused_at_press,
                just_resumed_at_press,
            ) {
                push_undo(&d.app, before);
            }
        }
        WaitingCmd::PausedUndo => {
            if undo_when_idle_impl(&d.app).is_ok() {
                *had_undo = true;
            }
        }
        WaitingCmd::PausedRedo => {
            if redo_when_idle_impl(&d.app).is_ok() {
                *had_undo = true;
            }
        }
    };

    let flush_ready_cmds = |d: &mut Desk,
                            waiting_cmds: &mut std::collections::VecDeque<(u64, WaitingCmd)>,
                            settled_ticket: u64,
                            had_undo: &mut bool| {
        while waiting_cmds
            .front()
            .is_some_and(|(target, _)| *target <= settled_ticket)
        {
            let (_, cmd) = waiting_cmds.pop_front().unwrap();
            run_cmd(d, cmd, had_undo);
        }
    };

    let drain_one = |d: &mut Desk,
                     queue: &mut std::collections::VecDeque<QueuedEvent>,
                     waiting_cmds: &mut std::collections::VecDeque<(u64, WaitingCmd)>,
                     settled_ticket: &mut u64,
                     had_undo: &mut bool,
                     log: &[String]|
     -> Result<bool, Difference> {
        let Some(event) = queue.pop_front() else {
            return Ok(false);
        };
        match event {
            QueuedEvent::Gop {
                seq,
                epoch_id,
                source_id,
                pts_ms,
                after_pause_epoch,
                gop,
            } => {
                let before = d.project();
                let expected = recording_place(&before);
                let c = recording::commit(
                    &d.app,
                    recording::IncomingGop {
                        seq,
                        epoch_id,
                        source_id,
                        pts_ms,
                        from_queue: true,
                        after_pause_epoch,
                        gop: &gop,
                    },
                );
                if c.stopped {
                    return Err((log.len(), format!("{log:#?}\nunexpected stop at seq {seq}")));
                }
                let after = d.project();
                let claimed = before.rewound.as_ref().is_some_and(|r| {
                    r.open.is_some_and(|open| seq <= open) && pts_ms <= r.pressed_ms
                });
                if !claimed && segment_of_group(&after, seq) != expected {
                    return Err((
                        log.len(),
                        format!(
                            "{log:#?}\nqueued seq {seq} landed in {:?}, expected {expected:?}",
                            segment_of_group(&after, seq)
                        ),
                    ));
                }
            }
            QueuedEvent::PauseReached { epoch, ticket } => {
                let _ = recording::pause_reached(&d.app, epoch, ticket);
                *settled_ticket = (*settled_ticket).max(ticket);
                flush_ready_cmds(d, waiting_cmds, *settled_ticket, had_undo);
            }
            QueuedEvent::ResumeReached {
                new_segment,
                press_ms,
                ticket,
                recording_run,
            } => {
                let _ =
                    recording::resume_reached(&d.app, new_segment, press_ms, ticket, recording_run);
                *settled_ticket = (*settled_ticket).max(ticket);
                flush_ready_cmds(d, waiting_cmds, *settled_ticket, had_undo);
            }
        }
        Ok(true)
    };

    for turn in 0..35 {
        // Like `play()`, advance the live OBS stream clock by one frame tick per turn so
        // presses and post-pause keyframes have realistic monotonic timestamps.
        build_for(
            &mut d,
            37,
            &mut queue,
            &mut next_after_pause_epoch,
            &mut built,
        );
        let action = dice(18);
        let paused = d.app.is_paused.load(SeqCst);
        let enqueue_or_run = |d: &mut Desk,
                              cmd: WaitingCmd,
                              waiting_cmds: &mut std::collections::VecDeque<(u64, WaitingCmd)>,
                              requested_ticket: u64,
                              settled_ticket: u64,
                              had_undo: &mut bool| {
            if settled_ticket >= requested_ticket && waiting_cmds.is_empty() {
                run_cmd(d, cmd, had_undo);
            } else {
                waiting_cmds.push_back((requested_ticket, cmd));
            }
        };
        match action {
            0..=3 => {
                let ms = 500 + dice(5_000);
                build_for(
                    &mut d,
                    ms,
                    &mut queue,
                    &mut next_after_pause_epoch,
                    &mut built,
                );
                log.push(format!(
                    "{turn}: say {ms}ms (paused={paused}, q={})",
                    queue.len()
                ));
            }
            4..=6 => {
                let n = dice(3) as usize;
                for _ in 0..n {
                    drain_one(
                        &mut d,
                        &mut queue,
                        &mut waiting_cmds,
                        &mut settled_ticket,
                        &mut had_undo,
                        &log,
                    )?;
                }
                log.push(format!("{turn}: drain {n} (q={})", queue.len()));
            }
            7..=9 if !paused => {
                // Pause without draining the queue first (slow disk!).
                if let Some(p) = recording::begin_pause(&d.app, true).unwrap() {
                    requested_ticket = p.ticket;
                    queue.push_back(QueuedEvent::PauseReached {
                        epoch: p.epoch,
                        ticket: p.ticket,
                    });
                    log.push(format!(
                        "{turn}: pause epoch={} ticket={} (q={})",
                        p.epoch,
                        p.ticket,
                        queue.len()
                    ));
                }
            }
            7..=9 if paused => {
                // Resume without draining the queue first (allows Pause -> Resume -> Pause while queue is full!).
                d.open_ms = d.now_ms;
                let cur_epoch = d.app.stats.pauses.load(SeqCst).max(1);
                next_after_pause_epoch = Some(cur_epoch);
                if pause_creates_segment && d.app.pause_barrier.is_pending() {
                    let run_id = d.project().recording_run;
                    assert!(d.app.is_paused.swap(false, SeqCst));
                    d.app.resume_pending.store(0, SeqCst);
                    let ticket = d.app.pause_barrier.request_next();
                    requested_ticket = ticket;
                    queue.push_back(QueuedEvent::ResumeReached {
                        new_segment: true,
                        press_ms: Some(d.now_ms),
                        ticket,
                        recording_run: run_id,
                    });
                } else {
                    recording::resume(&d.app, pause_creates_segment).unwrap();
                }
                log.push(format!("{turn}: resume (q={})", queue.len()));
            }
            10 if paused => {
                enqueue_or_run(
                    &mut d,
                    WaitingCmd::PausedUndo,
                    &mut waiting_cmds,
                    requested_ticket,
                    settled_ticket,
                    &mut had_undo,
                );
                log.push(format!("{turn}: paused undo (t={requested_ticket})"));
            }
            11 if paused => {
                enqueue_or_run(
                    &mut d,
                    WaitingCmd::PausedRedo,
                    &mut waiting_cmds,
                    requested_ticket,
                    settled_ticket,
                    &mut had_undo,
                );
                log.push(format!("{turn}: paused redo (t={requested_ticket})"));
            }
            12 => {
                enqueue_or_run(
                    &mut d,
                    WaitingCmd::NewSegment,
                    &mut waiting_cmds,
                    requested_ticket,
                    settled_ticket,
                    &mut had_undo,
                );
                log.push(format!(
                    "{turn}: new segment (paused={paused}, t={requested_ticket})"
                ));
            }
            13 => {
                let at = d.now_ms;
                let open = d.app.buffer.next_seq();
                let just_resumed = d.app.resume_pending.load(SeqCst) != 0;
                enqueue_or_run(
                    &mut d,
                    WaitingCmd::Rewind {
                        paused_at_press: paused,
                        just_resumed_at_press: just_resumed,
                        pressed_at_ms: at,
                        pressed_open: open,
                    },
                    &mut waiting_cmds,
                    requested_ticket,
                    settled_ticket,
                    &mut had_undo,
                );
                log.push(format!(
                    "{turn}: rewind (paused={paused}, t={requested_ticket})"
                ));
            }
            14 => {
                let stale_seg = recording_place(&d.project()).unwrap_or(1);
                enqueue_or_run(
                    &mut d,
                    WaitingCmd::Retry { stale_seg },
                    &mut waiting_cmds,
                    requested_ticket,
                    settled_ticket,
                    &mut had_undo,
                );
                log.push(format!(
                    "{turn}: retry (stale_seg={stale_seg}, t={requested_ticket})"
                ));
            }
            15 => {
                let stale_seg = recording_place(&d.project()).unwrap_or(1);
                enqueue_or_run(
                    &mut d,
                    WaitingCmd::NewTake { stale_seg },
                    &mut waiting_cmds,
                    requested_ticket,
                    settled_ticket,
                    &mut had_undo,
                );
                log.push(format!(
                    "{turn}: new take (stale_seg={stale_seg}, t={requested_ticket})"
                ));
            }
            16 => {
                let stale_seg = recording_place(&d.project()).unwrap_or(1);
                enqueue_or_run(
                    &mut d,
                    WaitingCmd::MarkerRetry { stale_seg },
                    &mut waiting_cmds,
                    requested_ticket,
                    settled_ticket,
                    &mut had_undo,
                );
                log.push(format!(
                    "{turn}: marker retry (stale_seg={stale_seg}, t={requested_ticket})"
                ));
            }
            _ => {}
        }
    }

    // Stream stops: drain remaining queue (every complete pre-pause group must land).
    while drain_one(
        &mut d,
        &mut queue,
        &mut waiting_cmds,
        &mut settled_ticket,
        &mut had_undo,
        &log,
    )? {}
    flush_ready_cmds(&mut d, &mut waiting_cmds, settled_ticket, &mut had_undo);
    assert!(
        waiting_cmds.is_empty(),
        "{log:#?}\nleftover waiting commands"
    );
    let final_proj = recording::stream_stopped(&d.app, d.now_ms).unwrap();

    // Verify EVERY complete group built before Pause is in saved_groups and placed in the project.
    let saved_seqs: Vec<u64> = d
        .app
        .saved_groups
        .lock()
        .unwrap()
        .0
        .iter()
        .map(|g| g.seq)
        .collect();
    let expected_seqs: Vec<u64> = built.iter().map(|(seq, _)| *seq).collect();
    if saved_seqs != expected_seqs {
        return Err((
            log.len(),
            format!("{log:#?}\nsaved_seqs={saved_seqs:?} != built={expected_seqs:?}"),
        ));
    }
    rows(&final_proj);
    let mut placed: Vec<u64> = final_proj
        .segments
        .iter()
        .flat_map(|s| &s.takes)
        .filter(|t| t.duration_ms > 0)
        .flat_map(|t| t.buffer_range.first_gop_index..=t.buffer_range.last_gop_index)
        .collect();
    placed.sort();
    if placed != expected_seqs {
        return Err((
            log.len(),
            format!("{log:#?}\nplaced={placed:?} != built={expected_seqs:?}"),
        ));
    }
    // With "Pause creates a Segment", groups built in an earlier pause epoch never share a Segment
    // with groups built in a later pause epoch (when no Undo collapsed a Segment via carry_over).
    if pause_creates_segment && !had_undo {
        for w in built.windows(2) {
            let ((s1, e1), (s2, e2)) = (w[0], w[1]);
            if e1 < e2 {
                let seg1 = segment_of_group(&final_proj, s1);
                let seg2 = segment_of_group(&final_proj, s2);
                if seg1 == seg2 {
                    return Err((
                        log.len(),
                        format!(
                            "{log:#?}\nwith pause_creates_segment, pre-pause seq {s1} (epoch {e1}) and post-resume seq {s2} (epoch {e2}) landed in same segment {seg1:?}"
                        ),
                    ));
                }
            }
        }
    }
    Ok(())
}
